//! Named locations: from a static field to a value by field names,
//! indexes and dictionary keys, read through the runtime's classes on every resolve.

use super::{ClassName, Il2cpp, read, read_u64, u16_at, u32_at, u64_at};
use crate::location::{NamePath, Root, Step};
use crate::memory::Memory;

/// A boxed value type's header, counted in its field offsets.
const BOXED_HEADER: i64 = 0x10;
/// Parents followed when looking a field up.
const MAX_DEPTH: usize = 16;
/// An array's length and first element.
const ARRAY_LEN: u64 = 0x18;
const ARRAY_DATA: u64 = 0x20;

#[derive(Clone, Copy, Debug)]
pub struct FieldRef {
    pub offset: i32,
    /// Its `Il2CppType`.
    pub ty: u64,
    pub is_static: bool,
    /// The class that declares it (for a static field, whose storage it has).
    pub class: u64,
}

/// Where a path has got to: a slot's address and the type of what it holds.
#[derive(Clone, Copy, Debug, Default)]
pub struct Slot {
    pub addr: u64,
    pub ty: u64,
    /// An engine's context, carried along the path from where its member was taken (a
    /// Photon Quantum frame, whose heap the component's pointers lead into); 0 for none.
    pub ctx: u64,
    /// The start of a path at an object (`@0x...`): `addr` is the object itself, not a
    /// slot holding a pointer to it, and `ty` its class's type.
    pub direct: bool,
}

/// A list's storage, for the list editor: a `List<T>`'s, or one an engine owns
/// (`PathExt::list`). Elements sit one after another from `data`.
#[derive(Clone, Copy, Debug)]
pub struct ListParts {
    /// Element 0.
    pub data: u64,
    pub count: u64,
    /// Room before the game would have to grow it.
    pub capacity: u64,
    pub element: u64,
    /// The element count, a 4-byte integer.
    pub count_at: u64,
    /// A 4-byte counter bumped on every change, when the list has one.
    pub version_at: Option<u64>,
}

impl ListParts {
    pub fn at(&self, i: u64) -> u64 {
        self.data + i * self.element
    }
}

/// What a slot holds, by its type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Held {
    /// A reference: the slot holds a pointer to an object (or null).
    Object,
    /// A struct stored in place, of this class.
    Struct(u64),
    /// A number, an enum, or another type with no fields to follow.
    Value,
}

/// What an engine's own slot holds, for the browser.
pub struct Elements {
    /// Its type, as the browser names it.
    pub ty: String,
    pub len: u64,
    /// The index step that reaches each element (without brackets), and its slot.
    pub items: Vec<(String, Slot)>,
    /// Each element shown like a field (a number to edit, an asset to change), not only
    /// as a row to open.
    pub as_fields: bool,
}

/// Something an engine adds to an object or struct besides its fields, for the browser.
pub struct Member {
    /// The field step that reaches it.
    pub name: String,
    pub slot: Slot,
    pub ty: String,
    /// What it holds, in a few words ("3 entities", "6 items").
    pub text: String,
    pub open: bool,
}

/// Path steps an engine adds on top of IL2CPP's fields (`engines::quantum` for Photon
/// Quantum's components), so the resolver itself stays engine-free. Its slots may carry a
/// `ty` of its own, which only it understands (`owns`).
pub trait PathExt: Send + Sync + std::fmt::Debug {
    /// A field step `name` on object `obj` of class `k` (for a struct, its address less
    /// the boxed header), which has no such field; `ctx` is the slot's context.
    fn field(
        &self,
        il: &Il2cpp,
        mem: &dyn Memory,
        ctx: u64,
        obj: u64,
        k: u64,
        name: &str,
    ) -> Option<Slot>;
    /// Whether `ty` is one of its own slot types; index steps on those go to `index`.
    fn owns(&self, ty: u64) -> bool;
    fn index(&self, il: &Il2cpp, mem: &dyn Memory, at: Slot, key: &str) -> Option<Slot>;
    /// For the browser: what object or struct `obj` of class `k` holds besides its
    /// fields.
    fn members(&self, il: &Il2cpp, mem: &dyn Memory, ctx: u64, obj: u64, k: u64) -> Vec<Member>;
    /// For the browser: one of its own slots' elements, the first `max`.
    fn elements(&self, il: &Il2cpp, mem: &dyn Memory, at: Slot, max: u64) -> Option<Elements>;
    /// For the list editor: the storage of one of its own slots that is a list.
    fn list(&self, _il: &Il2cpp, _mem: &dyn Memory, _at: Slot) -> Option<ListParts> {
        None
    }
}

