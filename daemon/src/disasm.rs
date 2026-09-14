//! x86-64 decoding with iced-x86: the instruction that hit a data watchpoint.

use iced_x86::{
    Code, Decoder, DecoderOptions, Formatter, InstructionInfoFactory, IntelFormatter, OpAccess,
    Register,
};

use crate::regs::Regs;

/// Longest x86 instruction.
pub const MAX_LEN: usize = 15;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub start: u64,
    pub bytes: Vec<u8>,
    /// Intel syntax.
    pub text: String,
    /// `read`, `write` or `read-write`, for the memory operand that covers the address.
    pub access: &'static str,
    /// The memory operand's address, worked out from the registers.
    pub effective: Option<u64>,
}

/// A register's value from `r` (iced's register numbering), narrowed to its size.
fn reg_value(r: &Regs, reg: Register, next_ip: u64) -> Option<u64> {
    match reg {
        Register::RIP => return Some(next_ip),
        Register::EIP => return Some(next_ip & 0xffff_ffff),
        Register::FS => return Some(r.fs_base),
        Register::GS => return Some(r.gs_base),
        Register::ES | Register::CS | Register::SS | Register::DS => return Some(0),
        _ => {}
    }
    let full = reg.full_register();
    let i = (full as usize).checked_sub(Register::RAX as usize)?;
    let v = *r.gpr.get(i)?;
    // AH, CH, DH, BH are bits 8..16 of their register.
    let high = matches!(
        reg,
        Register::AH | Register::CH | Register::DH | Register::BH
    );
    let v = if high { v >> 8 } else { v };
    Some(match reg.size() {
        1 => v & 0xff,
        2 => v & 0xffff,
        4 => v & 0xffff_ffff,
        _ => v,
    })
}

fn access_name(a: OpAccess) -> Option<&'static str> {
    Some(match a {
        OpAccess::Read | OpAccess::CondRead => "read",
        OpAccess::Write | OpAccess::CondWrite => "write",
        OpAccess::ReadWrite | OpAccess::ReadCondWrite => "read-write",
        _ => return None,
    })
}

/// The instruction that ends at `next_ip`, from `code`, the bytes just before it.
///
/// A data watchpoint traps after the instruction ran, so only its end is known. Every
/// start in the last 15 bytes is tried; a candidate must decode to exactly the bytes up
/// to `next_ip` and touch memory. The longest one whose memory operand covers `watch`
/// wins (a shorter tail of the same bytes, such as one without its REX prefix, can cover
/// it too); otherwise the longest. Registers are read after the instruction, so one that changed
/// its own base register (e.g. `pop rax` through `[rax]`) can still miss the watch.
pub fn before(code: &[u8], next_ip: u64, regs: &Regs, watch: (u64, u64)) -> Option<Found> {
    let mut factory = InstructionInfoFactory::new();
    let mut fallback = None;
    for len in (1..=code.len().min(MAX_LEN)).rev() {
        let start = next_ip.checked_sub(len as u64)?;
        let bytes = &code[code.len() - len..];
        let mut dec = Decoder::with_ip(64, bytes, start, DecoderOptions::NONE);
        let ins = dec.decode();
        if ins.is_invalid() || ins.len() != len {
            continue;
        }
        let info = factory.info(&ins);
        let mut best = None;
        for m in info.used_memory() {
            let Some(access) = access_name(m.access()) else {
                continue;
            };
            let ea = m.virtual_address(0, |reg, _, _| reg_value(regs, reg, next_ip));
            let size = m.memory_size().size().max(1) as u64;
            let covers = ea.is_some_and(|a| a < watch.1 && watch.0 < a.saturating_add(size));
            if covers || best.is_none() {
                best = Some((covers, access, ea));
            }
            if covers {
                break;
            }
        }
        let Some((covers, access, effective)) = best else {
            continue;
        };
        let mut text = String::new();
        IntelFormatter::new().format(&ins, &mut text);
        let found = Found {
            start,
            bytes: bytes.to_vec(),
            text,
            access,
            effective,
        };
        if covers {
            return Some(shed_prefixes(found, ins.code(), next_ip));
        }
        if fallback.is_none() {
            fallback = Some(shed_prefixes(found, ins.code(), next_ip));
        }
    }
    fallback
}

