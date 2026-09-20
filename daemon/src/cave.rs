//! "New script here": Cheat Engine's code-cave template at an instruction.
//!
//! The instructions a 5-byte jump there would overwrite (`inject::steal`, refused for the
//! same reasons a catcher is) are written back as text under `originalcode:`, to run from
//! the cave. Branch targets and RIP-relative operands keep their absolute address:
//! `module+offset` when it lies in a module image (so the script still fits after the
//! module moves), else `[rip+0x...]` (the assembler's absolute form) or `jmp 0x...`.
//! Every line is checked: assembled again at the instruction's own address it must
//! decode to the same instruction. One the assembler cannot write is kept as `db` bytes
//! when it runs the same anywhere; one that depends on its address is refused.

use iced_x86::{Decoder, DecoderOptions, Encoder, Formatter, Instruction, IntelFormatter, OpKind};

use crate::assembler::{Assembled, SymbolKind, assemble_line};
use crate::inject::{self, JMP_LEN};
use crate::modules::Modules;

/// The alloc's size, hex as the script writes it: one page.
const ALLOC: &str = "1000";

/// Intel syntax as `assembler.rs` reads it: `0x` numbers, no branch sizes.
fn formatter() -> IntelFormatter {
    let mut f = IntelFormatter::new();
    let o = f.options_mut();
    o.set_hex_prefix("0x");
    o.set_hex_suffix("");
    o.set_leading_zeros(false);
    o.set_branch_leading_zeros(false);
    o.set_add_leading_zero_to_hex_numbers(false);
    o.set_show_branch_size(false);
    o.set_space_after_operand_separator(true);
    f
}

fn text(f: &mut IntelFormatter, i: &Instruction) -> String {
    let mut s = String::new();
    f.format(i, &mut s);
    s
}

/// A module name the assembler reads as one symbol (`Game.exe`; a name with a dot).
fn plain(name: &str) -> bool {
    name.contains('.')
        && name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.'))
}

/// The module image holding `a`: its name and start.
fn module_of(mods: &Modules, a: u64) -> Option<(&str, u64)> {
    mods.images()
        .find(|m| (m.start..m.end).contains(&a))
        .map(|m| (m.name.as_str(), m.start))
}

/// `at` as an address line and `alloc` take it: `Game.exe+200`, `"my game"+200`, or
/// `0x...`.
pub fn place(at: u64, mods: &Modules) -> String {
    match module_of(mods, at) {
        Some((name, start)) if plain(name) => format!("{name}+{:X}", at - start),
        Some((name, start)) => format!("\"{name}\"+{:X}", at - start),
        None => format!("0x{at:X}"),
    }
}

fn is_branch(i: &Instruction) -> bool {
    (0..i.op_count()).any(|n| {
        matches!(
            i.op_kind(n),
            OpKind::NearBranch16 | OpKind::NearBranch32 | OpKind::NearBranch64
        )
    })
}

/// The ways to write `ins`, best first: its target as `module+offset`, then absolute.
fn candidates(f: &mut IntelFormatter, ins: &Instruction, mods: &Modules) -> Vec<String> {
    let t = text(f, ins);
    let target = if ins.is_ip_rel_memory_operand() {
        Some(ins.ip_rel_memory_address())
    } else if is_branch(ins) {
        Some(ins.near_branch_target())
    } else {
        return vec![t];
    };
    let Some(target) = target else {
        return vec![t];
    };
    let abs = format!("0x{target:X}");
    let swap = |by: &str| -> Option<String> {
        if ins.is_ip_rel_memory_operand() {
            let from = format!("[{abs}]");
            t.contains(&from)
                .then(|| t.replacen(&from, &format!("[{by}]"), 1))
        } else {
            t.strip_suffix(&abs).map(|head| format!("{head}{by}"))
        }
    };
    let mut out = Vec::new();
    if let Some((name, start)) = module_of(mods, target)
        && plain(name)
        && let Some(s) = swap(&format!("{name}+0x{:X}", target - start))
    {
        out.push(s);
    }
    let absolute = if ins.is_ip_rel_memory_operand() {
        swap(&format!("rip+{abs}"))
    } else {
        Some(t)
    };
    out.extend(absolute);
    out
}

