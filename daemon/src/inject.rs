//! Pointer catcher: a hook that stores one register every time an instruction runs.
//!
//! The instruction at the hook address and the ones after it, up to the 5 bytes a
//! `jmp rel32` needs, are moved ("stolen") into a stub on a page of their own:
//! `mov [slot], reg`, the stolen instructions (relocated), `jmp` back.
//!
//! With a condition the store happens only when a register or a stack slot holds a value
//! (a shared helper hooked for one caller: its return address on the stack). The test
//! needs flags and a scratch register, both saved on the stack and put back, below a
//! 128-byte gap: native Linux code may keep data under rsp (the red zone).

use iced_x86::{
    BlockEncoder, BlockEncoderOptions, Code, Decoder, DecoderOptions, FlowControl, Instruction,
    InstructionBlock, MemoryOperand, Register,
};

use crate::maps::RangeSet;
use crate::regs::{Gpr, Operand};

/// Bytes of `jmp rel32`.
pub const JMP_LEN: usize = 5;
pub const PAGE: u64 = 4096;
/// The captured register's value sits at the start of the page, the stub after it.
pub const SLOT: u64 = 0;
pub const STUB: u64 = 0x40;
/// Bytes read at the hook address: enough for the longest run of stolen instructions.
pub const READ: usize = JMP_LEN + 15;

/// Store only when `operand` holds `value`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cond {
    pub operand: Operand,
    pub value: u64,
}

/// Bytes kept free under rsp before pushing (the System V red zone).
const RED_ZONE: i64 = 128;

/// The store, alone or behind its condition.
fn store(
    page: u64,
    reg: Gpr,
    stub_at: u64,
    cond: Option<Cond>,
) -> Result<Vec<Instruction>, String> {
    let e = |e: iced_x86::IcedError| e.to_string();
    let store = Instruction::with2(
        Code::Mov_rm64_r64,
        // RIP-relative: the block encoder turns the absolute target into a displacement.
        MemoryOperand::with_base_displ(Register::RIP, (page + SLOT) as i64),
        reg.iced(),
    )
    .map_err(e)?;
    let Some(c) = cond else {
        return Ok(vec![store]);
    };
    if reg == Gpr::RSP || c.operand == Operand::Reg(Gpr::RSP) {
        return Err(
            "a catcher with a condition cannot use rsp; compare a stack slot instead".into(),
        );
    }
    // A scratch register that is neither caught nor compared, so both keep their values.
    let scratch = [Gpr::RAX, Gpr::RCX, Gpr::RDX, Gpr::R11]
        .into_iter()
        .find(|&r| r != reg && c.operand != Operand::Reg(r))
        .expect("four candidates, two excluded")
        .iced();
    // What the pushes moved rsp by: the gap, the flags and the scratch register.
    let pushed = RED_ZONE + 16;
    let operand = match c.operand {
        Operand::Reg(r) => Instruction::with2(Code::Cmp_rm64_r64, r.iced(), scratch),
        Operand::Stack(off) => Instruction::with2(
            Code::Cmp_rm64_r64,
            MemoryOperand::with_base_displ(Register::RSP, pushed + off as i64),
            scratch,
        ),
    }
    .map_err(e)?;
    // Branch targets within the block are matched by IP; the stolen instructions keep
    // theirs, far from the page, so this one cannot collide.
    let skip_ip = stub_at + PAGE / 2;
    let mut pop = Instruction::with1(Code::Pop_r64, scratch).map_err(e)?;
    pop.set_ip(skip_ip);
    Ok(vec![
        Instruction::with2(
            Code::Lea_r64_m,
            Register::RSP,
            MemoryOperand::with_base_displ(Register::RSP, -RED_ZONE),
        )
        .map_err(e)?,
        Instruction::with(Code::Pushfq),
        Instruction::with1(Code::Push_r64, scratch).map_err(e)?,
        Instruction::with2(Code::Mov_r64_imm64, scratch, c.value).map_err(e)?,
        operand,
        Instruction::with_branch(Code::Jne_rel32_64, skip_ip).map_err(e)?,
        store,
        pop,
        Instruction::with(Code::Popfq),
        Instruction::with2(
            Code::Lea_r64_m,
            Register::RSP,
            MemoryOperand::with_base_displ(Register::RSP, RED_ZONE),
        )
        .map_err(e)?,
    ])
}