impl Il2cpp {
    /// Adds an engine's path steps; the first one set stays.
    pub fn set_ext(&self, ext: std::sync::Arc<dyn PathExt>) {
        let _ = self.cache.ext.set(ext);
    }

    pub fn ext(&self) -> Option<&dyn PathExt> {
        self.cache.ext.get().map(|e| &**e)
    }

    /// The class a pointer type (`Foo*`) points at, when that is a struct or class.
    pub fn pointee_class(&self, mem: &dyn Memory, ty: u64) -> Option<u64> {
        let (kind, data) = self.type_kind(mem, ty)?;
        if kind != 0x0f {
            return None;
        }
        let (kind, def) = self.type_kind(mem, data)?;
        matches!(kind, 0x11 | 0x12)
            .then(|| self.def_index(def))
            .flatten()
            .and_then(|i| self.class_ptr(mem, i))
    }

    /// A struct's size in memory: its instance size less the boxed header.
    pub fn value_size(&self, mem: &dyn Memory, k: u64) -> Option<u64> {
        read(mem, k + self.layout.instance_size, 4)
            .map(|b| u32_at(&b, 0) as u64)?
            .checked_sub(BOXED_HEADER as u64)
    }

    /// How many bytes a slot of type `ty` takes, when known.
    pub fn type_size(&self, mem: &dyn Memory, ty: u64) -> Option<u64> {
        let (kind, data) = self.type_kind(mem, ty)?;
        Some(match kind {
            0x02 | 0x04 | 0x05 => 1,
            0x03 | 0x06 | 0x07 => 2,
            0x08 | 0x09 | 0x0c => 4,
            0x0a | 0x0b | 0x0d | 0x0f | 0x18 | 0x19 => 8,
            0x11 => {
                let k = self.def_index(data).and_then(|i| self.class_ptr(mem, i))?;
                return self.value_size(mem, k);
            }
            _ if self.held(mem, ty) == Held::Object => 8,
            _ => return None,
        })
    }

    /// A C# fixed buffer (`fixed byte x[16]`): the compiler's `<x>e__FixedBuffer` struct,
    /// whose one field is the first element and whose size covers them all. Its element
    /// type, element size and length.
    pub fn fixed_buffer(&self, mem: &dyn Memory, k: u64) -> Option<(u64, u64, u64)> {
        let (_, name) = self.class_name_at(mem, k)?;
        if !(name.starts_with('<') && name.ends_with(">e__FixedBuffer")) {
            return None;
        }
        let f = self
            .field_of(mem, k, "FixedElementField")
            .filter(|f| !f.is_static)?;
        let size = self.type_size(mem, f.ty).filter(|&s| s > 0)?;
        Some((f.ty, size, self.value_size(mem, k)? / size))
    }

    /// A class's own methods: name, parameter count and the `Il2CppType` it returns.
    pub fn method_types(&self, mem: &dyn Memory, k: u64) -> Vec<(String, u8, u64)> {
        let l = self.layout;
        let Some(b) = read(mem, k, l.class_len) else {
            return Vec::new();
        };
        let mp = u64_at(&b, l.methods);
        let mc = (u16_at(&b, l.method_count) as usize).min(super::MAX_MEMBERS);
        let Some(list) = (mp != 0).then(|| read(mem, mp, mc * 8)).flatten() else {
            return Vec::new();
        };
        list.as_chunks::<8>()
            .0
            .iter()
            .filter_map(|w| {
                let mb = read(mem, u64::from_le_bytes(*w), l.method_len)?;
                (u64_at(&mb, l.m_klass) == k).then(|| {
                    (
                        self.cstr(mem, u64_at(&mb, l.m_name)),
                        mb[l.m_argc as usize],
                        u64_at(&mb, l.m_return),
                    )
                })
            })
            .collect()
    }

    /// A generic instance type (`FixedArray<int>`): its generic class's name and the type
    /// arguments.
    pub fn generic_args(&self, mem: &dyn Memory, ty: u64) -> Option<(ClassName, Vec<u64>)> {
        let (kind, data) = self.type_kind(mem, ty)?;
        if kind != 0x15 {
            return None;
        }
        let g = read(mem, data, 16)?;
        let (_, def) = self.type_kind(mem, u64_at(&g, 0))?;
        let name = self.name(mem, self.def_index(def)?)?;
        let inst = read(mem, u64_at(&g, 8), 16)?;
        let argv = u64_at(&inst, 8);
        let args = (0..(u32_at(&inst, 0) as u64).min(8))
            .map(|j| read_u64(mem, argv + 8 * j))
            .collect::<Option<Vec<_>>>()?;
        Some((name, args))
    }

