//! Turns one Intel-syntax x86-64 instruction line into an iced `Instruction`.
//!
//! Operands may name a label, alloc, symbol or `$var`; those come back as
//! `Assembled::Symbolic` for the binding step. Numbers are hex unless written
//! `#<decimal>`. `[rip+N]` is iced's own form: N is the absolute target, not a
//! displacement.
//!
//! The encoding is found by trying every iced `Code` of the mnemonic with the
//! operands set by hand, keeping those that encode and decode back to the same
//! text, and taking the shortest (the first on a tie). Jumps and calls to a
//! symbol are always rel32.

use std::collections::HashMap;
use std::fmt;
use std::sync::OnceLock;

use iced_x86::{
    Code, Decoder, DecoderOptions, Encoder, Formatter, Instruction, IntelFormatter, Mnemonic,
    OpCodeOperandKind, OpKind, Register,
};

#[derive(Debug, Clone, PartialEq)]
pub enum Assembled {
    Instruction(Instruction),
    /// `instruction` holds a placeholder target (0) until the symbol is bound.
    Symbolic {
        instruction: Instruction,
        symbol: String,
        kind: SymbolKind,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymbolKind {
    /// A branch or call target; the bound target is the symbol's address plus `disp`.
    Branch { disp: i64 },
    /// A RIP-relative `[name+disp]`; the bound target is the symbol's address plus `disp`.
    Memory { disp: i64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsmError {
    pub line: u32,
    pub message: String,
}

impl fmt::Display for AsmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for AsmError {}

#[derive(Debug, Clone)]
enum Operand {
    Reg(Register),
    Imm(i64),
    Mem(Mem),
    /// A name, plus or minus a number (`Game.exe+1A0`).
    Symbol(String, i64),
}

#[derive(Debug, Clone)]
struct Mem {
    size: Option<usize>,
    base: Register,
    index: Register,
    scale: u32,
    disp: i64,
    has_disp: bool,
    symbol: Option<String>,
}

const MNEMONICS: &[&str] = &[
    "mov",
    "lea",
    "add",
    "sub",
    "cmp",
    "test",
    "and",
    "or",
    "xor",
    "inc",
    "dec",
    "imul",
    "push",
    "pop",
    "call",
    "jmp",
    "ret",
    "nop",
    "movss",
    "movsd",
    "cvtsi2ss",
    "cvtsi2sd",
    "cvtss2sd",
    "cvtsd2ss",
    "cvttss2si",
    "cvttsd2si",
];

const JCC: &[(&str, Code)] = &[
    ("jo", Code::Jo_rel32_64),
    ("jno", Code::Jno_rel32_64),
    ("jb", Code::Jb_rel32_64),
    ("jnae", Code::Jb_rel32_64),
    ("jae", Code::Jae_rel32_64),
    ("jnb", Code::Jae_rel32_64),
    ("je", Code::Je_rel32_64),
    ("jz", Code::Je_rel32_64),
    ("jne", Code::Jne_rel32_64),
    ("jnz", Code::Jne_rel32_64),
    ("jbe", Code::Jbe_rel32_64),
    ("jna", Code::Jbe_rel32_64),
    ("ja", Code::Ja_rel32_64),
    ("jnbe", Code::Ja_rel32_64),
    ("js", Code::Js_rel32_64),
    ("jns", Code::Jns_rel32_64),
    ("jp", Code::Jp_rel32_64),
    ("jpe", Code::Jp_rel32_64),
    ("jnp", Code::Jnp_rel32_64),
    ("jpo", Code::Jnp_rel32_64),
    ("jl", Code::Jl_rel32_64),
    ("jnge", Code::Jl_rel32_64),
    ("jge", Code::Jge_rel32_64),
    ("jnl", Code::Jge_rel32_64),
    ("jle", Code::Jle_rel32_64),
    ("jng", Code::Jle_rel32_64),
    ("jg", Code::Jg_rel32_64),
    ("jnle", Code::Jg_rel32_64),
    // jcxz, jecxz and jrcxz exist only as rel8, so a symbolic target is a short branch.
    ("jcxz", Code::Jcxz_rel8_16),
    ("jecxz", Code::Jecxz_rel8_64),
    ("jrcxz", Code::Jrcxz_rel8_64),
];

fn codes_by_mnemonic() -> &'static HashMap<String, Vec<Code>> {
    static MAP: OnceLock<HashMap<String, Vec<Code>>> = OnceLock::new();
    MAP.get_or_init(|| {
        let mut map: HashMap<String, Vec<Code>> = HashMap::new();
        for code in Code::values() {
            if code == Code::INVALID {
                continue;
            }
            let name = mnemonic_name(code.mnemonic());
            if MNEMONICS.contains(&name.as_str()) {
                map.entry(name).or_default().push(code);
            }
        }
        map
    })
}

fn mnemonic_name(m: Mnemonic) -> String {
    format!("{m:?}").to_ascii_lowercase()
}

fn register(name: &str) -> Option<Register> {
    static MAP: OnceLock<HashMap<String, Register>> = OnceLock::new();
    let map = MAP.get_or_init(|| {
        let mut m = HashMap::new();
        for r in Register::values() {
            if r.is_gpr() || r.is_xmm() || r == Register::RIP {
                let name = format!("{r:?}").to_ascii_lowercase();
                // iced names the low bytes of r8..r15 `r8l`; Intel writes `r8b`.
                if name.starts_with('r') && name.ends_with('l') && name.len() >= 3 {
                    m.insert(format!("{}b", &name[..name.len() - 1]), r);
                }
                m.insert(name, r);
            }
        }
        m
    });
    map.get(&name.to_ascii_lowercase()).copied()
}

fn is_name(s: &str) -> bool {
    let mut chars = s.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || matches!(c, '_' | '$' | '.'))
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '$' | '.' | '@'))
}

