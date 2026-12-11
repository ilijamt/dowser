//! Named locations: from a static field to a value by field names,
//! indexes and dictionary keys, read through the runtime's classes on every resolve.

use super::{
    ARRAY_DATA, ARRAY_LEN, ClassName, Il2cpp, MemExt, OBJECT_HEADER, et, read_ptr, u32_at, u64_at,
};
use crate::location::{NamePath, Root, Step};
use crate::memory::Memory;

/// A boxed value type's header, counted in its field offsets.
const BOXED_HEADER: i64 = OBJECT_HEADER as i64;
/// Parents followed when looking a field up.
const MAX_DEPTH: usize = 16;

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

/// More element bytes than a list worth editing by hand holds.
const MAX_LIST_BYTES: u64 = 1 << 24;

impl ListParts {
    pub fn at(&self, i: u64) -> u64 {
        self.data + i * self.element
    }

    /// The elements' bytes; None when unreadable or implausibly many.
    pub fn items(&self, mem: &dyn Memory) -> Option<Vec<u8>> {
        let n = self
            .count
            .checked_mul(self.element)
            .filter(|&n| n <= MAX_LIST_BYTES)?;
        mem.bytes(self.at(0), n as usize)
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
        if kind != et::PTR {
            return None;
        }
        let (kind, def) = self.type_kind(mem, data)?;
        matches!(kind, et::VALUETYPE | et::CLASS)
            .then(|| self.def_index(def))
            .flatten()
            .and_then(|i| self.class_ptr(mem, i))
    }

    /// A struct's size in memory: its instance size less the boxed header.
    pub fn value_size(&self, mem: &dyn Memory, k: u64) -> Option<u64> {
        self.info(mem, k)?
            .instance_size
            .checked_sub(BOXED_HEADER as u64)
    }

