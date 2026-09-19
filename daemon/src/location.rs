//! Watch-list locations: an absolute address, `module+offset`, `$variable+offset` or a
//! named path into an IL2CPP game (`Class::field.field[0]`, `@asset.field`,
//! `@0x7f12.field`), followed by pointer offsets.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::memory::Memory;
use crate::modules::Modules;
use crate::value::{fmt_addr, fmt_offset, has_0x, parse_hex, parse_offset};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Base {
    Abs(u64),
    Module {
        /// Shared: a pointer scan names the same few modules in up to a million paths.
        name: Arc<str>,
        offset: u64,
    },
    /// A user variable (`$hub+0x10c`): the variable's own location, plus `offset`.
    Var {
        name: String,
        offset: u64,
    },
    /// Fields by name from a static field, or from a variable holding the start of a path.
    Named(NamePath),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Root {
    /// `Class::field`.
    Static { class: String, field: String },
    /// `$name`: a variable whose location is a named path.
    Var(String),
    /// `@0x7f12...`: the object at that address.
    Object(u64),
    /// `@id` or `@name`: an asset of the game's asset engine (`engines`), its object.
    Asset(String),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Step {
    /// `.name`
    Field(String),
    /// `[...]`: an array or list index, or a dictionary key.
    Index(String),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct NamePath {
    pub root: Root,
    pub steps: Vec<Step>,
}

/// Resolves named paths: the IL2CPP data of the attached game.
pub trait Names: Send + Sync + std::fmt::Debug {
    /// The address the path leads to (a variable root already replaced).
    fn resolve(&self, mem: &dyn Memory, modules: &Modules, path: &NamePath) -> Option<u64>;
}

impl NamePath {
    fn steps_string(steps: &[Step]) -> String {
        steps
            .iter()
            .map(|s| match s {
                Step::Field(f) => format!(".{f}"),
                Step::Index(i) => format!("[{i}]"),
            })
            .collect()
    }

    /// Parses the steps after the root: `.field` and `[index]`, any number.
    pub fn parse_steps(mut t: &str) -> Result<Vec<Step>, String> {
        let mut steps = Vec::new();
        let ident = |c: char| c.is_ascii_alphanumeric() || "_<>`".contains(c);
        while !t.is_empty() {
            if let Some(r) = t.strip_prefix('.') {
                let n = r.find(|c: char| !ident(c)).unwrap_or(r.len());
                if n == 0 {
                    return Err(format!("a field name is missing before {r:?}"));
                }
                steps.push(Step::Field(r[..n].into()));
                t = &r[n..];
            } else if let Some(r) = t.strip_prefix('[') {
                let end = r.find(']').ok_or("a [ has no ]")?;
                let i = r[..end].trim();
                if i.is_empty() {
                    return Err("[] needs an index or a key".into());
                }
                steps.push(Step::Index(i.into()));
                t = &r[end + 1..];
            } else {
                return Err(format!("expected .field or [index] at {t:?}"));
            }
        }
        Ok(steps)
    }

    /// `Class::field.steps`, `$var.steps`, `@asset.steps` or `@0x...steps`.
    fn parse(b: &str) -> Result<Option<Self>, String> {
        if let Some(v) = b.strip_prefix('@') {
            let at = v.find(['.', '[']).unwrap_or(v.len());
            let key = v[..at].trim();
            if key.is_empty() {
                return Err("@ needs an asset id or name, or an object's address (@0x...)".into());
            }
            let root = if has_0x(key) {
                Root::Object(parse_hex(key).map_err(|_| format!("{key:?} is not a hex address"))?)
            } else {
                Root::Asset(key.into())
            };
            return Ok(Some(Self {
                root,
                steps: Self::parse_steps(&v[at..])?,
            }));
        }
        if let Some(v) = b.strip_prefix('$') {
            let Some(at) = v.find(['.', '[']) else {
                return Ok(None);
            };
            let name = &v[..at];
            check_var_name(name)?;
            return Ok(Some(Self {
                root: Root::Var(name.into()),
                steps: Self::parse_steps(&v[at..])?,
            }));
        }
        let Some((class, rest)) = b.split_once("::") else {
            return Ok(None);
        };
        let class = class.trim();
        let n = rest.find(['.', '[']).unwrap_or(rest.len());
        let field = rest[..n].trim();
        if class.is_empty() || field.is_empty() {
            return Err("a named location reads Class::staticField.field[index]".into());
        }
        Ok(Some(Self {
            root: Root::Static {
                class: class.into(),
                field: field.into(),
            },
            steps: Self::parse_steps(&rest[n..])?,
        }))
    }

    /// The path with a variable root replaced by the path the variable holds (a named path
    /// with no offsets, not itself starting from a variable).
    pub fn joined(&self, vars: &Vars) -> Option<NamePath> {
        let Root::Var(name) = &self.root else {
            return Some(self.clone());
        };
        match vars.get(name)? {
            Location {
                base: Base::Named(start),
                offsets,
            } if offsets.is_empty() && !matches!(start.root, Root::Var(_)) => {
                let mut steps = start.steps.clone();
                steps.extend(self.steps.iter().cloned());
                Some(NamePath {
                    root: start.root.clone(),
                    steps,
                })
            }
            _ => None,
        }
    }

    pub fn to_text(&self) -> String {
        let root = match &self.root {
            Root::Static { class, field } => format!("{class}::{field}"),
            Root::Var(v) => format!("${v}"),
            Root::Object(a) => format!("@{}", fmt_addr(*a)),
            Root::Asset(k) => format!("@{k}"),
        };
        root + &Self::steps_string(&self.steps)
    }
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

/// `base`, or `base_2`, `base_3`, ... (cut to stay within 32 characters): the first that
/// is not in `taken`, case ignored. `base` must be ASCII.
pub fn free_name(base: &str, taken: &[&str]) -> String {
    let free = |n: &str| !taken.iter().any(|t| t.eq_ignore_ascii_case(n));
    if free(base) {
        return base.into();
    }
    (2..)
        .map(|k| {
            let tail = format!("_{k}");
            let mut b = base.to_string();
            b.truncate(32 - tail.len());
            b + &tail
        })
        .find(|n| free(n))
        .expect("some suffix is free")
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
        let base = if let Some(p) = NamePath::parse(b)? {
            Base::Named(p)
        } else if let Some(v) = b.strip_prefix('$') {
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
            Base::Named(p) => p.to_text(),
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
            Base::Named(p) => {
                let path = p.joined(vars)?;
                modules.names.as_ref()?.resolve(mem, modules, &path)?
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
            // IL2CPP's classes; the module list carries the resolver.
            Base::Named(_) => Some(crate::modules::GAME_ASSEMBLY),
            Base::Var { .. } | Base::Abs(_) => None,
        }
    }

    /// The module this location starts in; for a variable, the one the variable starts in.
    pub fn needs_module_in<'a>(&'a self, vars: &'a Vars) -> Option<&'a str> {
        match &self.base {
            Base::Var { name, .. }
            | Base::Named(NamePath {
                root: Root::Var(name),
                ..
            }) => vars.get(name)?.needs_module(),
            _ => self.needs_module(),
        }
    }

    pub fn var(&self) -> Option<&str> {
        match &self.base {
            Base::Var { name, .. }
            | Base::Named(NamePath {
                root: Root::Var(name),
                ..
            }) => Some(name),
            _ => None,
        }
    }
}

pub fn read_ptr(mem: &dyn Memory, addr: u64, size: usize) -> Option<u64> {
    let mut b = [0u8; 8];
    (mem.read_at(addr, &mut b[..size]) == size).then(|| u64::from_le_bytes(b))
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
    fn asset_and_object_roots() {
        for (text, root) in [
            ("@0x7F00.hp", Root::Object(0x7f00)),
            ("@-42.extra[2]", Root::Asset("-42".into())),
            ("@Sword.stats.power", Root::Asset("Sword".into())),
            ("@Sword", Root::Asset("Sword".into())),
        ] {
            let l = Location::parse(text, &[]).unwrap();
            let Base::Named(p) = &l.base else {
                panic!("{text} is not a named path")
            };
            assert_eq!(p.root, root, "{text}");
            assert_eq!(Location::parse(&l.base_string(), &[]).unwrap(), l, "{text}");
        }
        assert_eq!(
            Location::parse("@0x7F00.hp", &[]).unwrap().base_string(),
            "@0x7f00.hp"
        );
        assert!(Location::parse("@", &[]).is_err());
        assert!(Location::parse("@.x", &[]).is_err());
        assert!(Location::parse("@0xzz", &[]).is_err());
        // A variable holding an @ path continues it.
        let mut vars = Vars::new();
        vars.insert("s".into(), Location::parse("@Sword.stats", &[]).unwrap());
        let Base::Named(p) = Location::parse("$s.power", &[]).unwrap().base else {
            panic!()
        };
        assert_eq!(p.joined(&vars).unwrap().to_text(), "@Sword.stats.power");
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