/// The shortest tail of `found` that decodes to the same instruction. Leading bytes that
/// change nothing (`40 ff 00` is `ff 00`, `inc dword ptr [rax]`) are far more likely the
/// end of the instruction before, as compilers do not emit an empty REX; a pointer
/// catcher placed one byte early would corrupt that instruction.
fn shed_prefixes(found: Found, code: Code, next_ip: u64) -> Found {
    for len in 1..found.bytes.len() {
        let bytes = &found.bytes[found.bytes.len() - len..];
        let start = next_ip - len as u64;
        let ins = Decoder::with_ip(64, bytes, start, DecoderOptions::NONE).decode();
        if ins.is_invalid() || ins.len() != len || ins.code() != code {
            continue;
        }
        let mut text = String::new();
        IntelFormatter::new().format(&ins, &mut text);
        if text == found.text {
            return Found {
                start,
                bytes: bytes.to_vec(),
                ..found
            };
        }
    }
    found
}

/// Whether the bytes just before `ret` end in a call, so `ret` is a return address.
/// `before` is up to 7 bytes ending at `ret` (the longest call: REX, FF, ModRM, SIB,
/// disp32).
pub fn call_before(before: &[u8], ret: u64) -> bool {
    (2..=before.len().min(7)).any(|k| {
        let code = &before[before.len() - k..];
        let ins = Decoder::with_ip(64, code, ret - k as u64, DecoderOptions::NONE).decode();
        !ins.is_invalid()
            && ins.len() == k
            && matches!(
                ins.flow_control(),
                iced_x86::FlowControl::Call | iced_x86::FlowControl::IndirectCall
            )
    })
}

/// One decoded instruction, for showing code.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Line {
    pub address: String,
    /// Hex, space-separated.
    pub bytes: String,
    /// Intel syntax.
    pub text: String,
}