    /// A class's own `Il2CppType` (`byval_arg`).
    pub fn class_type(&self, k: u64) -> u64 {
        k + self.layout.byval_arg
    }

    /// The loaded class of table entry `index`.
    pub fn class_ptr(&self, mem: &dyn Memory, index: usize) -> Option<u64> {
        (index < self.count)
            .then(|| read_u64(mem, self.table + 8 * index as u64))
            .flatten()
            .filter(|&k| k != 0)
    }

    /// A class's parent class.
    pub fn parent_of(&self, mem: &dyn Memory, k: u64) -> Option<u64> {
        read_u64(mem, k + self.layout.parent).filter(|&p| p != 0)
    }

    /// A class's name and namespace, read cheaply.
    pub fn class_name_at(&self, mem: &dyn Memory, k: u64) -> Option<(String, String)> {
        let b = read(mem, k, self.layout.this as usize + 8)?;
        Some((
            self.cstr(mem, u64_at(&b, self.layout.namespace)),
            self.cstr(mem, u64_at(&b, self.layout.name)),
        ))
    }

    /// `Namespace.Name` of the class at `k`, when `k` is a class at all.
    pub fn class_full_name(&self, mem: &dyn Memory, k: u64) -> Option<String> {
        if !self.is_class(mem, k) {
            return None;
        }
        let (ns, n) = self.class_name_at(mem, k)?;
        Some(if ns.is_empty() {
            n
        } else {
            format!("{ns}.{n}")
        })
    }

    /// Field `name` of class `k` or one of its parents; `Name` also matches the
    /// compiler's `<Name>k__BackingField`. Found ones are cached by class and name.
    pub fn field_of(&self, mem: &dyn Memory, k: u64, name: &str) -> Option<FieldRef> {
        let key = (k, name.to_string());
        if let Some(f) = self.cache.fields.lock().unwrap().get(&key) {
            return Some(*f);
        }
        let l = self.layout;
        let backing = format!("<{name}>k__BackingField");
        let mut c = k;
        for _ in 0..MAX_DEPTH {
            if c == 0 {
                break;
            }
            let b = read(mem, c, l.class_len)?;
            let fp = u64_at(&b, l.fields);
            let fc = u16_at(&b, l.field_count) as usize;
            if fp != 0
                && fc > 0
                && let Some(fb) = read(mem, fp, fc * super::FIELD_LEN)
            {
                for f in fb.as_chunks::<{ super::FIELD_LEN }>().0 {
                    if u64_at(f, 16) != c {
                        break;
                    }
                    let n = self.cstr(mem, u64_at(f, 0));
                    if n == name || n == backing {
                        let ty = u64_at(f, 8);
                        let attrs = read(mem, ty + 8, 4).map_or(0, |a| u32_at(&a, 0) as u16);
                        let r = FieldRef {
                            offset: u32_at(f, 24) as i32,
                            ty,
                            is_static: attrs & super::FIELD_ATTRIBUTE_STATIC != 0,
                            class: c,
                        };
                        if attrs & super::FIELD_ATTRIBUTE_LITERAL != 0 {
                            return None;
                        }
                        self.cache.fields.lock().unwrap().insert(key, r);
                        return Some(r);
                    }
                }
            }
            c = u64_at(&b, l.parent);
        }
        None
    }

    /// What a slot of type `ty` holds.
    pub fn held(&self, mem: &dyn Memory, ty: u64) -> Held {
        let Some((kind, data)) = self.type_kind(mem, ty) else {
            return Held::Value;
        };
        match kind {
            // string, class, array, genericinst of a class, object, szarray
            0x0e | 0x12 | 0x14 | 0x1c | 0x1d => Held::Object,
            0x15 => {
                let def = read_u64(mem, data).unwrap_or(0);
                match self.type_kind(mem, def).map(|t| t.0) {
                    Some(0x12) => Held::Object,
                    _ => Held::Value,
                }
            }
            0x11 => match self.def_index(data).and_then(|i| self.class_ptr(mem, i)) {
                // An enum has no fields to follow.
                Some(k) if !self.is_enum(mem, k) => Held::Struct(k),
                _ => Held::Value,
            },
            _ => Held::Value,
        }
    }

    fn is_enum(&self, mem: &dyn Memory, k: u64) -> bool {
        read_u64(mem, k + self.layout.parent)
            .and_then(|p| self.class_name_at(mem, p))
            .is_some_and(|(ns, n)| ns == "System" && n == "Enum")
    }

