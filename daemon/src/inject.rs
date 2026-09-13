//! Pointer catcher: a hook that stores one register every time an instruction runs.
//!
//! The instruction at the hook address and the ones after it, up to the 5 bytes a
//! `jmp rel32` needs, are moved ("stolen") into a stub on a page of their own:
//! `mov [slot], reg`, the stolen instructions (relocated), `jmp` back.

use iced_x86::{
    BlockEncoder, BlockEncoderOptions, Code, Decoder, DecoderOptions, FlowControl, Instruction,
    InstructionBlock, MemoryOperand, Register,
};

/// Bytes of `jmp rel32`.
pub const JMP_LEN: usize = 5;
pub const PAGE: u64 = 4096;
/// The captured register's value sits at the start of the page, the stub after it.
pub const SLOT: u64 = 0;
pub const STUB: u64 = 0x40;
/// Bytes read at the hook address: enough for the longest run of stolen instructions.
pub const READ: usize = JMP_LEN + 15;

const REGS: [(&str, Register); 16] = [
    ("rax", Register::RAX),
    ("rcx", Register::RCX),
    ("rdx", Register::RDX),
    ("rbx", Register::RBX),
    ("rsp", Register::RSP),
    ("rbp", Register::RBP),
    ("rsi", Register::RSI),
    ("rdi", Register::RDI),
    ("r8", Register::R8),
    ("r9", Register::R9),
    ("r10", Register::R10),
    ("r11", Register::R11),
    ("r12", Register::R12),
    ("r13", Register::R13),
    ("r14", Register::R14),
    ("r15", Register::R15),
];

/// A 64-bit general register by name (`rax`..`r15`, any case).
pub fn register(name: &str) -> Option<Register> {
    REGS.iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name.trim()))
        .map(|&(_, r)| r)
}

#[derive(Debug)]
pub struct Hook {
    /// The original bytes at the hook address, put back on removal.
    pub stolen: Vec<u8>,
    /// What replaces them: `jmp stub` and NOPs.
    pub patch: Vec<u8>,
    /// The stub, written at `page + STUB`.
    pub stub: Vec<u8>,
}

/// Builds the hook for the instruction at `at`, whose bytes start `code`, capturing
/// `reg` into `page + SLOT`.
pub fn build(code: &[u8], at: u64, page: u64, reg: Register) -> Result<Hook, String> {
    let mut dec = Decoder::with_ip(64, code, at, DecoderOptions::NONE);
    let mut stolen: Vec<Instruction> = Vec::new();
    let mut len = 0usize;
    while len < JMP_LEN {
        if !dec.can_decode() {
            return Err("the code at that address could not be read".into());
        }
        let ins = dec.decode();
        if ins.is_invalid() {
            return Err(format!("no valid instruction at 0x{:x}", ins.ip()));
        }
        len += ins.len();
        stolen.push(ins);
    }
    let end = at + len as u64;
    for (i, ins) in stolen.iter().enumerate() {
        // A thread inside the callee would return into the middle of the patch.
        if matches!(
            ins.flow_control(),
            FlowControl::Call | FlowControl::IndirectCall
        ) && i + 1 < stolen.len()
        {
            return Err(format!(
                "the call at 0x{:x} would return into the bytes the hook replaces",
                ins.ip()
            ));
        }
        let branch = matches!(
            ins.flow_control(),
            FlowControl::UnconditionalBranch | FlowControl::ConditionalBranch | FlowControl::Call
        );
        // A jump back into the moved bytes would land in the middle of the patch.
        if branch && (at..end).contains(&ins.near_branch_target()) {
            return Err(format!(
                "the instruction at 0x{:x} branches into the bytes the hook replaces",
                ins.ip()
            ));
        }
    }

    let stub_at = page + STUB;
    let store = Instruction::with2(
        Code::Mov_rm64_r64,
        // RIP-relative: the block encoder turns the absolute target into a displacement.
        MemoryOperand::with_base_displ(Register::RIP, (page + SLOT) as i64),
        reg,
    )
    .map_err(|e| e.to_string())?;
    let back = Instruction::with_branch(Code::Jmp_rel32_64, end).map_err(|e| e.to_string())?;
    let mut list = vec![store];
    list.extend(stolen.iter().copied());
    list.push(back);
    let stub = BlockEncoder::encode(
        64,
        InstructionBlock::new(&list, stub_at),
        BlockEncoderOptions::NONE,
    )
    .map_err(|e| format!("the moved instructions could not be relocated: {e}"))?
    .code_buffer;
    if stub.len() as u64 > PAGE - STUB {
        return Err("the stub does not fit its page".into());
    }

    let rel = i32::try_from(stub_at as i64 - (at as i64 + JMP_LEN as i64))
        .map_err(|_| "the stub is more than 2 GB from the hook".to_string())?;
    let mut patch = vec![0xe9];
    patch.extend_from_slice(&rel.to_le_bytes());
    patch.resize(len, 0x90);
    Ok(Hook {
        stolen: code[..len].to_vec(),
        patch,
        stub,
    })
}