/// `code`, placed at `ip`, as one line per instruction.
pub fn listing(code: &[u8], ip: u64) -> Vec<Line> {
    let mut dec = Decoder::with_ip(64, code, ip, DecoderOptions::NONE);
    let mut f = IntelFormatter::new();
    let mut out = Vec::new();
    while dec.can_decode() {
        let ins = dec.decode();
        let start = (ins.ip() - ip) as usize;
        let mut text = String::new();
        f.format(&ins, &mut text);
        out.push(Line {
            address: crate::value::fmt_addr(ins.ip()),
            bytes: code[start..start + ins.len()]
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<Vec<_>>()
                .join(" "),
            text,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_return_addresses() {
        // call rel32, call rax, call [rip+x], call qword [rbx+8]
        assert!(call_before(&[0x90, 0x90, 0xe8, 1, 2, 3, 4], 0x1000));
        assert!(call_before(&[0xff, 0xd0], 0x1000));
        assert!(call_before(&[0x90, 0xff, 0x15, 0, 1, 0, 0], 0x1000));
        assert!(call_before(
            &[0x90, 0x90, 0x90, 0x90, 0xff, 0x53, 0x08],
            0x1000
        ));
        // mov eax,ebx; a jmp
        assert!(!call_before(&[0x90, 0x89, 0xd8], 0x1000));
        assert!(!call_before(&[0xe9, 1, 2, 3, 4], 0x1000));
    }

    const RAX: usize = 0;
    const RCX: usize = 1;
    const RBX: usize = 3;

    fn regs(set: &[(usize, u64)]) -> Regs {
        let mut r = Regs::default();
        for &(i, v) in set {
            r.gpr[i] = v;
        }
        r
    }

    /// `code` ends at `next_ip`, with junk in front so earlier starts are tried too.
    fn run(code: &[u8], regs: &Regs, watch: u64, size: u64) -> Found {
        let mut buf = vec![0xcc; MAX_LEN - code.len()];
        buf.extend_from_slice(code);
        let next_ip = 0x1000 + buf.len() as u64;
        before(&buf, next_ip, regs, (watch, watch + size)).expect("an instruction")
    }

    #[test]
    fn mov_store_with_index() {
        // mov [rax+rcx*4+0x40], edx
        let f = run(
            &[0x89, 0x54, 0x88, 0x40],
            &regs(&[(RAX, 0x5000), (RCX, 3)]),
            0x504c,
            4,
        );
        assert_eq!(f.text, "mov [rax+rcx*4+40h],edx");
        assert_eq!((f.access, f.effective), ("write", Some(0x504c)));
        assert_eq!(f.start, 0x1000 + (MAX_LEN - 4) as u64);
    }

    #[test]
    fn add_to_memory_is_read_write() {
        // add dword ptr [rbx+8], 1
        let f = run(
            &[0x83, 0x43, 0x08, 0x01],
            &regs(&[(RBX, 0x7000)]),
            0x7008,
            4,
        );
        assert_eq!((f.access, f.effective), ("read-write", Some(0x7008)));
    }

    #[test]
    fn load_is_a_read() {
        // mov eax, [rbx+0x10]
        let f = run(&[0x8b, 0x43, 0x10], &regs(&[(RBX, 0x9000)]), 0x9010, 4);
        assert_eq!(f.text, "mov eax,[rbx+10h]");
        assert_eq!(f.access, "read");
    }

    #[test]
    fn push_writes_the_stack() {
        // push rax: writes [rsp] after rsp moved down, so rsp now points at it.
        let mut r = regs(&[(RAX, 1)]);
        r.gpr[4] = 0x8ff8;
        let f = run(&[0x50], &r, 0x8ff8, 8);
        assert_eq!((f.text.as_str(), f.access), ("push rax", "write"));
    }

    #[test]
    fn rep_movs_writes_rdi() {
        // rep movsb: after one step rdi has moved past the byte it wrote, so the
        // recomputed address misses; the instruction is still found.
        let r = regs(&[(RCX, 5)]);
        let f = run(&[0xf3, 0xa4], &r, 0x2000, 1);
        assert_eq!(f.text, "rep movsb [rdi],[rsi]");
    }

    #[test]
    fn gs_relative() {
        // mov rax, gs:[0x30] (Wine's TEB)
        let r = Regs {
            gs_base: 0x7ffe_0000,
            ..Regs::default()
        };
        let f = run(
            &[0x65, 0x48, 0x8b, 0x04, 0x25, 0x30, 0, 0, 0],
            &r,
            0x7ffe_0030,
            8,
        );
        assert_eq!(f.effective, Some(0x7ffe_0030));
    }

    #[test]
    fn prefers_the_candidate_that_covers_the_address() {
        // 48 89 41 08 is mov [rcx+8],rax; its tail 89 41 08 alone is mov [rcx+8],eax,
        // which covers the address too. The REX prefix belongs to the instruction.
        let f = run(
            &[0x48, 0x89, 0x41, 0x08],
            &regs(&[(RCX, 0x3000)]),
            0x3008,
            8,
        );
        assert_eq!(f.text, "mov [rcx+8],rax");
        assert_eq!(f.effective, Some(0x3008));
    }

    #[test]
    fn leaves_an_empty_rex_to_the_instruction_before() {
        // mov rax,[rsp+40h] then inc dword ptr [rax]: the 40 before ff 00 is the mov's
        // displacement, seen on the Deck (a hook placed there crashed the target).
        let f = run(
            &[0x48, 0x8b, 0x44, 0x24, 0x40, 0xff, 0x00],
            &regs(&[(RAX, 0x5000)]),
            0x5000,
            4,
        );
        assert_eq!(f.text, "inc dword ptr [rax]");
        assert_eq!(f.bytes, [0xff, 0x00]);
    }
}
