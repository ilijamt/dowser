//! x86-64 general registers as a stopped thread has them.

use crate::value::fmt_addr;

/// The 64-bit general registers in encoding order (iced-x86's RAX..R15 too).
pub const GPR_NAMES: [&str; 16] = [
    "rax", "rcx", "rdx", "rbx", "rsp", "rbp", "rsi", "rdi", "r8", "r9", "r10", "r11", "r12", "r13",
    "r14", "r15",
];

/// Index into `GPR_NAMES` of a 64-bit general register by name (any case).
pub fn gpr_index(name: &str) -> Option<usize> {
    GPR_NAMES
        .iter()
        .position(|n| n.eq_ignore_ascii_case(name.trim()))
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
    /// Name and value, in the order a debugger shows them.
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