#[derive(Debug)]
pub struct Hook {
    /// The original bytes at the hook address, put back on removal.
    pub stolen: Vec<u8>,
    /// What replaces them: `jmp stub` and NOPs.
    pub patch: Vec<u8>,
    /// The stub, written at `page + STUB`.
    pub stub: Vec<u8>,
    /// Each stolen instruction's address in the stub and in the game's code (those the
    /// encoder rewrote, a short branch made long, are left out).
    pub moved: Vec<(u64, u64)>,
}

/// The instructions a hook at `at` moves into its stub, checked to be movable.
pub struct Stolen {
    at: u64,
    /// The original bytes.
    bytes: Vec<u8>,
    ins: Vec<Instruction>,
}

/// Decodes the whole instructions at `at` (64-bit code), whose bytes start `code`, that
/// cover the 5 bytes of the jump, and refuses those that cannot be moved. Needs no page,
/// so a refused hook leaves nothing behind in the game.
pub fn steal(code: &[u8], at: u64) -> Result<Stolen, String> {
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
        // A thread is stepped out of the moved bytes with every other thread stopped; a
        // system call or interrupt there could block that step for good.
        if ins.flow_control() == FlowControl::Interrupt
            || matches!(ins.code(), Code::Syscall | Code::Sysenter)
        {
            return Err(format!(
                "the instruction at 0x{:x} is a system call or interrupt, which a hook cannot move",
                ins.ip()
            ));
        }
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
        // Control flow that leaves before the last instruction: the bytes after it may be
        // another function's, which the patch would overwrite.
        if matches!(
            ins.flow_control(),
            FlowControl::Return | FlowControl::UnconditionalBranch | FlowControl::IndirectBranch
        ) && i + 1 < stolen.len()
        {
            return Err(format!(
                "the code leaves at 0x{:x}, within the 5 bytes a hook needs",
                ins.ip()
            ));
        }
    }
    Ok(Stolen {
        at,
        bytes: code[..len].to_vec(),
        ins: stolen,
    })
}

impl Stolen {
    /// The original bytes the jump would replace.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The instructions in them, decoded at their addresses.
    pub fn instructions(&self) -> &[Instruction] {
        &self.ins
    }

    /// The hook: the stub on `page`, capturing `reg` into `page + SLOT` (when `cond`
    /// holds, if given), and the jump that replaces the stolen bytes.
    pub fn encode(self, page: u64, reg: Gpr, cond: Option<Cond>) -> Result<Hook, String> {
        let Stolen { at, bytes, ins } = self;
        let len = bytes.len();
        let end = at + len as u64;
        let stub_at = page + STUB;
        let back = Instruction::with_branch(Code::Jmp_rel32_64, end).map_err(|e| e.to_string())?;
        let mut list = store(page, reg, stub_at, cond)?;
        let first = list.len();
        list.extend(&ins);
        list.push(back);
        let block = BlockEncoder::encode(
            64,
            InstructionBlock::new(&list, stub_at),
            BlockEncoderOptions::RETURN_NEW_INSTRUCTION_OFFSETS,
        )
        .map_err(|e| format!("the moved instructions could not be relocated: {e}"))?;
        let moved = block.new_instruction_offsets[first..first + ins.len()]
            .iter()
            .zip(&ins)
            .filter(|&(&o, _)| o != u32::MAX)
            .map(|(&o, i)| (stub_at + o as u64, i.ip()))
            .collect();
        let stub = block.code_buffer;
        if stub.len() as u64 > PAGE - STUB {
            return Err("the stub does not fit its page".into());
        }

        Ok(Hook {
            patch: jump(at, len, stub_at)?,
            stolen: bytes,
            stub,
            moved,
        })
    }
}

/// `jmp to` at `at`, then NOPs to `len` bytes: what replaces a hook's stolen bytes.
pub fn jump(at: u64, len: usize, to: u64) -> Result<Vec<u8>, String> {
    let rel = i32::try_from(to as i64 - (at as i64 + JMP_LEN as i64))
        .map_err(|_| "the stub is more than 2 GB from the hook".to_string())?;
    let mut patch = vec![0xe9];
    patch.extend_from_slice(&rel.to_le_bytes());
    patch.resize(len, 0x90);
    Ok(patch)
}

/// `steal` and `encode` in one go.
pub fn build(
    code: &[u8],
    at: u64,
    page: u64,
    reg: Gpr,
    cond: Option<Cond>,
) -> Result<Hook, String> {
    steal(code, at)?.encode(page, reg, cond)
}

