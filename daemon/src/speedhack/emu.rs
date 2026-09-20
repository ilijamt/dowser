//! A small x86-64 interpreter for the instructions the stub uses, so its encoded bytes run
//! in the tests on any machine (the stub itself only runs in a game on x86-64 Linux). The
//! call to the trampoline is the only escape: the test plays the original function there.
//! Several `Cpu`s stepped in turn over one `Mem` interleave like threads, one instruction
//! at a time (x86's stores are seen in order, as these are).

use iced_x86::{Decoder, DecoderOptions, Instruction, Mnemonic, OpKind, Register};

/// Flat memory: regions of bytes at addresses.
#[derive(Default)]
pub struct Mem {
    regions: Vec<(u64, Vec<u8>)>,
}

impl Mem {
    pub fn map(&mut self, at: u64, bytes: Vec<u8>) {
        self.regions.push((at, bytes));
    }

    fn slice(&mut self, a: u64, n: usize) -> &mut [u8] {
        let (start, b) = self
            .regions
            .iter_mut()
            .find(|(s, b)| a >= *s && a + n as u64 <= *s + b.len() as u64)
            .unwrap_or_else(|| panic!("the stub touched unmapped memory at 0x{a:x}"));
        let o = (a - *start) as usize;
        &mut b[o..o + n]
    }

    pub fn read(&mut self, a: u64, n: usize) -> u64 {
        let mut v = [0u8; 8];
        v[..n].copy_from_slice(self.slice(a, n));
        u64::from_le_bytes(v)
    }

    pub fn write(&mut self, a: u64, n: usize, v: u64) {
        self.slice(a, n).copy_from_slice(&v.to_le_bytes()[..n]);
    }

    pub fn bytes(&mut self, a: u64, n: usize) -> Vec<u8> {
        self.slice(a, n).to_vec()
    }
}

/// Returning here ends a call.
pub const RETURN: u64 = 0xdead_0000_0000_0001;

/// One thread: registers (rax..r15 by number), rip, the flags the stub tests.
pub struct Cpu {
    pub regs: [u64; 16],
    pub rip: u64,
    zf: bool,
    sf: bool,
    pub done: bool,
}

pub const RAX: usize = 0;
pub const RCX: usize = 1;
pub const RSP: usize = 4;

fn index(r: Register) -> usize {
    r.full_register() as usize - Register::RAX as usize
}

impl Cpu {
    /// A call to `entry` with rsp at `stack` (16-byte aligned) less the return address, so
    /// the callee sees rsp as after a `call`.
    pub fn call(mem: &mut Mem, entry: u64, stack: u64, rcx: u64) -> Self {
        assert_eq!(stack % 16, 0);
        let mut regs = [0x5a5a_5a5a_5a5a_5a5a; 16];
        regs[RSP] = stack - 8;
        regs[RCX] = rcx;
        mem.write(stack - 8, 8, RETURN);
        Self {
            regs,
            rip: entry,
            zf: false,
            sf: false,
            done: false,
        }
    }

    fn reg(&self, r: Register) -> u64 {
        let v = self.regs[index(r)];
        match r.size() {
            8 => v,
            4 => v & 0xffff_ffff,
            1 if (Register::AL..=Register::R15L).contains(&r) => v & 0xff,
            n => panic!("register {r:?} of {n} bytes"),
        }
    }

    fn set_reg(&mut self, r: Register, v: u64) {
        let i = index(r);
        match r.size() {
            8 => self.regs[i] = v,
            // Writing a 32-bit register clears the upper half.
            4 => self.regs[i] = v & 0xffff_ffff,
            n => panic!("writing register {r:?} of {n} bytes"),
        }
    }

    fn address(&self, ins: &Instruction) -> u64 {
        let base = match ins.memory_base() {
            Register::None => 0,
            Register::RIP => return ins.memory_displacement64(),
            r => self.reg(r),
        };
        let index = match ins.memory_index() {
            Register::None => 0,
            r => self.reg(r).wrapping_mul(ins.memory_index_scale() as u64),
        };
        base.wrapping_add(index)
            .wrapping_add(ins.memory_displacement64())
    }

    fn size(ins: &Instruction, i: u32) -> usize {
        match ins.op_kind(i) {
            OpKind::Register => ins.op_register(i).size(),
            OpKind::Memory => ins.memory_size().size(),
            // An immediate takes the size of the operand it goes with.
            _ if i > 0 => Self::size(ins, 0),
            _ => 8,
        }
    }

    fn get(&self, mem: &mut Mem, ins: &Instruction, i: u32) -> u64 {
        match ins.op_kind(i) {
            OpKind::Register => self.reg(ins.op_register(i)),
            OpKind::Memory => mem.read(self.address(ins), ins.memory_size().size()),
            _ => ins.immediate(i),
        }
    }