fn parse_number(s: &str) -> Option<i64> {
    let s = s.trim();
    let (neg, s) = match s.strip_prefix('-') {
        Some(r) => (true, r.trim()),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    let v: i128 = if let Some(d) = s.strip_prefix('#') {
        let (neg_dec, d) = match d.strip_prefix('-') {
            Some(r) => (true, r),
            None => (false, d),
        };
        if d.is_empty() || !d.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let n: i128 = d.parse().ok()?;
        if neg_dec { -n } else { n }
    } else {
        let h = s
            .strip_prefix("0x")
            .or_else(|| s.strip_prefix("0X"))
            .unwrap_or(s);
        if h.is_empty() || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        i128::from_str_radix(h, 16).ok()?
    };
    let v = if neg { -v } else { v };
    // Up to u64::MAX is accepted, as its bit pattern.
    if v > u64::MAX as i128 || v < i64::MIN as i128 {
        return None;
    }
    Some(v as i64)
}

fn starts_numeric(s: &str) -> bool {
    let s = s.trim_start_matches(['-', '+']).trim_start();
    s.starts_with('#') || s.starts_with(|c: char| c.is_ascii_digit())
}

fn check_addr_reg(r: Register) -> Result<(), String> {
    if !(r.is_gpr64() || r.is_gpr32() || r == Register::RIP) {
        return Err(format!(
            "{} cannot be used in an address",
            format!("{r:?}").to_ascii_lowercase()
        ));
    }
    Ok(())
}

fn parse_mem(text: &str, size: Option<usize>) -> Result<Mem, String> {
    let inner = text
        .strip_prefix('[')
        .and_then(|t| t.strip_suffix(']'))
        .ok_or_else(|| format!("bad memory operand '{text}'"))?;
    let mut mem = Mem {
        size,
        base: Register::None,
        index: Register::None,
        scale: 1,
        disp: 0,
        has_disp: false,
        symbol: None,
    };
    let mut rest = inner.trim();
    if rest.is_empty() {
        return Err("empty memory operand".into());
    }
    let mut first = true;
    while !rest.is_empty() {
        let (neg, r) = if let Some(r) = rest.strip_prefix('+') {
            (false, r.trim_start())
        } else if let Some(r) = rest.strip_prefix('-') {
            (true, r.trim_start())
        } else if first {
            (false, rest)
        } else {
            return Err(format!("expected + or - in '{text}'"));
        };
        first = false;
        let end = r.find(['+', '-']).unwrap_or(r.len());
        let term = r[..end].trim();
        rest = r[end..].trim_start();
        if term.is_empty() {
            return Err(format!("missing term in '{text}'"));
        }
        if let Some((reg, sc)) = term.split_once('*') {
            let reg = register(reg.trim()).ok_or_else(|| format!("bad index '{}'", reg.trim()))?;
            let scale = parse_number(sc).filter(|s| matches!(s, 1 | 2 | 4 | 8));
            let scale =
                scale.ok_or_else(|| format!("scale must be 1, 2, 4 or 8, not '{}'", sc.trim()))?;
            if neg || mem.index != Register::None {
                return Err(format!("bad index in '{text}'"));
            }
            check_addr_reg(reg)?;
            mem.index = reg;
            mem.scale = scale as u32;
        } else if let Some(reg) = register(term) {
            check_addr_reg(reg)?;
            if neg {
                return Err(format!("cannot subtract a register in '{text}'"));
            }
            if mem.base == Register::None {
                mem.base = reg;
            } else if mem.index == Register::None {
                mem.index = reg;
            } else {
                return Err(format!("too many registers in '{text}'"));
            }
        } else if starts_numeric(term) {
            let n = parse_number(term).ok_or_else(|| format!("bad number '{term}'"))?;
            mem.disp = mem
                .disp
                .wrapping_add(if neg { n.wrapping_neg() } else { n });
            mem.has_disp = true;
        } else if is_name(term) {
            if neg || mem.symbol.is_some() {
                return Err(format!("bad symbol use in '{text}'"));
            }
            mem.symbol = Some(term.to_string());
        } else {
            return Err(format!("bad term '{term}' in '{text}'"));
        }
    }
    if mem.symbol.is_some() && (mem.base != Register::None || mem.index != Register::None) {
        return Err(format!(
            "a symbol cannot be combined with registers in '{text}'"
        ));
    }
    if mem.base == Register::RIP && mem.index != Register::None {
        return Err("rip cannot have an index".into());
    }
    Ok(mem)
}

fn parse_operand(text: &str) -> Result<Operand, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("empty operand".into());
    }
    let lower = text.to_ascii_lowercase();
    for (name, bytes) in [
        ("byte", 1),
        ("word", 2),
        ("dword", 4),
        ("qword", 8),
        ("xmmword", 16),
    ] {
        if let Some(rest) = lower.strip_prefix(name)
            && let Some(after) = rest.trim_start().strip_prefix("ptr")
            && after.trim_start().starts_with('[')
        {
            let body = text[text.len() - after.trim_start().len()..].trim();
            return parse_mem(body, Some(bytes)).map(Operand::Mem);
        }
    }
    if text.starts_with('[') {
        return parse_mem(text, None).map(Operand::Mem);
    }
    if let Some(r) = register(text) {
        return Ok(Operand::Reg(r));
    }
    if starts_numeric(text) {
        return parse_number(text)
            .map(Operand::Imm)
            .ok_or_else(|| format!("bad number '{text}'"));
    }
    if is_name(text) {
        return Ok(Operand::Symbol(text.to_string(), 0));
    }
    // `name+N` or `name-N`: a label or module with an offset.
    if let Some(i) = text.rfind(['+', '-'])
        && i > 0
        && is_name(text[..i].trim())
        && register(text[..i].trim()).is_none()
        && let Some(n) = parse_number(&text[i..])
    {
        return Ok(Operand::Symbol(text[..i].trim().to_string(), n));
    }
    Err(format!("bad operand '{text}'"))
}