/// Whether `line`, assembled at `ins`'s address, is `ins` again: the same text with
/// every target absolute. A branch must be rel32, or it might not reach from the cave.
fn same(f: &mut IntelFormatter, line: &str, ins: &Instruction, mods: &Modules) -> bool {
    let Ok(a) = assemble_line(line, 1) else {
        return false;
    };
    let mut i = match a {
        Assembled::Instruction(i) => i,
        Assembled::Symbolic {
            mut instruction,
            symbol,
            kind,
        } => {
            let Some(m) = mods.find(&symbol) else {
                return false;
            };
            match kind {
                SymbolKind::Branch { disp } => {
                    instruction.set_near_branch64(m.start.wrapping_add(disp as u64))
                }
                SymbolKind::Memory { disp } => {
                    instruction.set_memory_displacement64(m.start.wrapping_add(disp as u64))
                }
            }
            instruction
        }
    };
    i.set_ip(ins.ip());
    let mut enc = Encoder::new(64);
    let Ok(len) = enc.encode(&i, ins.ip()) else {
        return false;
    };
    if is_branch(ins) && len < JMP_LEN {
        return false;
    }
    let bytes = enc.take_buffer();
    let back = Decoder::with_ip(64, &bytes, ins.ip(), DecoderOptions::NONE).decode();
    !back.is_invalid() && text(f, &back) == text(f, ins)
}