    fn set(&mut self, mem: &mut Mem, ins: &Instruction, i: u32, v: u64) {
        match ins.op_kind(i) {
            OpKind::Register => self.set_reg(ins.op_register(i), v),
            OpKind::Memory => mem.write(self.address(ins), ins.memory_size().size(), v),
            k => panic!("writing operand {k:?}"),
        }
    }

    fn flags(&mut self, v: u64, size: usize) {
        let bits = size as u32 * 8;
        let v = if bits == 64 { v } else { v & ((1 << bits) - 1) };
        self.zf = v == 0;
        self.sf = v >> (bits - 1) & 1 == 1;
    }

    /// Runs one instruction of `code` (at `code_at`). A `call` is handed to `original`
    /// (the trampoline's target), which plays the function and may change any volatile
    /// register.
    pub fn step(
        &mut self,
        mem: &mut Mem,
        code: &[u8],
        code_at: u64,
        original: &mut dyn FnMut(&mut Cpu, &mut Mem),
    ) {
        assert!(!self.done);
        let off = (self.rip - code_at) as usize;
        let mut dec = Decoder::with_ip(64, &code[off..], self.rip, DecoderOptions::NONE);
        let ins = dec.decode();
        assert!(!ins.is_invalid(), "invalid code at 0x{:x}", self.rip);
        let mut next = ins.next_ip();
        let sz = Self::size(&ins, 0);
        match ins.mnemonic() {
            Mnemonic::Mov => {
                let v = self.get(mem, &ins, 1);
                self.set(mem, &ins, 0, v);
            }
            Mnemonic::Lea => {
                let a = self.address(&ins);
                self.set(mem, &ins, 0, a);
            }
            m
            @ (Mnemonic::Add | Mnemonic::Sub | Mnemonic::Xor | Mnemonic::Cmp | Mnemonic::Test) => {
                let (a, b) = (self.get(mem, &ins, 0), self.get(mem, &ins, 1));
                let r = match m {
                    Mnemonic::Add => a.wrapping_add(b),
                    Mnemonic::Sub | Mnemonic::Cmp => a.wrapping_sub(b),
                    Mnemonic::Xor => a ^ b,
                    _ => a & b,
                };
                self.flags(r, sz);
                if matches!(m, Mnemonic::Add | Mnemonic::Sub | Mnemonic::Xor) {
                    self.set(mem, &ins, 0, r);
                }
            }
            Mnemonic::Inc => {
                let r = self.get(mem, &ins, 0).wrapping_add(1);
                self.flags(r, sz);
                self.set(mem, &ins, 0, r);
            }
            Mnemonic::Mul => {
                assert_eq!(sz, 8);
                let p = self.regs[RAX] as u128 * self.get(mem, &ins, 0) as u128;
                self.regs[RAX] = p as u64;
                self.regs[2] = (p >> 64) as u64;
            }
            Mnemonic::Shrd => {
                let n = self.get(mem, &ins, 2) as u32;
                let (d, s) = (self.get(mem, &ins, 0), self.get(mem, &ins, 1));
                let r = (d >> n) | (s << (64 - n));
                self.set(mem, &ins, 0, r);
            }
            Mnemonic::Cmpxchg => {
                assert!(ins.has_lock_prefix(), "cmpxchg without lock");
                let cur = self.get(mem, &ins, 0);
                if cur == self.regs[RAX] {
                    let v = self.get(mem, &ins, 1);
                    self.set(mem, &ins, 0, v);
                    self.zf = true;
                } else {
                    self.regs[RAX] = cur;
                    self.zf = false;
                }
            }
            Mnemonic::Je | Mnemonic::Jne | Mnemonic::Jns | Mnemonic::Js | Mnemonic::Jmp => {
                let taken = match ins.mnemonic() {
                    Mnemonic::Je => self.zf,
                    Mnemonic::Jne => !self.zf,
                    Mnemonic::Jns => !self.sf,
                    Mnemonic::Js => self.sf,
                    _ => true,
                };
                if taken {
                    next = ins.near_branch_target();
                }
            }
            Mnemonic::Call => {
                assert_eq!(
                    self.regs[RSP] % 16,
                    0,
                    "the original must see rsp as after a call"
                );
                original(self, mem);
                // The callee may change every volatile register (Windows x64).
                for r in [1, 2, 8, 9, 10, 11] {
                    self.regs[r] = 0xbad0_0000_0000_0000 | r as u64;
                }
            }
            Mnemonic::Ret => {
                let to = mem.read(self.regs[RSP], 8);
                self.regs[RSP] += 8;
                assert_eq!(to, RETURN, "the stub returned somewhere else");
                self.done = true;
            }
            Mnemonic::Pause => {}
            m => panic!("the emulator does not know {m:?}"),
        }
        self.rip = next;
    }
}
