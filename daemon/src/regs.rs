//! x86-64 general registers as a stopped thread has them.

use iced_x86::Register;

use crate::value::fmt_addr;

/// The 64-bit general registers in encoding order (iced-x86's RAX..R15 too).
pub const GPR_NAMES: [&str; 16] = [
    "rax", "rcx", "rdx", "rbx", "rsp", "rbp", "rsi", "rdi", "r8", "r9", "r10", "r11", "r12", "r13",
    "r14", "r15",
];

/// A 64-bit general register: its index in `GPR_NAMES` (encoding order).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gpr(u8);

impl Gpr {
    pub const RAX: Gpr = Gpr(0);
    pub const RCX: Gpr = Gpr(1);
    pub const RDX: Gpr = Gpr(2);
    pub const RSP: Gpr = Gpr(4);
    pub const R11: Gpr = Gpr(11);

    /// By name (`rax`..`r15`, any case).
    pub fn parse(name: &str) -> Option<Gpr> {
        GPR_NAMES
            .iter()
            .position(|n| n.eq_ignore_ascii_case(name.trim()))
            .map(|i| Gpr(i as u8))
    }

    pub fn name(self) -> &'static str {
        GPR_NAMES[self.index()]
    }

    pub fn index(self) -> usize {
        self.0 as usize
    }

    pub fn iced(self) -> Register {
        // iced-x86 numbers RAX..R15 consecutively, in encoding order.
        Register::try_from(Register::RAX as usize + self.index()).expect("RAX..R15")
    }

    /// The 64-bit register `r` is part of (`r8d` gives r8), when it is a general one.
    pub fn from_iced(r: Register) -> Option<Gpr> {
        if !r.is_gpr() {
            return None;
        }
        let i = (r.full_register() as usize).checked_sub(Register::RAX as usize)?;
        (i < GPR_NAMES.len()).then_some(Gpr(i as u8))
    }
}

/// What a conditional catcher compares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operand {
    Reg(Gpr),
    /// `[rsp+offset]` as the hooked instruction sees it.
    Stack(u32),
}

/// General registers in `GPR_NAMES` order, plus rip, rflags and the fs/gs bases.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Regs {
    pub gpr: [u64; 16],
    pub rip: u64,
    pub rflags: u64,
    pub fs_base: u64,
    pub gs_base: u64,
}

impl Regs {
    /// Name and value, in the order a debugger shows them. The fs/gs bases are left out:
    /// they only serve to work out `fs:`/`gs:` operands.
    pub fn named(&self) -> Vec<(&'static str, String)> {
        let mut out: Vec<_> = GPR_NAMES
            .iter()
            .zip(self.gpr)
            .map(|(n, v)| (*n, fmt_addr(v)))
            .collect();
        out.push(("rip", fmt_addr(self.rip)));
        out.push(("rflags", fmt_addr(self.rflags)));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registers_by_name_and_iced() {
        assert_eq!(Gpr::parse(" R13 ").map(Gpr::iced), Some(Register::R13));
        assert_eq!(Gpr::parse("eax"), None);
        assert_eq!(Gpr::from_iced(Register::R8D), Gpr::parse("r8"));
        assert_eq!(Gpr::from_iced(Register::AH).map(Gpr::name), Some("rax"));
        assert_eq!(Gpr::from_iced(Register::RIP), None);
        assert_eq!(Gpr::from_iced(Register::XMM0), None);
        for (i, n) in GPR_NAMES.iter().enumerate() {
            assert_eq!(Gpr::from_iced(Gpr(i as u8).iced()).map(Gpr::name), Some(*n));
        }
    }
}