    /// The object a slot points at, and its class.
    pub fn object(&self, mem: &dyn Memory, slot: u64) -> Option<(u64, u64)> {
        let obj = read_u64(mem, slot).filter(|&p| p != 0)?;
        let k = read_u64(mem, obj).filter(|&k| self.is_class(mem, k))?;
        Some((obj, k))
    }

    /// What a slot holds; a path's start at an object holds that object.
    pub fn held_at(&self, mem: &dyn Memory, at: Slot) -> Held {
        if at.direct {
            Held::Object
        } else {
            self.held(mem, at.ty)
        }
    }

    /// The object a reference slot leads to (0 for null): the one it points at, or the
    /// object a path starts at.
    pub fn target(&self, mem: &dyn Memory, at: Slot) -> Option<u64> {
        if at.direct {
            Some(at.addr)
        } else {
            read_u64(mem, at.addr)
        }
    }

    /// The object a reference slot leads to, and its class.
    pub fn object_in(&self, mem: &dyn Memory, at: Slot) -> Option<(u64, u64)> {
        if !at.direct {
            return self.object(mem, at.addr);
        }
        let k = read_u64(mem, at.addr).filter(|&k| self.is_class(mem, k))?;
        Some((at.addr, k))
    }

    /// A path's start at the object `obj` (`@0x...`), when its header names a class.
    pub fn object_slot(&self, mem: &dyn Memory, obj: u64) -> Option<Slot> {
        let k = read_u64(mem, obj).filter(|&k| obj != 0 && self.is_class(mem, k))?;
        Some(Slot {
            addr: obj,
            ty: self.class_type(k),
            ctx: 0,
            direct: true,
        })
    }

    /// Element `i` of the array object `arr`.
    fn element(&self, mem: &dyn Memory, arr: u64, i: u64, ctx: u64) -> Option<Slot> {
        let ak = read_u64(mem, arr)?;
        let ek = read_u64(mem, ak + self.layout.element_class).filter(|&k| k != 0)?;
        let size = read(mem, ak + self.layout.element_size, 4).map(|b| u32_at(&b, 0) as u64)?;
        let len = read_u64(mem, arr + ARRAY_LEN)?;
        (i < len && size > 0).then(|| Slot {
            addr: arr + ARRAY_DATA + i * size,
            ty: self.class_type(ek),
            ctx,
            direct: false,
        })
    }

    /// The static field a path starts at.
    pub fn static_slot(&self, mem: &dyn Memory, k: u64, field: &str) -> Option<Slot> {
        let f = self.field_of(mem, k, field).filter(|f| f.is_static)?;
        let statics = read_u64(mem, f.class + self.layout.static_fields).filter(|&s| s != 0)?;
        (f.offset >= 0).then(|| Slot {
            addr: statics + f.offset as u64,
            ty: f.ty,
            ctx: 0,
            direct: false,
        })
    }

    /// One step from `at`.
    pub fn step(&self, mem: &dyn Memory, at: Slot, step: &Step) -> Option<Slot> {
        self.step_in(mem, at, step).map(|(s, _)| s)
    }

    /// One step from `at`, and the object the new slot lies in when the step entered one
    /// (None when it stays in the same object, e.g. a struct field).
    pub fn step_in(&self, mem: &dyn Memory, at: Slot, step: &Step) -> Option<(Slot, Option<u64>)> {
        match step {
            Step::Field(name) => {
                let (base, k, holder) = match self.held_at(mem, at) {
                    Held::Object => {
                        let (obj, k) = self.object_in(mem, at)?;
                        (obj as i64, k, Some(obj))
                    }
                    Held::Struct(k) => (at.addr as i64 - BOXED_HEADER, k, None),
                    Held::Value => return None,
                };
                let Some(f) = self.field_of(mem, k, name) else {
                    // Engine members live outside the object: no holder for copies.
                    let s = self.ext()?.field(self, mem, at.ctx, base as u64, k, name)?;
                    return Some((s, Some(0)));
                };
                if f.is_static {
                    return Some((self.static_slot(mem, k, name)?, Some(0)));
                }
                Some((
                    Slot {
                        addr: (base + f.offset as i64) as u64,
                        ty: f.ty,
                        ctx: at.ctx,
                        direct: false,
                    },
                    holder,
                ))
            }
            Step::Index(key) => {
                if let Some(e) = self.ext().filter(|e| e.owns(at.ty)) {
                    return Some((e.index(self, mem, at, key)?, Some(0)));
                }
                let held = self.held_at(mem, at);
                if let Held::Struct(k) = held {
                    let (ty, size, len) = self.fixed_buffer(mem, k)?;
                    let i = parse_index(key).filter(|&i| i < len)?;
                    let s = Slot {
                        addr: at.addr + i * size,
                        ty,
                        ctx: at.ctx,
                        direct: false,
                    };
                    return Some((s, None));
                }
                if held != Held::Object {
                    return None;
                }
                let (obj, k) = self.object_in(mem, at)?;
                let (ns, name) = self.class_name_at(mem, k)?;
                let generic = ns == "System.Collections.Generic";
                if generic && name == "Dictionary`2" {
                    let d = self.dict(mem, obj).ok()?;
                    let i = d.find_key(mem, key)?;
                    return Some((
                        Slot {
                            addr: d.value_at(i),
                            ty: d.value_ty,
                            ctx: at.ctx,
                            direct: false,
                        },
                        Some(d.array),
                    ));
                }
                let i = parse_index(key)?;
                if generic && name == "List`1" {
                    let items = self.field_of(mem, k, "_items")?;
                    let size = self.field_of(mem, k, "_size")?;
                    let n = read(mem, obj + size.offset as u64, 4).map(|b| u32_at(&b, 0))?;
                    if i >= n as u64 {
                        return None;
                    }
                    let arr = read_u64(mem, obj + items.offset as u64).filter(|&a| a != 0)?;
                    return Some((self.element(mem, arr, i, at.ctx)?, Some(arr)));
                }
                if name.ends_with("[]") {
                    return Some((self.element(mem, obj, i, at.ctx)?, Some(obj)));
                }
                None
            }
        }
    }