/// Assemble one Intel-syntax x86-64 instruction line (`line` is for error messages).
pub fn assemble_line(text: &str, line: u32) -> Result<Assembled, AsmError> {
    let err = |message: String| AsmError { line, message };
    let text = text.split(';').next().unwrap_or("").trim();
    if text.is_empty() {
        return Err(err("empty instruction".into()));
    }
    let (mnemonic, rest) = match text.split_once(char::is_whitespace) {
        Some((m, r)) => (m, r.trim()),
        None => (text, ""),
    };
    let mnemonic = mnemonic.to_ascii_lowercase();
    let mut ops = Vec::new();
    if !rest.is_empty() {
        for o in rest.split(',') {
            ops.push(parse_operand(o).map_err(|e| err(format!("{mnemonic}: {e}")))?);
        }
    }

    if let Some(&(_, code)) = JCC.iter().find(|(n, _)| *n == mnemonic) {
        return branch(&mnemonic, code, &ops).map_err(err);
    }
    if matches!(mnemonic.as_str(), "jmp" | "call")
        && matches!(
            ops.as_slice(),
            [] | [Operand::Symbol(..)] | [Operand::Imm(_)]
        )
    {
        let code = if mnemonic == "jmp" {
            Code::Jmp_rel32_64
        } else {
            Code::Call_rel32_64
        };
        return branch(&mnemonic, code, &ops).map_err(err);
    }
    let Some(codes) = codes_by_mnemonic().get(&mnemonic) else {
        return Err(err(format!("mnemonic '{mnemonic}' is not supported")));
    };
    general(&mnemonic, codes, ops).map_err(err)
}

