//! Watch-list locations: an absolute address, `module+offset` or `$variable+offset`,
//! followed by pointer offsets.

use std::collections::BTreeMap;

use crate::memory::Memory;
use crate::modules::Modules;
use crate::value::{fmt_addr, fmt_offset, has_0x, parse_hex, split_sign};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Base {
    Abs(u64),
    Module {
        name: String,
        offset: u64,
    },
    /// A user variable (`$hub+0x10c`): the variable's own location, plus `offset`.
    Var {
        name: String,
        offset: u64,
    },
}

/// Most variables per address list.
pub const MAX_VARS: usize = 64;

/// User variables by name (without the `$`); a variable's location never uses another.
pub type Vars = BTreeMap<String, Location>;

/// A variable name: a letter or `_`, then letters, digits or `_`, at most 32.
pub fn check_var_name(name: &str) -> Result<(), String> {
    let mut c = name.chars();
    let ok = c
        .next()
        .is_some_and(|f| f.is_ascii_alphabetic() || f == '_')
        && c.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        && name.len() <= 32;
    if ok {
        Ok(())
    } else {
        Err(format!(
            "{name:?} is not a variable name: a letter or _, then letters, digits or _ (at most 32)"
        ))
    }
}

/// `[[base]+o1]+o2`: start at the base; for each offset read a pointer there and add it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Location {
    pub base: Base,
    pub offsets: Vec<i64>,
}

impl Location {
    pub fn absolute(addr: u64) -> Self {
        Self {
            base: Base::Abs(addr),
            offsets: Vec::new(),
        }
    }

    /// `base`: `0x7f12...` (absolute, the 0x is required), `Game.dll+0x1a2b`, `Game.dll`
    /// or `$var+0x10`. Offsets are hex with an optional sign and 0x.
    pub fn parse(base: &str, offsets: &[String]) -> Result<Self, String> {
        let b = base.trim();
        let base = if let Some(v) = b.strip_prefix('$') {
            let (name, off) = match v.split_once('+') {
                Some((n, o)) => (
                    n.trim(),
                    parse_hex(o.trim()).map_err(|_| format!("{o:?} is not a hex offset"))?,
                ),
                None => (v.trim(), 0),
            };
            check_var_name(name)?;
            Base::Var {
                name: name.into(),
                offset: off,
            }
        } else if has_0x(b) {
            Base::Abs(parse_hex(b).map_err(|_| format!("{b:?} is not a hex address"))?)
        } else {
            // Module names may contain '+' rarely, offsets never: split at the last one.
            let (name, off) = match b.rsplit_once('+') {
                Some((n, o)) => (
                    n.trim(),
                    parse_hex(o.trim()).map_err(|_| format!("{o:?} is not a hex offset"))?,
                ),
                None => (b, 0),
            };
            if name.is_empty() {
                return Err("give an address like 0x7f12ab or Game.dll+0x1a2b".into());
            }
            Base::Module {
                name: name.into(),
                offset: off,
            }
        };
        let offsets = offsets
            .iter()
            .map(|o| parse_offset(o).ok_or_else(|| format!("{o:?} is not a hex offset")))
            .collect::<Result<_, _>>()?;
        Ok(Self { base, offsets })
    }

    pub fn base_string(&self) -> String {
        match &self.base {
            Base::Abs(a) => fmt_addr(*a),
            Base::Module { name, offset } => format!("{name}+{}", fmt_addr(*offset)),
            Base::Var { name, offset: 0 } => format!("${name}"),
            Base::Var { name, offset } => format!("${name}+{}", fmt_addr(*offset)),
        }
    }

    pub fn offset_strings(&self) -> Vec<String> {
        self.offsets.iter().map(|&o| fmt_offset(o)).collect()
    }

    /// The final address, or None when the module is missing or a pointer is unreadable.
    /// A variable never resolves here; see `resolve_in`.
    pub fn resolve(&self, mem: &dyn Memory, modules: &Modules) -> Option<u64> {
        self.resolve_in(mem, modules, &Vars::new())
    }

    /// Like `resolve`, with `$variables` looked up in `vars`.
    pub fn resolve_in(&self, mem: &dyn Memory, modules: &Modules, vars: &Vars) -> Option<u64> {
        let mut addr = match &self.base {
            Base::Abs(a) => *a,
            Base::Module { name, offset } => modules.find(name)?.start.checked_add(*offset)?,
            Base::Var { name, offset } => {
                let v = vars.get(name)?;
                // Variables cannot nest, so this resolves without vars.
                v.resolve(mem, modules)?.checked_add(*offset)?
            }
        };
        for &off in &self.offsets {
            // A null pointer means the object does not exist (yet): no address.
            let p = read_ptr(mem, addr, modules.ptr_size).filter(|&p| p != 0)?;
            addr = p.checked_add_signed(off)?;
        }
        Some(addr)
    }

    /// The module this location starts in (none for a variable; see `needs_module_in`).
    pub fn needs_module(&self) -> Option<&str> {
        match &self.base {
            Base::Module { name, .. } => Some(name),
            Base::Var { .. } | Base::Abs(_) => None,
        }
    }

    /// The module this location starts in; for a variable, the one the variable starts in.
    pub fn needs_module_in<'a>(&'a self, vars: &'a Vars) -> Option<&'a str> {
        match &self.base {
            Base::Var { name, .. } => vars.get(name)?.needs_module(),
            _ => self.needs_module(),
        }
    }