    /// An object's size in bytes: an array's header and elements, or the class's instance
    /// size.
    pub fn object_size(&self, mem: &dyn Memory, obj: u64) -> Option<u64> {
        let k = read_u64(mem, obj)?;
        let (_, name) = self.class_name_at(mem, k)?;
        if name.ends_with("[]") {
            let size = read(mem, k + self.layout.element_size, 4).map(|b| u32_at(&b, 0) as u64)?;
            return Some(ARRAY_DATA + read_u64(mem, obj + ARRAY_LEN)? * size);
        }
        read(mem, k + self.layout.instance_size, 4).map(|b| u32_at(&b, 0) as u64)
    }

    /// A `List<T>`: its items array, element count and the offsets of `_size` and
    /// `_version` in the list object.
    pub fn list_parts(&self, mem: &dyn Memory, obj: u64) -> Option<ListParts> {
        let k = read_u64(mem, obj)?;
        let (ns, name) = self.class_name_at(mem, k)?;
        if ns != "System.Collections.Generic" || name != "List`1" {
            return None;
        }
        let items = self.field_of(mem, k, "_items")?.offset as u64;
        let size = self.field_of(mem, k, "_size")?.offset as u64;
        let version = self.field_of(mem, k, "_version").map(|f| f.offset as u64);
        let array = read_u64(mem, obj + items).filter(|&a| a != 0)?;
        let ak = read_u64(mem, array)?;
        let element = read(mem, ak + self.layout.element_size, 4).map(|b| u32_at(&b, 0) as u64)?;
        Some(ListParts {
            data: array + ARRAY_DATA,
            count: read(mem, obj + size, 4).map(|b| u32_at(&b, 0) as u64)?,
            capacity: read_u64(mem, array + ARRAY_LEN)?,
            element,
            count_at: obj + size,
            version_at: version.map(|v| obj + v),
        })
    }

    /// Follows a path with a static or object root (no assets); `class` finds a class's
    /// table index by name.
    pub fn walk(
        &self,
        mem: &dyn Memory,
        path: &NamePath,
        class: impl Fn(&str) -> Option<usize>,
    ) -> Option<Slot> {
        self.walk_with(mem, path, class, &|_| None)
    }

    /// Follows a path; `asset` gives the slot holding an asset's object (`@name`), from
    /// the game's asset engine.
    pub fn walk_with(
        &self,
        mem: &dyn Memory,
        path: &NamePath,
        class: impl Fn(&str) -> Option<usize>,
        asset: &dyn Fn(&str) -> Option<Slot>,
    ) -> Option<Slot> {
        let mut at = match &path.root {
            Root::Static { class: c, field } => {
                let k = self.class_ptr(mem, class(c)?)?;
                self.static_slot(mem, k, field)?
            }
            Root::Object(obj) => self.object_slot(mem, *obj)?,
            Root::Asset(key) => asset(key)?,
            Root::Var(_) => return None,
        };
        for s in &path.steps {
            at = self.step(mem, at, s)?;
        }
        Some(at)
    }
}

pub fn parse_index(s: &str) -> Option<u64> {
    let s = s.trim();
    match s.strip_prefix("0x") {
        Some(h) => u64::from_str_radix(h, 16).ok(),
        None => s.parse().ok(),
    }
}