fn branch(mnemonic: &str, code: Code, ops: &[Operand]) -> Result<Assembled, String> {
    match ops {
        [Operand::Symbol(name, disp)] => Ok(Assembled::Symbolic {
            instruction: Instruction::with_branch(code, 0).map_err(|e| e.to_string())?,
            symbol: name.clone(),
            kind: SymbolKind::Branch { disp: *disp },
        }),
        [Operand::Imm(target)] => Ok(Assembled::Instruction(
            Instruction::with_branch(code, *target as u64).map_err(|e| e.to_string())?,
        )),
        _ => Err(format!(
            "{mnemonic}: operand must be a label, symbol or address"
        )),
    }
}

fn describe(op: &Operand) -> &'static str {
    match op {
        Operand::Reg(r) if r.is_xmm() => "xmm register",
        Operand::Reg(_) => "register",
        Operand::Imm(_) => "immediate",
        Operand::Mem(_) => "memory",
        Operand::Symbol(..) => "symbol",
    }
}

fn general(mnemonic: &str, codes: &[Code], mut ops: Vec<Operand>) -> Result<Assembled, String> {
    let mut symbol = None;
    for op in &mut ops {
        match op {
            Operand::Symbol(name, _) => {
                return Err(format!(
                    "{mnemonic}: symbol '{name}' is only supported as a branch target or in [memory]"
                ));
            }
            Operand::Mem(m) => {
                if let Some(name) = m.symbol.take() {
                    if symbol.is_some() {
                        return Err(format!("{mnemonic}: only one symbol per instruction"));
                    }
                    symbol = Some((name, m.disp));
                    m.base = Register::RIP;
                    m.disp = 0;
                }
            }
            _ => {}
        }
    }
    let wanted = ops.iter().find_map(|o| match o {
        Operand::Mem(m) => Some(m.size),
        _ => None,
    });
    let mut best: Option<(usize, Instruction)> = None;
    let mut sizes = Vec::new();
    for &code in codes {
        if code.op_code().op_count() as usize != ops.len() {
            continue;
        }
        let Some(instr) = build(code, &ops) else {
            continue;
        };
        let Some(len) = verify(&instr) else { continue };
        let mem_size = instr.memory_size().size();
        if let Some(Some(s)) = wanted
            && mem_size != 0
            && mem_size != s
        {
            continue;
        }
        if !sizes.contains(&mem_size) {
            sizes.push(mem_size);
        }
        if best.as_ref().is_none_or(|(l, _)| len < *l) {
            best = Some((len, instr));
        }
    }
    let Some((_, instr)) = best else {
        let kinds: Vec<_> = ops.iter().map(describe).collect();
        return Err(format!(
            "{mnemonic}: no encoding accepts these operands ({})",
            kinds.join(", ")
        ));
    };
    // With a register operand the register fixes the size; otherwise the user must.
    let ambiguous = wanted == Some(None)
        && !ops.iter().any(|o| matches!(o, Operand::Reg(_)))
        && sizes.len() > 1;
    if ambiguous {
        return Err(format!(
            "{mnemonic}: operand size is ambiguous, add byte, word, dword or qword ptr"
        ));
    }
    Ok(match symbol {
        Some((symbol, disp)) => Assembled::Symbolic {
            instruction: instr,
            symbol,
            kind: SymbolKind::Memory { disp },
        },
        None => Assembled::Instruction(instr),
    })
}