/// A page-aligned address near `at` in a gap between `mapped` ranges (sorted or not) with
/// room for `size` bytes (a multiple of `PAGE`), nearest first. The whole run lies within
/// ±2 GB of `at`, so `jmp rel32` reaches any byte of it.
pub fn free_near(at: u64, mapped: &[(u64, u64)], size: u64) -> Vec<u64> {
    const REACH: u64 = 0x7fff_0000;
    let lo = at.saturating_sub(REACH).max(0x10000);
    let hi = at.saturating_add(REACH);
    let used = RangeSet::merge(mapped.iter().copied());
    let mut gaps = Vec::new();
    let mut cursor = lo;
    for &(s, e) in used.ranges().iter().chain([(hi, hi)].iter()) {
        let s = s.min(hi);
        if s > cursor {
            let start = cursor.div_ceil(PAGE) * PAGE;
            if start + size <= s {
                // The run of the gap closest to `at`.
                let last = (s - size) / PAGE * PAGE;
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
        let h = build(&code, AT, PAGE_AT, Gpr::RAX, None).unwrap();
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
    fn conditional_store() {
        // Caught rax, only when the return address at [rsp+8] is 0x140002000: rcx is the
        // scratch register (rax is caught), and the stack slot moved by 128 + 16.
        let code = [0x89, 0x68, 0x44, 0x89, 0xd8, 0xc3, 0xcc, 0xcc];
        let cond = Cond {
            operand: Operand::Stack(8),
            value: 0x1_4000_2000,
        };
        let h = build(&code, AT, PAGE_AT, Gpr::RAX, Some(cond)).unwrap();
        let t = text(&h.stub, PAGE_AT + STUB);
        let skip = t
            .iter()
            .position(|l| l == "pop rcx")
            .expect("the scratch register is put back");
        assert_eq!(
            t[..skip],
            [
                "lea rsp,[rsp-80h]".to_string(),
                "pushfq".into(),
                "push rcx".into(),
                "mov rcx,140002000h".into(),
                "cmp [rsp+98h],rcx".into(),
                // The jump lands on `pop rcx`, so a miss skips only the store.
                format!(
                    "jne short {:016X}h",
                    PAGE_AT + STUB + h.stub.len() as u64 - text_len(&h.stub, PAGE_AT + STUB, skip)
                ),
                format!("mov [{:X}h],rax", PAGE_AT + SLOT),
            ]
        );
        assert_eq!(
            t[skip..],
            [
                "pop rcx".to_string(),
                "popfq".into(),
                "lea rsp,[rsp+80h]".into(),
                "mov [rax+44h],ebp".into(),
                "mov eax,ebx".into(),
                format!("jmp {:016X}h", AT + 5),
            ]
        );
        // Compared register rcx and caught rax: the scratch is rdx.
        let cond = Cond {
            operand: Operand::Reg(Gpr::RCX),
            value: 7,
        };
        let t = text(
            &build(&code, AT, PAGE_AT, Gpr::RAX, Some(cond))
                .unwrap()
                .stub,
            PAGE_AT + STUB,
        );
        assert!(t.contains(&"cmp rcx,rdx".to_string()), "{t:?}");
        // rsp moves inside the stub, so it can be neither caught nor compared.
        let rsp = Cond {
            operand: Operand::Reg(Gpr::RSP),
            value: 0,
        };
        assert!(build(&code, AT, PAGE_AT, Gpr::RAX, Some(rsp)).is_err());
        assert!(build(&code, AT, PAGE_AT, Gpr::RSP, Some(cond)).is_err());
    }

    /// Bytes from instruction `i` of `code` to its end.
    fn text_len(code: &[u8], ip: u64, i: usize) -> u64 {
        let mut dec = Decoder::with_ip(64, code, ip, DecoderOptions::NONE);
        let mut at = ip;
        for _ in 0..i {
            at += dec.decode().len() as u64;
        }
        ip + code.len() as u64 - at
    }

    #[test]
    fn records_where_each_instruction_moved() {
        // mov [rax+44h],ebp; jrcxz: the encoder makes the short branch three instructions,
        // so the stub has more instructions than were stolen.
        let code = [0x89, 0x68, 0x44, 0xe3, 0x10, 0xc3];
        let h = build(&code, AT, PAGE_AT, Gpr::RAX, None).unwrap();
        let t = text(&h.stub, PAGE_AT + STUB);
        assert!(t.len() > 4, "{t:?}");
        // The rewritten branch is left out; the mov is found where it really is.
        assert_eq!(h.moved.len(), 1, "{:x?}", h.moved);
        let (s, o) = h.moved[0];
        assert_eq!(o, AT);
        assert_eq!(
            text(&h.stub[(s - PAGE_AT - STUB) as usize..], s)[0],
            "mov [rax+44h],ebp"
        );
    }

    #[test]
    fn pads_with_nops_and_relocates_rip_relative() {
        // mov rax,[rip+100h] (7 bytes) reads AT+7+0x100; the stub must still read there.
        let code = [0x48, 0x8b, 0x05, 0x00, 0x01, 0x00, 0x00, 0xc3];
        let h = build(&code, AT, PAGE_AT, Gpr::parse("rbx").unwrap(), None).unwrap();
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
        assert!(build(&loop_, AT, PAGE_AT, Gpr::RAX, None).is_err());
        // Too far for jmp rel32.
        let code = [0x89, 0x68, 0x44, 0x89, 0xd8, 0xc3];
        assert!(build(&code, AT, AT + 0x1_0000_0000, Gpr::RAX, None).is_err());
        // call rax (2 bytes) with more stolen after it: its return address would be
        // patched over. A call that ends the stolen run is fine.
        assert!(
            build(
                &[0xff, 0xd0, 0x89, 0x68, 0x44, 0xc3],
                AT,
                PAGE_AT,
                Gpr::RAX,
                None
            )
            .is_err()
        );
        assert!(
            build(
                &[0x89, 0x68, 0x44, 0xff, 0xd0, 0xc3],
                AT,
                PAGE_AT,
                Gpr::RAX,
                None
            )
            .is_ok()
        );
        // A ret or jump before the last stolen instruction: the bytes after it are not
        // this code's (`ret; push rbp; mov rbp,rsp` starts the next function).
        for code in [
            [0x89, 0x68, 0x44, 0xc3, 0x53, 0x90, 0x90],
            [0x31, 0xc0, 0xc3, 0x55, 0x48, 0x89, 0xe5],
            [0x31, 0xc0, 0xeb, 0x10, 0x90, 0x90, 0x90],
        ] {
            assert!(steal(&code, AT).is_err(), "{code:x?}");
        }
        // Runs out of bytes.
        assert!(build(&code[..3], AT, PAGE_AT, Gpr::RAX, None).is_err());
        // A system call or an interrupt among the moved bytes, even last: stepping a
        // thread out of it could block with the game stopped.
        for code in [
            [0x89, 0x68, 0x44, 0x0f, 0x05, 0xc3],
            [0x89, 0x68, 0x44, 0xcd, 0x80, 0xc3],
            [0xcc, 0x89, 0x68, 0x44, 0x90, 0xc3],
        ] {
            assert!(steal(&code, AT).is_err(), "{code:x?}");
        }
    }

    #[test]
    fn finds_a_free_page_near() {
        let at = 0x7000_0000_0000;
        let mapped = [(at - 0x10000, at + 0x10000), (at + 0x20000, at + 0x30000)];
        let gaps = free_near(at, &mapped, PAGE);
        // Nearest: the hole between the two mappings, then below the first.
        assert_eq!(gaps[0], at + 0x10000);
        assert_eq!(gaps[1], at - 0x11000);
        assert!(
            gaps.iter()
                .all(|g| g % PAGE == 0 && g.abs_diff(at) < 0x8000_0000)
        );
    }

    #[test]
    fn a_run_of_pages_needs_a_gap_that_holds_it() {
        let at = 0x7000_0000_0000;
        // A one-page hole right above `at`, a wide one further up.
        let mapped = [(at - 0x10000, at + 0x1000), (at + 0x2000, at + 0x30000)];
        assert_eq!(free_near(at, &mapped, PAGE)[0], at + 0x1000);
        let gaps = free_near(at, &mapped, 2 * PAGE);
        assert!(!gaps.contains(&(at + 0x1000)), "{gaps:x?}");
        // Below the first mapping, ending where it starts.
        assert_eq!(gaps[0], at - 0x12000);
        assert!(
            gaps.iter()
                .all(|&g| { mapped.iter().all(|&(s, e)| g + 2 * PAGE <= s || g >= e) })
        );
        // At the top of the ±2 GB window the whole run stays in reach.
        let hi = free_near(at, &[(at - 0x7fff_0000, at + 0x7ffe_0000)], 4 * PAGE);
        assert!(
            hi.iter().all(|&g| g + 4 * PAGE <= at + 0x7fff_0000),
            "{hi:x?}"
        );
    }
}