    /// How many bytes a slot of type `ty` takes, when known.
    pub fn type_size(&self, mem: &dyn Memory, ty: u64) -> Option<u64> {
        let (kind, data) = self.type_kind(mem, ty)?;
        Some(match kind {
            et::BOOLEAN | et::I1 | et::U1 => 1,
            et::CHAR | et::I2 | et::U2 => 2,
            et::I4 | et::U4 | et::R4 => 4,
            et::I8 | et::U8 | et::R8 | et::PTR | et::I | et::U => 8,
            et::VALUETYPE => {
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
        let c = self.info(mem, k)?;
        let name = &c.name.name;
        if !(name.starts_with('<') && name.ends_with(">e__FixedBuffer")) {
            return None;
        }
        let f = self
            .field_of(mem, k, "FixedElementField")
            .filter(|f| !f.is_static)?;
        let size = self.type_size(mem, f.ty).filter(|&s| s > 0)?;
        Some((f.ty, size, self.value_size(mem, k)? / size))
    }

    /// A class's own methods: name, parameter count and the `Il2CppType` it returns; None
    /// until IL2CPP sets up its `methods` (the metadata has no `Il2CppType`s).
    pub fn method_types(&self, mem: &dyn Memory, k: u64) -> Option<Vec<(String, u8, u64)>> {
        let b = mem.bytes(k, self.layout.class_len)?;
        Some(
            self.method_infos(mem, k, &b)?
                .into_iter()
                .map(|m| (m.name, m.argc, m.returns))
                .collect(),
        )
    }

    /// A generic instance type (`FixedArray<int>`): its generic class's name and the type
    /// arguments.
    pub fn generic_args(&self, mem: &dyn Memory, ty: u64) -> Option<(ClassName, Vec<u64>)> {
        let (kind, data) = self.type_kind(mem, ty)?;
        if kind != et::GENERICINST {
            return None;
        }
        let g = mem.bytes(data, 16)?;
        let (_, def) = self.type_kind(mem, u64_at(&g, 0))?;
        let name = self.name(mem, self.def_index(def)?)?;
        let inst = mem.bytes(u64_at(&g, 8), 16)?;
        let argv = u64_at(&inst, 8);
        let args = (0..(u32_at(&inst, 0) as u64).min(8))
            .map(|j| read_ptr(mem, argv + 8 * j))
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
            .then(|| read_ptr(mem, self.table + 8 * index as u64))
            .flatten()
            .filter(|&k| k != 0)
    }

    /// A class's parent class.
    pub fn parent_of(&self, mem: &dyn Memory, k: u64) -> Option<u64> {
        read_ptr(mem, k + self.layout.parent).filter(|&p| p != 0)
    }

    /// A class's name and namespace.
    pub fn class_name_at(&self, mem: &dyn Memory, k: u64) -> Option<(String, String)> {
        if let Some(c) = self.info(mem, k) {
            return Some((c.name.namespace.clone(), c.name.name.clone()));
        }
        let b = mem.bytes(k, self.layout.this as usize + 8)?;
        Some((
            self.cstr(mem, u64_at(&b, self.layout.namespace)),
            self.cstr(mem, u64_at(&b, self.layout.name)),
        ))
    }

    /// The name of the class at `k`, when `k` is a class at all.
    pub fn class_name(&self, mem: &dyn Memory, k: u64) -> Option<ClassName> {
        Some(self.info(mem, k)?.name.clone())
    }

    /// `Namespace.Name` of the class at `k`, when `k` is a class at all.
    pub fn class_full_name(&self, mem: &dyn Memory, k: u64) -> Option<String> {
        Some(self.info(mem, k)?.name.full())
    }

    /// Field `name` of class `k` or one of its parents; `Name` also matches the
    /// compiler's `<Name>k__BackingField`. Kept by class and name, misses too, once every
    /// class on the way is set up.
    pub fn field_of(&self, mem: &dyn Memory, k: u64, name: &str) -> Option<FieldRef> {
        let key = (k, name.to_string());
        if let Some(f) = self.cache.fields.lock().unwrap().get(&key) {
            return *f;
        }
        let backing = format!("<{name}>k__BackingField");
        let mut found = None;
        let mut kept = true;
        let mut c = k;
        for _ in 0..MAX_DEPTH {
            if c == 0 {
                break;
            }
            let Some(info) = self.info(mem, c) else {
                kept = false;
                break;
            };
            kept &= self.cache.classes.lock().unwrap().contains_key(&c);
            if let Some(f) = info
                .fields
                .iter()
                .find(|f| f.name == name || f.name == backing)
            {
                found = (!f.literal).then_some(FieldRef {
                    offset: f.offset,
                    ty: f.ty,
                    is_static: f.is_static,
                    class: c,
                });
                break;
            }
            c = info.parent;
        }
        if kept {
            self.cache.fields.lock().unwrap().insert(key, found);
        }
        found
    }

    /// What a slot of type `ty` holds.
    pub fn held(&self, mem: &dyn Memory, ty: u64) -> Held {
        let Some((kind, data)) = self.type_kind(mem, ty) else {
            return Held::Value;
        };
        use et::*;
        match kind {
            STRING | CLASS | ARRAY | OBJECT | SZARRAY => Held::Object,
            GENERICINST => {
                let def = read_ptr(mem, data).unwrap_or(0);
                match self.type_kind(mem, def).map(|t| t.0) {
                    Some(CLASS) => Held::Object,
                    _ => Held::Value,
                }
            }
            VALUETYPE => match self.def_index(data).and_then(|i| self.class_ptr(mem, i)) {
                // An enum has no fields to follow.
                Some(k) if !self.is_enum(mem, k) => Held::Struct(k),
                _ => Held::Value,
            },
            _ => Held::Value,
        }
    }

    fn is_enum(&self, mem: &dyn Memory, k: u64) -> bool {
        self.info(mem, k)
            .and_then(|c| self.info(mem, c.parent))
            .is_some_and(|p| p.name.namespace == "System" && p.name.name == "Enum")
    }

    /// The object a slot points at, and its class.
    pub fn object(&self, mem: &dyn Memory, slot: u64) -> Option<(u64, u64)> {
        let obj = read_ptr(mem, slot).filter(|&p| p != 0)?;
        let k = read_ptr(mem, obj).filter(|&k| self.is_class(mem, k))?;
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
            read_ptr(mem, at.addr)
        }
    }

    /// The object a slot holds: None for a value, a struct or null.
    pub fn held_object(&self, mem: &dyn Memory, at: Slot) -> Option<u64> {
        (self.held_at(mem, at) == Held::Object)
            .then(|| self.target(mem, at))
            .flatten()
            .filter(|&o| o != 0)
    }

    /// The object a reference slot leads to, and its class.
    pub fn object_in(&self, mem: &dyn Memory, at: Slot) -> Option<(u64, u64)> {
        if !at.direct {
            return self.object(mem, at.addr);
        }
        let k = read_ptr(mem, at.addr).filter(|&k| self.is_class(mem, k))?;
        Some((at.addr, k))
    }

    /// A path's start at the object `obj` (`@0x...`), when its header names a class.
    pub fn object_slot(&self, mem: &dyn Memory, obj: u64) -> Option<Slot> {
        let k = read_ptr(mem, obj).filter(|&k| obj != 0 && self.is_class(mem, k))?;
        Some(Slot {
            addr: obj,
            ty: self.class_type(k),
            ctx: 0,
            direct: true,
        })
    }

    /// Element `i` of the array object `arr`.
    fn element(&self, mem: &dyn Memory, arr: u64, i: u64, ctx: u64) -> Option<Slot> {
        let (ek, size) = self.info(mem, read_ptr(mem, arr)?)?.element;
        let len = read_ptr(mem, arr + ARRAY_LEN)?;
        if ek == 0 {
            return None;
        }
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
        let statics = read_ptr(mem, f.class + self.layout.static_fields).filter(|&s| s != 0)?;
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

    /// One step from `at`, and where the new slot lies relative to objects.
    pub fn step_in(&self, mem: &dyn Memory, at: Slot, step: &Step) -> Option<(Slot, Holder)> {
        match step {
            Step::Field(name) => {
                let (base, k, holder) = match self.held_at(mem, at) {
                    Held::Object => {
                        let (obj, k) = self.object_in(mem, at)?;
                        (obj as i64, k, Holder::Object(obj))
                    }
                    Held::Struct(k) => (at.addr as i64 - BOXED_HEADER, k, Holder::Same),
                    Held::Value => return None,
                };
                let Some(f) = self.field_of(mem, k, name) else {
                    let s = self.ext()?.field(self, mem, at.ctx, base as u64, k, name)?;
                    let h = match holder {
                        Holder::Object(obj) => Holder::Member(obj),
                        _ => Holder::Outside,
                    };
                    return Some((s, h));
                };
                if f.is_static {
                    return Some((self.static_slot(mem, k, name)?, Holder::Outside));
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
                    return Some((e.index(self, mem, at, key)?, Holder::Outside));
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
                    return Some((s, Holder::Same));
                }
                if held != Held::Object {
                    return None;
                }
                let (obj, k) = self.object_in(mem, at)?;
                let c = self.info(mem, k)?;
                if c.is_generic("Dictionary`2") {
                    let d = self.dict(mem, obj).ok()?;
                    let i = d.find_key(mem, key)?;
                    return Some((
                        Slot {
                            addr: d.value_at(i),
                            ty: d.value_ty,
                            ctx: at.ctx,
                            direct: false,
                        },
                        Holder::Object(d.st.array),
                    ));
                }
                let i = parse_index(key)?;
                if c.is_generic("List`1") {
                    let items = self.field_of(mem, k, "_items")?;
                    let size = self.field_of(mem, k, "_size")?;
                    let n = mem.u32_at(obj + size.offset as u64)?;
                    if i >= n as u64 {
                        return None;
                    }
                    let arr = read_ptr(mem, obj + items.offset as u64).filter(|&a| a != 0)?;
                    return Some((self.element(mem, arr, i, at.ctx)?, Holder::Object(arr)));
                }
                if c.is_array() {
                    return Some((self.element(mem, obj, i, at.ctx)?, Holder::Object(obj)));
                }
                None
            }
        }
    }

    /// An object's size in bytes: an array's header and elements, or the class's instance
    /// size.
    pub fn object_size(&self, mem: &dyn Memory, obj: u64) -> Option<u64> {
        let c = self.info(mem, read_ptr(mem, obj)?)?;
        if c.is_array() {
            return Some(ARRAY_DATA + read_ptr(mem, obj + ARRAY_LEN)? * c.element.1);
        }
        Some(c.instance_size)
    }

    /// A `List<T>`: its items array, element count and the offsets of `_size` and
    /// `_version` in the list object.
    pub fn list_parts(&self, mem: &dyn Memory, obj: u64) -> Option<ListParts> {
        let k = read_ptr(mem, obj)?;
        if !self.info(mem, k)?.is_generic("List`1") {
            return None;
        }
        let items = self.field_of(mem, k, "_items")?.offset as u64;
        let size = self.field_of(mem, k, "_size")?.offset as u64;
        let version = self.field_of(mem, k, "_version").map(|f| f.offset as u64);
        let array = read_ptr(mem, obj + items).filter(|&a| a != 0)?;
        let element = self.info(mem, read_ptr(mem, array)?)?.element.1;
        Some(ListParts {
            data: array + ARRAY_DATA,
            count: mem.u32_at(obj + size).map(u64::from)?,
            capacity: read_ptr(mem, array + ARRAY_LEN)?,
            element,
            count_at: obj + size,
            version_at: version.map(|v| obj + v),
        })
        .filter(|p| p.count <= p.capacity)
    }

    /// Follows a path (its variable already joined in) from its root, which `roots`
    /// names: the one walker of named paths, for locations and the browser alike.
    pub fn resolve_path(
        &self,
        mem: &dyn Memory,
        path: &NamePath,
        roots: &dyn Roots,
    ) -> Result<Walk, WalkError> {
        let root = |m: String| WalkError::Root(m);
        let mut at = match &path.root {
            Root::Static { class, field } => {
                let i = roots.class_index(class).map_err(root)?;
                let k = self.class_ptr(mem, i).ok_or_else(|| {
                    WalkError::NotLoaded(format!(
                        "{class} is not loaded yet: the game has not used it"
                    ))
                })?;
                self.static_slot(mem, k, field).ok_or_else(|| {
                    root(format!(
                        "{class} has no static field {field} with storage yet"
                    ))
                })?
            }
            Root::Object(obj) => self
                .object_slot(mem, *obj)
                .ok_or_else(|| root(format!("no object at 0x{obj:x}")))?,
            Root::Asset(key) => roots.asset(key).map_err(root)?,
            Root::Var(_) => return Err(root("the path has no start".into())),
        };
        let mut holder = None;
        let mut member = None;
        for (i, s) in path.steps.iter().enumerate() {
            let (next, h) = self.step_in(mem, at, s).ok_or(WalkError::Step(i))?;
            match h {
                Holder::Same => {}
                Holder::Object(o) => holder = Some(o),
                Holder::Outside => holder = None,
                Holder::Member(o) => {
                    holder = None;
                    member = Some((o, i));
                }
            }
            at = next;
        }
        Ok(Walk {
            slot: at,
            holder,
            member,
        })
    }

    /// Follows a path with a static or object root (no assets); `class` finds a class's
    /// table index by name.
    #[cfg(test)]
    pub fn walk(
        &self,
        mem: &dyn Memory,
        path: &NamePath,
        class: impl Fn(&str) -> Option<usize>,
    ) -> Option<Slot> {
        self.walk_with(mem, path, class, &|_| None)
    }

    /// `walk`, with `asset` giving the slot holding an asset's object (`@name`).
    #[cfg(test)]
    pub fn walk_with(
        &self,
        mem: &dyn Memory,
        path: &NamePath,
        class: impl Fn(&str) -> Option<usize>,
        asset: &dyn Fn(&str) -> Option<Slot>,
    ) -> Option<Slot> {
        struct Fns<'a, C>(C, &'a dyn Fn(&str) -> Option<Slot>);
        impl<C: Fn(&str) -> Option<usize>> Roots for Fns<'_, C> {
            fn class_index(&self, name: &str) -> Result<usize, String> {
                (self.0)(name).ok_or_else(|| format!("no class {name:?}"))
            }
            fn asset(&self, key: &str) -> Result<Slot, String> {
                (self.1)(key).ok_or_else(|| format!("no asset {key}"))
            }
        }
        self.resolve_path(mem, path, &Fns(class, asset))
            .ok()
            .map(|w| w.slot)
    }
}

/// Where a step leaves a path relative to the objects it went through, for copies: an
/// edit there is copied to the same place in the copies of the object holding it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Holder {
    /// In the same object as before (a struct field, a fixed buffer's element).
    Same,
    /// In this object (its field, this array's element).
    Object(u64),
    /// In no object: static storage, an engine's own storage.
    Outside,
    /// In an engine member taken on this object (a Quantum frame's components), which
    /// lies outside it.
    Member(u64),
}

/// What a path's roots are: classes by name, and assets by id or name.
pub trait Roots {
    /// A class's table index, by `Namespace.Name` or a bare name only one class has; why
    /// not otherwise.
    fn class_index(&self, name: &str) -> Result<usize, String>;
    /// The slot holding asset `key`'s object (`@key`).
    fn asset(&self, key: &str) -> Result<Slot, String>;
}

/// Where a path led.
#[derive(Clone, Copy, Debug)]
pub struct Walk {
    pub slot: Slot,
    /// The object the slot lies in; None in static storage or an engine's own.
    pub holder: Option<u64>,
    /// The last engine member on the way: the object it was taken on and its step's
    /// index. Copies are then that member in every object of the same class.
    pub member: Option<(u64, usize)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WalkError {
    /// The root does not resolve, and why.
    Root(String),
    /// The root's class is not set up yet (the game has not used it): try again later.
    NotLoaded(String),
    /// Step `n` (from 0) leads nowhere: null, missing or past the end.
    Step(usize),
}

pub fn parse_index(s: &str) -> Option<u64> {
    let s = s.trim();
    match s.strip_prefix("0x") {
        Some(h) => u64::from_str_radix(h, 16).ok(),
        None => s.parse().ok(),
    }
}