    pub fn var(&self) -> Option<&str> {
        match &self.base {
            Base::Var { name, .. } => Some(name),
            _ => None,
        }
    }
}

pub fn read_ptr(mem: &dyn Memory, addr: u64, size: usize) -> Option<u64> {
    let mut b = [0u8; 8];
    (mem.read_at(addr, &mut b[..size]) == size).then(|| u64::from_le_bytes(b))
}

fn parse_offset(s: &str) -> Option<i64> {
    let (neg, t) = split_sign(s.trim());
    let v = i64::try_from(parse_hex(t).ok()?).ok()?;
    Some(if neg { -v } else { v })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::FakeMemory;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn parses_and_formats() {
        let l = Location::parse("Game.dll+1A2B", &s(&["0x18", "-8", "+0x20"])).unwrap();
        assert_eq!(
            l.base,
            Base::Module {
                name: "Game.dll".into(),
                offset: 0x1a2b
            }
        );
        assert_eq!(l.offsets, vec![0x18, -8, 0x20]);
        assert_eq!(l.base_string(), "Game.dll+0x1a2b");
        assert_eq!(l.offset_strings(), s(&["0x18", "-0x8", "0x20"]));
        assert_eq!(
            Location::parse("0x7f00", &[]).unwrap(),
            Location::absolute(0x7f00)
        );
        assert!(Location::parse("+0x10", &[]).is_err());
        assert!(Location::parse("0xzz", &[]).is_err());
        assert!(Location::parse("Game.dll", &s(&["1.5"])).is_err());
    }

    #[test]
    fn resolves_pointer_chains() {
        // Module at 0x1000 holds a pointer at +0x10 to 0x2000; 0x2000+0x8 points to 0x3000.
        let mut a = vec![0u8; 0x100];
        a[0x10..0x18].copy_from_slice(&0x2000u64.to_le_bytes());
        let mut b = vec![0u8; 0x100];
        b[0x8..0x10].copy_from_slice(&0x3000u64.to_le_bytes());
        let mem = FakeMemory::new()
            .with_region(0x1000, a)
            .with_region(0x2000, b)
            .with_region(0x3000, vec![0; 0x100]);
        let mods = Modules::one("Game.exe", 0x1000, 0x1100, 8);
        let l = Location::parse("game.EXE+0x10", &s(&["0x8", "0x40"])).unwrap();
        assert_eq!(l.resolve(&mem, &mods), Some(0x3040));
        let l = Location::parse("Game.exe+0x10", &s(&["0x10"])).unwrap();
        assert_eq!(l.resolve(&mem, &mods), Some(0x2010));
        // 0x2010 holds 0: a null pointer leads to unreadable memory.
        let l = Location::parse("Game.exe+0x10", &s(&["0x10", "0x0"])).unwrap();
        assert_eq!(l.resolve(&mem, &mods), None);
        assert_eq!(
            Location::parse("Other.dll", &[])
                .unwrap()
                .resolve(&mem, &mods),
            None
        );
        assert_eq!(mods.static_name(0x1020).as_deref(), Some("Game.exe+0x20"));
        assert_eq!(mods.static_name(0x2000), None);

        // 4-byte pointers (32-bit games) read only the low half.
        let mods4 = Modules {
            ptr_size: 4,
            ..mods
        };
        let l = Location::parse("Game.exe+0x10", &s(&["0x8"])).unwrap();
        assert_eq!(l.resolve(&mem, &mods4), Some(0x2008));
    }

    #[test]
    fn variables() {
        // Game.exe+0x10 holds 0x2000: $obj = [Game.exe+0x10], so $obj+0x8 is 0x2008.
        let mut a = vec![0u8; 0x100];
        a[0x10..0x18].copy_from_slice(&0x2000u64.to_le_bytes());
        let mut b = vec![0u8; 0x100];
        b[0x8..0x10].copy_from_slice(&0x3000u64.to_le_bytes());
        let mem = FakeMemory::new()
            .with_region(0x1000, a)
            .with_region(0x2000, b);
        let mods = Modules::one("Game.exe", 0x1000, 0x1100, 8);
        let mut vars = Vars::new();
        vars.insert(
            "obj".into(),
            Location::parse("Game.exe+0x10", &s(&["0"])).unwrap(),
        );
        let l = Location::parse("$obj+8", &[]).unwrap();
        assert_eq!(l.base_string(), "$obj+0x8");
        assert_eq!(l.var(), Some("obj"));
        assert_eq!(l.needs_module_in(&vars), Some("Game.exe"));
        assert_eq!(l.needs_module(), None);
        assert_eq!(l.resolve_in(&mem, &mods, &vars), Some(0x2008));
        assert_eq!(l.resolve(&mem, &mods), None, "no variables given");
        // Offsets follow pointers from the variable's address, as from a module.
        let l = Location::parse("$obj+0x8", &s(&["0x4"])).unwrap();
        assert_eq!(Location::parse("$obj", &[]).unwrap().base_string(), "$obj");
        assert_eq!(l.resolve_in(&mem, &mods, &vars), Some(0x3004));
        assert_eq!(
            Location::parse("$missing", &[])
                .unwrap()
                .resolve_in(&mem, &mods, &vars),
            None
        );
        assert!(Location::parse("$1x", &[]).is_err());
        assert!(Location::parse("$", &[]).is_err());
        assert!(Location::parse("$a b", &[]).is_err());
    }
}