/// A page-aligned address near `at` (within ±2 GB, so `jmp rel32` reaches it) in a gap
/// between `mapped` ranges (sorted or not), nearest first.
pub fn free_near(at: u64, mapped: &[(u64, u64)]) -> Vec<u64> {
    const REACH: u64 = 0x7fff_0000;
    let lo = at.saturating_sub(REACH).max(0x10000);
    let hi = at.saturating_add(REACH);
    let mut used: Vec<(u64, u64)> = mapped.to_vec();
    used.sort_unstable();
    let mut gaps = Vec::new();
    let mut cursor = lo;
    for &(s, e) in used.iter().chain([(hi, hi)].iter()) {
        let s = s.min(hi);
        if s > cursor {
            let start = cursor.div_ceil(PAGE) * PAGE;
            if start + PAGE <= s {
                // The page of the gap closest to `at`.
                let last = (s - PAGE) / PAGE * PAGE;
                gaps.push(if at < start {
                    start
                } else {
                    last.min(at / PAGE * PAGE)
                });
            }
        }
        cursor = cursor.max(e);
    }
    gaps.sort_by_key(|&g| g.abs_diff(at));
    gaps
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced_x86::{Formatter, IntelFormatter};

    fn text(code: &[u8], ip: u64) -> Vec<String> {
        let mut dec = Decoder::with_ip(64, code, ip, DecoderOptions::NONE);
        let mut f = IntelFormatter::new();
        let mut out = Vec::new();
        while dec.can_decode() {
            let ins = dec.decode();
            let mut s = String::new();
            f.format(&ins, &mut s);
            out.push(s);
        }
        out
    }

    const AT: u64 = 0x1_4000_1000;
    const PAGE_AT: u64 = 0x1_4100_0000;

    #[test]
    fn steals_until_five_bytes_and_jumps_back() {
        // mov [rax+44h],ebp (3 bytes), then mov eax,ebx (2 bytes), then ret.
        let code = [0x89, 0x68, 0x44, 0x89, 0xd8, 0xc3, 0xcc, 0xcc];
        let h = build(&code, AT, PAGE_AT, Register::RAX).unwrap();
        assert_eq!(h.stolen, code[..5]);
        assert_eq!(h.patch.len(), 5);
        assert_eq!(h.patch[0], 0xe9);
        let rel = i32::from_le_bytes(h.patch[1..5].try_into().unwrap());
        assert_eq!(AT as i64 + 5 + rel as i64, (PAGE_AT + STUB) as i64);
        assert_eq!(
            text(&h.stub, PAGE_AT + STUB),
            vec![
                format!("mov [{:X}h],rax", PAGE_AT + SLOT),
                "mov [rax+44h],ebp".to_string(),
                "mov eax,ebx".to_string(),
                format!("jmp {:016X}h", AT + 5),
            ]
        );
    }

    #[test]
    fn pads_with_nops_and_relocates_rip_relative() {
        // mov rax,[rip+100h] (7 bytes) reads AT+7+0x100; the stub must still read there.
        let code = [0x48, 0x8b, 0x05, 0x00, 0x01, 0x00, 0x00, 0xc3];
        let h = build(&code, AT, PAGE_AT, Register::RBX).unwrap();
        assert_eq!(h.patch.len(), 7);
        assert_eq!(&h.patch[5..], &[0x90, 0x90]);
        let t = text(&h.stub, PAGE_AT + STUB);
        assert_eq!(t[0], format!("mov [{:X}h],rbx", PAGE_AT + SLOT));
        assert_eq!(t[1], format!("mov rax,[{:X}h]", AT + 7 + 0x100));
    }

    #[test]
    fn refuses_what_cannot_be_moved() {
        // jmp short back to its own start: a branch into the replaced bytes.
        let loop_ = [0xeb, 0xfe, 0x90, 0x90, 0x90, 0x90];
        assert!(build(&loop_, AT, PAGE_AT, Register::RAX).is_err());
        // Too far for jmp rel32.
        let code = [0x89, 0x68, 0x44, 0x89, 0xd8, 0xc3];
        assert!(build(&code, AT, AT + 0x1_0000_0000, Register::RAX).is_err());
        // call rax (2 bytes) with more stolen after it: its return address would be
        // patched over. A call that ends the stolen run is fine.
        assert!(
            build(
                &[0xff, 0xd0, 0x89, 0x68, 0x44, 0xc3],
                AT,
                PAGE_AT,
                Register::RAX
            )
            .is_err()
        );
        assert!(
            build(
                &[0x89, 0x68, 0x44, 0xff, 0xd0, 0xc3],
                AT,
                PAGE_AT,
                Register::RAX
            )
            .is_ok()
        );
        // Runs out of bytes.
        assert!(build(&code[..3], AT, PAGE_AT, Register::RAX).is_err());
        assert_eq!(register("R13"), Some(Register::R13));
        assert_eq!(register("eax"), None);
    }

    #[test]
    fn finds_a_free_page_near() {
        let at = 0x7000_0000_0000;
        let mapped = [(at - 0x10000, at + 0x10000), (at + 0x20000, at + 0x30000)];
        let gaps = free_near(at, &mapped);
        // Nearest: the hole between the two mappings, then below the first.
        assert_eq!(gaps[0], at + 0x10000);
        assert_eq!(gaps[1], at - 0x11000);
        assert!(
            gaps.iter()
                .all(|g| g % PAGE == 0 && g.abs_diff(at) < 0x8000_0000)
        );
    }
}
