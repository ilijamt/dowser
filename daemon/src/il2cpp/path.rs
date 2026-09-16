//! Named locations: from a static field to a value by field names,
//! indexes and dictionary keys, read through the runtime's classes on every resolve.

use super::{Il2cpp, read, read_u64, u16_at, u32_at, u64_at};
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
#[derive(Clone, Copy, Debug)]
pub struct Slot {
    pub addr: u64,
    pub ty: u64,
}

/// A `List<T>`'s storage.
#[derive(Clone, Copy, Debug)]
pub struct ListParts {
    pub array: u64,
    pub count: u64,
    pub capacity: u64,
    pub element: u64,
    pub size_at: u64,
    pub version_at: Option<u64>,
}

impl ListParts {
    pub fn at(&self, i: u64) -> u64 {
        self.array + ARRAY_DATA + i * self.element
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

impl Il2cpp {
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
    fn object(&self, mem: &dyn Memory, slot: u64) -> Option<(u64, u64)> {
        let obj = read_u64(mem, slot).filter(|&p| p != 0)?;
        let k = read_u64(mem, obj).filter(|&k| self.is_class(mem, k))?;
        Some((obj, k))
    }

    /// Element `i` of the array object `arr`.
    fn element(&self, mem: &dyn Memory, arr: u64, i: u64) -> Option<Slot> {
        let ak = read_u64(mem, arr)?;
        let ek = read_u64(mem, ak + self.layout.element_class).filter(|&k| k != 0)?;
        let size = read(mem, ak + self.layout.element_size, 4).map(|b| u32_at(&b, 0) as u64)?;
        let len = read_u64(mem, arr + ARRAY_LEN)?;
        (i < len && size > 0).then(|| Slot {
            addr: arr + ARRAY_DATA + i * size,
            ty: self.class_type(ek),
        })
    }

    /// The static field a path starts at.
    pub fn static_slot(&self, mem: &dyn Memory, k: u64, field: &str) -> Option<Slot> {
        let f = self.field_of(mem, k, field).filter(|f| f.is_static)?;
        let statics = read_u64(mem, f.class + self.layout.static_fields).filter(|&s| s != 0)?;
        (f.offset >= 0).then(|| Slot {
            addr: statics + f.offset as u64,
            ty: f.ty,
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
                let (base, k, holder) = match self.held(mem, at.ty) {
                    Held::Object => {
                        let (obj, k) = self.object(mem, at.addr)?;
                        (obj as i64, k, Some(obj))
                    }
                    Held::Struct(k) => (at.addr as i64 - BOXED_HEADER, k, None),
                    Held::Value => return None,
                };
                let f = self.field_of(mem, k, name)?;
                if f.is_static {
                    return Some((self.static_slot(mem, k, name)?, Some(0)));
                }
                Some((
                    Slot {
                        addr: (base + f.offset as i64) as u64,
                        ty: f.ty,
                    },
                    holder,
                ))
            }
            Step::Index(key) => {
                if self.held(mem, at.ty) != Held::Object {
                    return None;
                }
                let (obj, k) = self.object(mem, at.addr)?;
                let (ns, name) = self.class_name_at(mem, k)?;
                let generic = ns == "System.Collections.Generic";
                if generic && name == "Dictionary`2" {
                    let d = self.dict(mem, obj).ok()?;
                    let i = d.find_key(mem, key)?;
                    return Some((
                        Slot {
                            addr: d.value_at(i),
                            ty: d.value_ty,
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
                    return Some((self.element(mem, arr, i)?, Some(arr)));
                }
                if name.ends_with("[]") {
                    return Some((self.element(mem, obj, i)?, Some(obj)));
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
            array,
            count: read(mem, obj + size, 4).map(|b| u32_at(&b, 0) as u64)?,
            capacity: read_u64(mem, array + ARRAY_LEN)?,
            element,
            size_at: obj + size,
            version_at: version.map(|v| obj + v),
        })
    }

    /// Follows a path with a static root; `class` finds a class's table index by name.
    pub fn walk(
        &self,
        mem: &dyn Memory,
        path: &NamePath,
        class: impl Fn(&str) -> Option<usize>,
    ) -> Option<Slot> {
        let Root::Static { class: c, field } = &path.root else {
            return None;
        };
        let k = self.class_ptr(mem, class(c)?)?;
        let mut at = self.static_slot(mem, k, field)?;
        for s in &path.steps {
            at = self.step(mem, at, s)?;
        }
        Some(at)
    }
}

fn parse_index(s: &str) -> Option<u64> {
    let s = s.trim();
    match s.strip_prefix("0x") {
        Some(h) => u64::from_str_radix(h, 16).ok(),
        None => s.parse().ok(),
    }
}