fn hex(b: &[u8]) -> String {
    b.iter()
        .map(|x| format!("{x:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// One stolen instruction as a script line.
fn line(
    f: &mut IntelFormatter,
    ins: &Instruction,
    bytes: &[u8],
    mods: &Modules,
) -> Result<String, String> {
    let shown = text(f, ins);
    if let Some(l) = candidates(f, ins, mods)
        .into_iter()
        .find(|l| same(f, l, ins, mods))
    {
        return Ok(l);
    }
    if ins.is_ip_rel_memory_operand() || is_branch(ins) {
        return Err(format!(
            "the instruction at 0x{:x} ({shown}) cannot be written in a script: \
             the assembler does not know it, and as bytes it would not work from the cave",
            ins.ip()
        ));
    }
    Ok(format!("db {}  // {shown}", hex(bytes)))
}

/// The code-cave template at `at`, whose code starts `code` (at least `inject::READ`
/// bytes when readable).
pub fn code_cave(code: &[u8], at: u64, mods: &Modules) -> Result<String, String> {
    let stolen = inject::steal(code, at)?;
    let mut f = formatter();
    let mut original = Vec::new();
    let mut comments = Vec::new();
    for ins in stolen.instructions() {
        let start = (ins.ip() - at) as usize;
        let bytes = &stolen.bytes()[start..start + ins.len()];
        original.push(line(&mut f, ins, bytes, mods)?);
        comments.push(format!("// {}", text(&mut f, ins)));
    }
    let place = place(at, mods);
    let len = stolen.bytes().len();
    let nops = match len - JMP_LEN {
        0 => String::new(),
        n => format!("nop {n:X}\n"),
    };
    Ok(format!(
        "[ENABLE]\n\
         alloc(newmem, {ALLOC}, {place})\n\
         label(returnhere)\n\
         label(originalcode)\n\
         label(exit)\n\
         \n\
         newmem:\n\
         // your code here\n\
         \n\
         originalcode:\n\
         {original}\n\
         \n\
         exit:\n\
         jmp returnhere\n\
         \n\
         {place}:\n\
         jmp newmem\n\
         {nops}\
         returnhere:\n\
         \n\
         [DISABLE]\n\
         {comments}\n\
         {place}:\n\
         db {bytes}\n\
         dealloc(newmem)\n",
        original = original.join("\n"),
        comments = comments.join("\n"),
        bytes = hex(stolen.bytes()),
    ))
}

/// A script name for a template at `at`, not among `taken` (case ignored):
/// `Game_exe_200`, or `inject_7FF612340000` outside a module.
pub fn suggest_name(at: u64, mods: &Modules, taken: &[&str]) -> String {
    let base = match module_of(mods, at) {
        Some((name, start)) => {
            let off = format!("_{:X}", at - start);
            let mut m: String = name
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect();
            if !m.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
                m.insert(0, '_');
            }
            m.truncate(32 - off.len());
            m + &off
        }
        None => format!("inject_{at:X}"),
    };
    crate::location::free_name(&base, taken)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auto_assembler::parse;
    use crate::location::Vars;
    use crate::memory::FakeMemory;
    use crate::resolve::resolve;
    use std::collections::HashMap;

    const BASE: u64 = 0x1_4000_0000;
    const AT: u64 = BASE + 0x200;

    fn game(code: &[u8]) -> (FakeMemory, Modules) {
        let mut image = vec![0xcc; 0x1000];
        image[0x200..0x200 + code.len()].copy_from_slice(code);
        (
            FakeMemory::new().with_region(BASE, image),
            Modules::one("Game.exe", BASE, BASE + 0x1000, 8),
        )
    }

    fn read(mem: &FakeMemory, at: u64) -> Vec<u8> {
        let mut b = vec![0; inject::READ];
        let n = crate::memory::Memory::read_at(mem, at, &mut b);
        b.truncate(n);
        b
    }

    /// The template for `code` at `AT`, checked: it parses, resolves, the hook is a jump
    /// and NOPs over the stolen bytes, and the cave decodes to `want` then the jump back.
    fn check(code: &[u8], want: &[&str]) -> String {
        let (mem, mods) = game(code);
        let t = code_cave(&read(&mem, AT), AT, &mods).unwrap();
        let s = parse(&t).unwrap_or_else(|e| panic!("{e}\n{t}"));
        let p = resolve(&s.enable, &mem, &mods, &HashMap::new(), &Vars::new(), &[])
            .unwrap_or_else(|e| panic!("{e}\n{t}"));
        let cave = p.allocs[0].address;
        let hook = p.writes.iter().find(|w| w.address == AT).unwrap();
        let stolen = hook.original.len();
        assert_eq!(hook.new[0], 0xe9, "{t}");
        let rel = i32::from_le_bytes(hook.new[1..5].try_into().unwrap());
        assert_eq!(AT as i64 + 5 + rel as i64, cave as i64);
        assert!(hook.new[5..].iter().all(|&b| b == 0x90));
        assert_eq!(hook.original, code[..stolen]);
        let c = p.writes.iter().find(|w| w.address == cave).unwrap();
        let mut f = formatter();
        let mut dec = Decoder::with_ip(64, &c.new, cave, DecoderOptions::NONE);
        let mut got = Vec::new();
        while dec.can_decode() {
            got.push(text(&mut f, &dec.decode()));
        }
        let mut expect: Vec<String> = want.iter().map(|s| s.to_string()).collect();
        expect.push(format!("jmp 0x{:X}", AT + stolen as u64));
        assert_eq!(got, expect, "{t}");
        // [DISABLE] writes the original bytes back.
        let d = resolve(
            s.disable.as_ref().unwrap(),
            &mem,
            &mods,
            &[("newmem".to_string(), cave)].into(),
            &Vars::new(),
            &[],
        )
        .unwrap();
        assert_eq!(d.writes[0].address, AT);
        assert_eq!(d.writes[0].new, code[..stolen]);
        t
    }

    #[test]
    fn two_short_instructions() {
        let t = check(
            &[0x89, 0x68, 0x44, 0x89, 0xd8, 0xc3],
            &["mov [rax+0x44], ebp", "mov eax, ebx"],
        );
        assert!(t.contains("alloc(newmem, 1000, Game.exe+200)"), "{t}");
        assert!(t.contains("Game.exe+200:\njmp newmem\nreturnhere:"), "{t}");
        assert!(
            t.contains(
                "// mov [rax+0x44], ebp\n// mov eax, ebx\nGame.exe+200:\ndb 89 68 44 89 D8\n"
            ),
            "{t}"
        );
    }

    #[test]
    fn displacement_past_a_byte_is_text() {
        // A field write at a large offset: a 32-bit displacement.
        let t = check(
            &[0x44, 0x89, 0x86, 0x80, 0, 0, 0, 0xc3],
            &["mov [rsi+0x80], r8d"],
        );
        assert!(t.contains("originalcode:\nmov [rsi+0x80], r8d\n"), "{t}");
        assert!(t.contains("nop 2"), "{t}");
    }

    #[test]
    fn one_long_instruction_needs_nops() {
        // mov dword ptr [rbx+0x1234], 0x64: 10 bytes, so 5 NOPs follow the jump.
        let code = [0xc7, 0x83, 0x34, 0x12, 0, 0, 0x64, 0, 0, 0, 0xc3];
        let t = check(&code, &["mov dword ptr [rbx+0x1234], 0x64"]);
        assert!(t.contains("jmp newmem\nnop 5\nreturnhere:"), "{t}");
    }

    #[test]
    fn rip_relative_keeps_its_target() {
        // mov rax,[rip+0x100] inside the module: written as Game.exe+offset.
        let t = check(
            &[0x48, 0x8b, 0x05, 0, 1, 0, 0, 0xc3],
            &[&format!("mov rax, [0x{:X}]", AT + 7 + 0x100)],
        );
        assert!(t.contains("mov rax, [Game.exe+0x307]"), "{t}");
        // Outside any module: the absolute `[rip+...]` form.
        let t = check(
            &[0x8b, 0x05, 0, 0, 0, 0x10, 0xc3],
            &[&format!("mov eax, [0x{:X}]", AT + 6 + 0x1000_0000)],
        );
        assert!(
            t.contains(&format!("mov eax, [rip+0x{:X}]", AT + 6 + 0x1000_0000)),
            "{t}"
        );
    }

    #[test]
    fn a_relative_branch_keeps_its_target() {
        // mov [rax+44h],ebp, then je short +0x20: rel32 from the cave, same target.
        let t = check(
            &[0x89, 0x68, 0x44, 0x74, 0x20, 0xc3],
            &["mov [rax+0x44], ebp", &format!("je 0x{:X}", AT + 5 + 0x20)],
        );
        assert!(t.contains("je Game.exe+0x225"), "{t}");
        // A call that ends the stolen run.
        check(
            &[0x89, 0x68, 0x44, 0xe8, 0, 1, 0, 0, 0xc3],
            &[
                "mov [rax+0x44], ebp",
                &format!("call 0x{:X}", AT + 8 + 0x100),
            ],
        );
    }

    #[test]
    fn unknown_instructions_become_bytes_or_are_refused() {
        // cpuid (unknown to the assembler, runs the same anywhere) is kept as bytes.
        let t = check(
            &[0x0f, 0xa2, 0x89, 0x68, 0x44, 0xc3],
            &["cpuid", "mov [rax+0x44], ebp"],
        );
        assert!(t.contains("db 0F A2  // cpuid"), "{t}");
        // jrcxz is rel8 only: from the cave it may not reach.
        let (mem, mods) = game(&[0xe3, 0x10, 0x89, 0x68, 0x44, 0xc3]);
        let e = code_cave(&read(&mem, AT), AT, &mods).unwrap_err();
        assert!(e.contains("jrcxz"), "{e}");
        // The catcher's refusals: a branch into the stolen bytes.
        let (mem, mods) = game(&[0xeb, 0xfe, 0x90, 0x90, 0x90, 0x90]);
        let e = code_cave(&read(&mem, AT), AT, &mods).unwrap_err();
        assert!(e.contains("branches into the bytes"), "{e}");
    }

    #[test]
    fn places_and_names() {
        let mods = Modules::one("Game.exe", BASE, BASE + 0x1000, 8);
        assert_eq!(place(AT, &mods), "Game.exe+200");
        assert_eq!(place(0x7ff0_0000, &mods), "0x7FF00000");
        let odd = Modules::one("my game", BASE, BASE + 0x1000, 8);
        assert_eq!(place(AT, &odd), "\"my game\"+200");
        assert_eq!(suggest_name(AT, &mods, &[]), "Game_exe_200");
        assert_eq!(
            suggest_name(AT, &mods, &["game_exe_200", "Game_exe_200_2"]),
            "Game_exe_200_3"
        );
        assert_eq!(suggest_name(0x7ff0_0000, &mods, &[]), "inject_7FF00000");
        let digit = Modules::one("7days.exe", BASE, BASE + 0x1000, 8);
        assert_eq!(suggest_name(AT, &digit, &[]), "_7days_exe_200");
        let long = Modules::one(&"x".repeat(40), BASE, BASE + 0x1000, 8);
        let n = suggest_name(AT, &long, &[]);
        assert!(n.len() <= 32 && n.ends_with("_200"), "{n}");
    }
}