fn build(code: Code, ops: &[Operand]) -> Option<Instruction> {
    use OpCodeOperandKind as K;
    let info = code.op_code();
    let mut i = Instruction::default();
    i.set_code(code);
    for (n, op) in ops.iter().enumerate() {
        let n = n as u32;
        match op {
            Operand::Reg(r) => {
                i.set_op_kind(n, OpKind::Register);
                i.set_op_register(n, *r);
            }
            Operand::Imm(v) => {
                let v = *v;
                match info.op_kind(n) {
                    K::imm8 => {
                        i.set_op_kind(n, OpKind::Immediate8);
                        if !(-128..=255).contains(&v) {
                            return None;
                        }
                        i.set_immediate8(v as u8);
                    }
                    K::imm8sex16 => {
                        i.set_op_kind(n, OpKind::Immediate8to16);
                        i.set_immediate8to16(i8::try_from(v).ok()? as i16);
                    }
                    K::imm8sex32 => {
                        i.set_op_kind(n, OpKind::Immediate8to32);
                        i.set_immediate8to32(i8::try_from(v).ok()? as i32);
                    }
                    K::imm8sex64 => {
                        i.set_op_kind(n, OpKind::Immediate8to64);
                        i.set_immediate8to64(i8::try_from(v).ok()? as i64);
                    }
                    K::imm16 => {
                        i.set_op_kind(n, OpKind::Immediate16);
                        if !(-32768..=65535).contains(&v) {
                            return None;
                        }
                        i.set_immediate16(v as u16);
                    }
                    K::imm32 => {
                        i.set_op_kind(n, OpKind::Immediate32);
                        if !(i32::MIN as i64..=u32::MAX as i64).contains(&v) {
                            return None;
                        }
                        i.set_immediate32(v as u32);
                    }
                    K::imm32sex64 => {
                        i.set_op_kind(n, OpKind::Immediate32to64);
                        i.set_immediate32to64(i32::try_from(v).ok()? as i64);
                    }
                    K::imm64 => {
                        i.set_op_kind(n, OpKind::Immediate64);
                        i.set_immediate64(v as u64);
                    }
                    _ => return None,
                }
            }
            Operand::Mem(m) => {
                i.set_op_kind(n, OpKind::Memory);
                i.set_memory_base(m.base);
                i.set_memory_index(m.index);
                i.set_memory_index_scale(m.scale);
                i.set_memory_displacement64(m.disp as u64);
                // iced's displacement size is the address size (8 for 64-bit registers,
                // also with a 32-bit displacement), or 1 for an 8-bit displacement.
                let addr = if m.base.is_gpr32() || m.index.is_gpr32() {
                    4
                } else {
                    8
                };
                let size = if m.base == Register::RIP || m.base == Register::None {
                    addr
                } else if !m.has_disp || m.disp == 0 {
                    0
                } else if i8::try_from(m.disp).is_ok() {
                    1
                } else {
                    addr
                };
                i.set_memory_displ_size(size);
            }
            Operand::Symbol(..) => return None,
        }
    }
    Some(i)
}

/// The encoded length, when the instruction encodes and decodes back to the same text.
fn verify(instr: &Instruction) -> Option<usize> {
    // `[rip+N]` holds the absolute target: encoded next to it, any target is in reach.
    let ip = if instr.memory_base() == Register::RIP {
        instr.memory_displacement64()
    } else {
        0
    };
    let mut enc = Encoder::new(64);
    let len = enc.encode(instr, ip).ok()?;
    let bytes = enc.take_buffer();
    let mut dec = Decoder::with_ip(64, &bytes, ip, DecoderOptions::NONE);
    let back = dec.decode();
    if back.is_invalid() || back.len() != len {
        return None;
    }
    let (mut a, mut b) = (String::new(), String::new());
    let mut f = IntelFormatter::new();
    f.format(instr, &mut a);
    f.format(&back, &mut b);
    (a == b).then_some(len)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asm(text: &str) -> Instruction {
        match assemble_line(text, 1).unwrap_or_else(|e| panic!("{text}: {e}")) {
            Assembled::Instruction(i) => i,
            other => panic!("{text}: unexpected {other:?}"),
        }
    }

    fn bytes_at(i: &Instruction, ip: u64) -> Vec<u8> {
        let mut e = Encoder::new(64);
        e.encode(i, ip).unwrap();
        e.take_buffer()
    }

    fn text_at(i: &Instruction, ip: u64) -> String {
        let b = bytes_at(i, ip);
        let mut d = Decoder::with_ip(64, &b, ip, DecoderOptions::NONE);
        let mut s = String::new();
        IntelFormatter::new().format(&d.decode(), &mut s);
        s
    }

    fn roundtrip(text: &str, want: &str) {
        assert_eq!(text_at(&asm(text), 0), want, "{text}");
    }

    fn fails(text: &str, needle: &str) {
        let e = assemble_line(text, 7).unwrap_err();
        assert_eq!(e.line, 7);
        assert!(e.message.contains(needle), "{text}: {}", e.message);
    }

    #[test]
    fn moves() {
        roundtrip("mov rax, rbx", "mov rax,rbx");
        roundtrip("mov rax, 0x10", "mov rax,10h");
        roundtrip("mov rax, 10", "mov rax,10h");
        roundtrip("mov rax, #16", "mov rax,10h");
        roundtrip("MOV EAX, #-1", "mov eax,0FFFFFFFFh");
        roundtrip("mov rax, 0x1122334455667788", "mov rax,1122334455667788h");
        roundtrip(
            "mov dword ptr [rax+rbx*4+10], ecx",
            "mov [rax+rbx*4+10h],ecx",
        );
        roundtrip("mov byte ptr [rax], 5", "mov byte ptr [rax],5");
        roundtrip("mov dword ptr [rax], 5", "mov dword ptr [rax],5");
        roundtrip("mov qword ptr [rsp+#8], 0", "mov qword ptr [rsp+8],0");
        roundtrip("mov rax, [rbp-8]", "mov rax,[rbp-8]");
        roundtrip("mov al, [rbp]", "mov al,[rbp]");
        roundtrip("mov r15d, [r13]", "mov r15d,[r13]");
        roundtrip("mov [r12], r9b", "mov [r12],r9b");
        roundtrip("mov ax, word ptr [rdi]", "mov ax,[rdi]");
        roundtrip("mov rax, [0x1000]", "mov rax,[1000h]");
        roundtrip("mov rax, [rcx*8+0x20]", "mov rax,[rcx*8+20h]");
        roundtrip("mov ah, bl", "mov ah,bl");
        roundtrip("mov sil, dil", "mov sil,dil");
    }

    #[test]
    fn arithmetic() {
        roundtrip("add rax, rbx", "add rax,rbx");
        roundtrip("sub ecx, edx", "sub ecx,edx");
        roundtrip("cmp al, 5", "cmp al,5");
        roundtrip("test eax, eax", "test eax,eax");
        roundtrip("and rax, 0xFF", "and rax,0FFh");
        roundtrip("or ecx, edx", "or ecx,edx");
        roundtrip("xor eax, eax", "xor eax,eax");
        roundtrip("inc rax", "inc rax");
        roundtrip("dec ecx", "dec ecx");
        roundtrip("imul rax, rbx", "imul rax,rbx");
        roundtrip("imul rax, rbx, 10", "imul rax,rbx,10h");
        roundtrip("add dword ptr [rax+4], 1", "add dword ptr [rax+4],1");
        // Displacements past a signed byte take 32 bits (iced: address size 8).
        roundtrip("mov [rsi+0x80], r8d", "mov [rsi+80h],r8d");
        roundtrip("mov eax, [rbp-0x81]", "mov eax,[rbp-81h]");
        roundtrip("lea rax, [rbx+rcx*8+0x1000]", "lea rax,[rbx+rcx*8+1000h]");
        roundtrip("mov eax, [rcx*4+0x10]", "mov eax,[rcx*4+10h]");
        roundtrip("sub rsp, 28", "sub rsp,28h");
        roundtrip("inc dword ptr [rax]", "inc dword ptr [rax]");
    }

    #[test]
    fn stack_and_misc() {
        roundtrip("push rax", "push rax");
        roundtrip("pop rbx", "pop rbx");
        roundtrip("push r12", "push r12");
        roundtrip("push 10", "push 10h");
        roundtrip("ret", "ret");
        roundtrip("nop", "nop");
        assert_eq!(bytes_at(&asm("nop"), 0), [0x90]);
        assert_eq!(bytes_at(&asm("ret"), 0), [0xC3]);
        roundtrip("call rax", "call rax");
        roundtrip("jmp qword ptr [rax]", "jmp qword ptr [rax]");
        roundtrip("lea rax, [rbx+rcx*2+8]", "lea rax,[rbx+rcx*2+8]");
        assert_eq!(bytes_at(&asm("mov eax, 5"), 0), [0xB8, 5, 0, 0, 0]);
        assert_eq!(bytes_at(&asm("mov eax, 5 ; tail"), 0).len(), 5);
    }

    #[test]
    fn rip_relative_literal_is_the_target() {
        let i = asm("lea rax, [rip+1234]");
        assert_eq!(text_at(&i, 0x1000), "lea rax,[1234h]");
    }

    #[test]
    fn rip_relative_literal_far_from_zero() {
        // A real game address: the check must not encode it at 0, out of rel32 reach.
        let i = asm("mov eax, dword ptr [rip+0x7ff612345678]");
        assert_eq!(text_at(&i, 0x7ff6_1234_0000), "mov eax,[7FF612345678h]");
    }

    #[test]
    fn symbol_with_an_offset() {
        let Assembled::Symbolic { symbol, kind, .. } =
            assemble_line("jmp Game.exe+1A0", 1).unwrap()
        else {
            panic!()
        };
        assert_eq!(
            (symbol.as_str(), kind),
            ("Game.exe", SymbolKind::Branch { disp: 0x1a0 })
        );
        let Assembled::Symbolic { kind, .. } = assemble_line("call lbl-8", 1).unwrap() else {
            panic!()
        };
        assert_eq!(kind, SymbolKind::Branch { disp: -8 });
        let Assembled::Symbolic { symbol, kind, .. } =
            assemble_line("mov eax, [Game.exe+2000]", 1).unwrap()
        else {
            panic!()
        };
        assert_eq!(
            (symbol.as_str(), kind),
            ("Game.exe", SymbolKind::Memory { disp: 0x2000 })
        );
        fails("mov rax, rbx+5", "bad operand");
    }

    #[test]
    fn sse() {
        roundtrip("movss xmm0, dword ptr [rax]", "movss xmm0,[rax]");
        roundtrip("movss dword ptr [rax+8], xmm1", "movss [rax+8],xmm1");
        roundtrip("movss xmm0, xmm9", "movss xmm0,xmm9");
        roundtrip("movsd xmm2, qword ptr [rbx]", "movsd xmm2,[rbx]");
        roundtrip("cvtsi2ss xmm0, eax", "cvtsi2ss xmm0,eax");
        roundtrip("cvtsi2sd xmm0, rax", "cvtsi2sd xmm0,rax");
        roundtrip(
            "cvtsi2sd xmm0, dword ptr [rax]",
            "cvtsi2sd xmm0,dword ptr [rax]",
        );
        roundtrip("cvtss2sd xmm0, xmm1", "cvtss2sd xmm0,xmm1");
        roundtrip("cvtsd2ss xmm0, xmm1", "cvtsd2ss xmm0,xmm1");
        roundtrip("cvttss2si eax, xmm0", "cvttss2si eax,xmm0");
        roundtrip("cvttsd2si rax, xmm0", "cvttsd2si rax,xmm0");
    }

    #[test]
    fn branch_to_symbol_is_rel32_and_binds() {
        for (text, len, want) in [
            ("jmp some_label", 5, "jmp 0000000000002000h"),
            ("call some_label", 5, "call 0000000000002000h"),
            ("je some_label", 6, "je 0000000000002000h"),
            ("jnle some_label", 6, "jg 0000000000002000h"),
        ] {
            let Assembled::Symbolic {
                mut instruction,
                symbol,
                kind,
            } = assemble_line(text, 1).unwrap()
            else {
                panic!("{text}")
            };
            assert_eq!(symbol, "some_label");
            assert_eq!(kind, SymbolKind::Branch { disp: 0 });
            // Bound to a target a rel8 could reach: still the long form.
            instruction.set_near_branch64(0x2000);
            assert_eq!(bytes_at(&instruction, 0x1fff0).len(), len, "{text}");
            assert_eq!(text_at(&instruction, 0x1000), want);
        }
    }

    #[test]
    fn every_condition() {
        for name in [
            "je", "jz", "jne", "jnz", "jg", "jnle", "jge", "jnl", "jl", "jnge", "jle", "jng", "ja",
            "jnbe", "jae", "jnb", "jb", "jnae", "jbe", "jna", "jo", "jno", "js", "jns", "jp",
            "jpe", "jnp", "jpo",
        ] {
            let a = assemble_line(&format!("{name} lbl"), 1).unwrap();
            let Assembled::Symbolic { instruction, .. } = a else {
                panic!("{name}")
            };
            assert_eq!(bytes_at(&instruction, 0).len(), 6, "{name}");
        }
        for name in ["jcxz", "jecxz", "jrcxz"] {
            assert!(matches!(
                assemble_line(&format!("{name} lbl"), 1).unwrap(),
                Assembled::Symbolic { .. }
            ));
        }
    }

    #[test]
    fn branch_to_address() {
        let i = asm("jmp 2000");
        assert_eq!(text_at(&i, 0x1000), "jmp 0000000000002000h");
        assert_eq!(bytes_at(&i, 0x1000).len(), 5);
    }

    #[test]
    fn rip_relative_symbol_binds() {
        for (text, disp) in [
            ("mov eax, [counter]", 0),
            ("mov eax, dword ptr [counter+8]", 8),
            ("mov [counter+10], eax", 0x10),
            ("lea rax, [counter-4]", -4),
        ] {
            let Assembled::Symbolic {
                mut instruction,
                symbol,
                kind,
            } = assemble_line(text, 1).unwrap()
            else {
                panic!("{text}")
            };
            assert_eq!(symbol, "counter");
            assert_eq!(kind, SymbolKind::Memory { disp });
            assert!(instruction.is_ip_rel_memory_operand());
            let target = 0x5000u64.wrapping_add(disp as u64);
            instruction.set_memory_displacement64(target);
            let b = bytes_at(&instruction, 0x1000);
            let mut d = Decoder::with_ip(64, &b, 0x1000, DecoderOptions::NONE);
            assert_eq!(d.decode().ip_rel_memory_address(), target, "{text}");
        }
    }

    #[test]
    fn errors_name_the_line() {
        fails("frobnicate rax", "not supported");
        fails("mov rax", "no encoding");
        fails("mov rax, rbx, rcx", "no encoding");
        fails("mov eax, rbx", "no encoding");
        fails("mov [rax], [rbx]", "no encoding");
        fails("mov byte ptr [rax], 300", "no encoding");
        fails("mov [rax], 5", "ambiguous");
        fails("mov rax, [rax+rbx*3]", "scale");
        fails("mov rax, [rax+rbx+rcx]", "too many");
        fails("mov rax, [xmm0]", "address");
        fails("mov rax, some_label", "symbol");
        fails("mov rax, [lbl+rax]", "symbol");
        fails("jmp", "label");
        fails("je rax", "label");
        fails("mov rax, #zz", "bad");
        fails("", "empty");
        assert_eq!(
            assemble_line("bogus", 12).unwrap_err().to_string(),
            "line 12: mnemonic 'bogus' is not supported"
        );
    }
}
