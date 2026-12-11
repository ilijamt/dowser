//! Photon Quantum's collections in components: a `FixedArray<T>`
//! property over a fixed buffer, and `QListPtr<T>`, `QDictionaryPtr<K, V>` and
//! `QHashSetPtr<T>` properties over a `Ptr`, an offset into the frame's heap. Found by
//! the component's getters (`get_weapons`), whose return types name the element types;
//! layouts by field name.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use super::components::Components;
use crate::il2cpp::{
    Elements, Held, Il2cpp, ListParts, MemExt, Member, OBJECT_HEADER, Slot, parse_index, read_ptr,
};
use crate::memory::Memory;

/// A collection slot's `ty`: this tag and an index into `Collections::kinds`. Not a
/// canonical address, so it never names a real `Il2CppType`.
const TAG: u64 = 0x8000_0001_0000_0000;
const INDEX_MASK: u64 = 0xffff_ffff;
/// More would not be a collection.
const MAX_LEN: u64 = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// Inline: `len` elements of `size` bytes.
    Fixed {
        elem: u64,
        size: u64,
        len: u64,
    },
    List {
        elem: u64,
    },
    Dict {
        key: u64,
        value: u64,
    },
    Set {
        elem: u64,
    },
}

/// A collection property of a class.
#[derive(Clone, Debug)]
struct Prop {
    name: String,
    /// The getter's return type, as the browser names it.
    ty: String,
    /// Its backing field's offset (counting the boxed header, like any field).
    field: i32,
    kind: Kind,
}

/// Where things sit, in bytes from the start of each struct in memory.
#[derive(Clone, Copy, Debug)]
struct Layout {
    /// `FrameBase._heap` (in the object), `Heap._memory`, `Ptr.Offset`.
    heap: u64,
    memory: u64,
    offset: u64,
    /// `QListInternal`: `_count`, `_items` (a `QBuffer`).
    list_count: u64,
    list_items: u64,
    /// `QBuffer`: `Length`, `Stride`, `Ptr`.
    buf_len: u64,
    buf_stride: u64,
    buf_ptr: u64,
    /// Dictionaries and sets, when the game has their classes.
    hash: Option<Hash>,
}

#[derive(Clone, Copy, Debug)]
struct Hash {
    /// `QDictionaryInternal`: `_valueOffset` (in an entry), `_collection`.
    dict_value: u64,
    dict_coll: u64,
    /// `QHashCollection`: `UsedCount`, `FreeCount`, `KeyOffset`, `Entries` (a `QBuffer`).
    used: u64,
    free: u64,
    key: u64,
    entries: u64,
    /// An entry's `State`, and its value while the entry is in use.
    state: u64,
    in_use: i64,
}

#[derive(Debug, Default)]
pub struct Collections {
    kinds: Mutex<Vec<Kind>>,
    props: Mutex<HashMap<u64, Arc<Vec<Prop>>>>,
    layout: Mutex<Option<Layout>>,
}

fn len_at(mem: &dyn Memory, at: u64) -> Option<u64> {
    u64::try_from(mem.i32_at(at)?)
        .ok()
        .filter(|&n| n <= MAX_LEN)
}

/// How a key is written in a path: its parts (enum names), or as one number (an
/// `AssetRef`'s id).
fn key_text(il: &Il2cpp, mem: &dyn Memory, ty: u64, b: &[u8]) -> String {
    let shape = il.shape(mem, ty, b.len());
    if !shape.parts.is_empty() {
        return shape.text(b);
    }
    let mut w = [0u8; 8];
    let n = b.len().min(8);
    w[..n].copy_from_slice(&b[..n]);
    i64::from_le_bytes(w).to_string()
}

/// A typed key in the form `key_text` gives, so the two compare.
fn typed_key(il: &Il2cpp, mem: &dyn Memory, ty: u64, size: usize, key: &str) -> Option<String> {
    let shape = il.shape(mem, ty, size);
    let b = if shape.parts.is_empty() {
        let key = key.trim();
        let v = key
            .parse::<i64>()
            .ok()
            .or_else(|| parse_index(key).map(|u| u as i64))?;
        let mut b = v.to_le_bytes().to_vec();
        b.resize(size, 0);
        b
    } else {
        let mut parts: Vec<String> = key.split(',').map(|p| p.trim().to_string()).collect();
        if parts.len() > shape.parts.len() {
            return None;
        }
        parts.resize(shape.parts.len(), "0".into());
        shape.encode(&parts).ok()?
    };
    Some(key_text(il, mem, ty, &b))
}

impl Collections {
    fn tag(&self, kind: Kind) -> u64 {
        let mut ks = self.kinds.lock().unwrap();
        let i = ks.iter().position(|k| *k == kind).unwrap_or_else(|| {
            ks.push(kind);
            ks.len() - 1
        });
        TAG | i as u64
    }

    fn kind(&self, ty: u64) -> Option<Kind> {
        if !self.owns(ty) {
            return None;
        }
        let ks = self.kinds.lock().unwrap();
        ks.get((ty & INDEX_MASK) as usize).copied()
    }

    pub fn owns(&self, ty: u64) -> bool {
        ty & !INDEX_MASK == TAG
    }
}

impl Components {
    /// Class `k`'s collection properties, read once per class once IL2CPP has set up its
    /// methods (none before, and not kept).
    fn props(&self, il: &Il2cpp, mem: &dyn Memory, k: u64) -> Arc<Vec<Prop>> {
        if let Some(p) = self.coll.props.lock().unwrap().get(&k) {
            return p.clone();
        }
        let Some(methods) = il.method_types(mem, k) else {
            return Arc::default();
        };
        let mut out = Vec::new();
        for (name, argc, ret) in methods {
            let Some(name) = name.strip_prefix("get_").filter(|_| argc == 0) else {
                continue;
            };
            let Some((g, args)) = il.generic_args(mem, ret) else {
                continue;
            };
            if !g.namespace.starts_with("Quantum") {
                continue;
            }
            // Quantum's generated code names the backing fields after the property.
            let (field, kind) = match (g.name.as_str(), &args[..]) {
                ("FixedArray`1", &[elem]) => (
                    format!("_{name}_"),
                    Kind::Fixed {
                        elem,
                        size: 0,
                        len: 0,
                    },
                ),
                ("QListPtr`1", &[elem]) => (format!("{name}Ptr"), Kind::List { elem }),
                ("QHashSetPtr`1", &[elem]) => (format!("{name}Ptr"), Kind::Set { elem }),
                ("QDictionaryPtr`2", &[key, value]) => {
                    (format!("{name}Ptr"), Kind::Dict { key, value })
                }
                _ => continue,
            };
            let Some(f) = il.field_of(mem, k, &field).filter(|f| !f.is_static) else {
                continue;
            };
            let kind = match kind {
                // The buffer is declared as bytes or another primitive; its size counts.
                Kind::Fixed { elem, .. } => {
                    let Held::Struct(fb) = il.held(mem, f.ty) else {
                        continue;
                    };
                    let size = il.type_size(mem, elem).filter(|&s| s > 0);
                    let (Some(size), Some(total)) = (size, il.value_size(mem, fb)) else {
                        continue;
                    };
                    Kind::Fixed {
                        elem,
                        size,
                        len: total / size,
                    }
                }
                k => k,
            };
            out.push(Prop {
                name: name.to_string(),
                ty: il.type_of(mem, ret).0,
                field: f.offset,
                kind,
            });
        }
        let out = Arc::new(out);
        self.coll.props.lock().unwrap().insert(k, out.clone());
        out
    }

    fn coll_layout(&self, il: &Il2cpp, mem: &dyn Memory) -> Option<Layout> {
        let mut cell = self.coll.layout.lock().unwrap();
        if let Some(l) = *cell {
            return Some(l);
        }
        let class = |n: &str| self.class(il, mem, n);
        let off = |k: u64, n: &str| {
            il.field_of(mem, k, n)
                .and_then(|f| (f.offset as u64).checked_sub(OBJECT_HEADER))
        };
        let heap = il.field_of(mem, class("Quantum.Core.FrameBase")?, "_heap")?;
        let heap_k = il.pointee_class(mem, heap.ty)?;
        let ptr = class("Quantum.Ptr")?;
        let list = class("Quantum.Collections.QListInternal")?;
        let buf = class("Quantum.Collections.QBuffer")?;
        let hash = || {
            let dict = class("Quantum.Collections.QDictionaryInternal")?;
            let hc = class("Quantum.Collections.QHashCollection")?;
            // The entry struct is nested, so found through a method that returns it.
            let entry = il
                .method_types(mem, hc)?
                .into_iter()
                .find(|m| m.0 == "GetEntry")
                .and_then(|m| il.pointee_class(mem, m.2))?;
            let state = il.field_of(mem, entry, "State")?;
            let in_use = il
                .shape(mem, state.ty, 4)
                .parts
                .first()?
                .choices
                .iter()
                .find(|c| c.0 == "Used")?
                .1;
            Some(Hash {
                dict_value: off(dict, "_valueOffset")?,
                dict_coll: off(dict, "_collection")?,
                used: off(hc, "UsedCount")?,
                free: off(hc, "FreeCount")?,
                key: off(hc, "KeyOffset")?,
                entries: off(hc, "Entries")?,
                state: (state.offset as u64).checked_sub(OBJECT_HEADER)?,
                in_use,
            })
        };
        let l = Layout {
            heap: heap.offset as u64,
            memory: off(heap_k, "_memory")?,
            offset: off(ptr, "Offset")?,
            list_count: off(list, "_count")?,
            list_items: off(list, "_items")?,
            buf_len: off(buf, "Length")?,
            buf_stride: off(buf, "Stride")?,
            buf_ptr: off(buf, "Ptr")?,
            hash: hash(),
        };
        *cell = Some(l);
        Some(l)
    }

    /// Where the `Ptr` at `at` leads in frame `frame`'s heap: the heap's memory plus its
    /// offset; None for a null `Ptr`.
    fn deref(&self, mem: &dyn Memory, l: &Layout, frame: u64, at: u64) -> Option<(u64, u64)> {
        let off = mem.i32_at(at + l.offset).filter(|&o| o > 0)?;
        let heap = read_ptr(mem, frame + l.heap).filter(|&p| p != 0)?;
        let memory = read_ptr(mem, heap + l.memory).filter(|&p| p != 0)?;
        Some((memory, memory + off as u64))
    }

    /// A `QBuffer`: its length, stride and data.
    fn qbuffer(
        &self,
        mem: &dyn Memory,
        l: &Layout,
        memory: u64,
        at: u64,
    ) -> Option<(u64, u64, u64)> {
        let off = mem.i32_at(at + l.buf_ptr + l.offset).filter(|&o| o > 0)?;
        Some((
            len_at(mem, at + l.buf_len)?,
            len_at(mem, at + l.buf_stride)?,
            memory + off as u64,
        ))
    }

    /// A collection's size and its first `max` elements: the index step that reaches each
    /// one and its slot.
    fn contents(
        &self,
        il: &Il2cpp,
        mem: &dyn Memory,
        at: Slot,
        kind: Kind,
        max: u64,
    ) -> Option<(u64, Vec<(String, Slot)>)> {
        let slot = |addr, ty| Slot {
            addr,
            ty,
            ctx: at.ctx,
            direct: false,
        };
        if let Kind::Fixed { elem, size, len } = kind {
            let items = (0..len.min(max))
                .map(|i| (i.to_string(), slot(at.addr + i * size, elem)))
                .collect();
            return Some((len, items));
        }
        let l = self.coll_layout(il, mem)?;
        let (memory, c) = self.deref(mem, &l, at.ctx, at.addr)?;
        match kind {
            Kind::List { elem } => {
                let n = len_at(mem, c + l.list_count)?;
                if n == 0 {
                    return Some((0, Vec::new()));
                }
                let (cap, stride, data) = self.qbuffer(mem, &l, memory, c + l.list_items)?;
                let items = (0..n.min(cap).min(max))
                    .map(|i| (i.to_string(), slot(data + i * stride, elem)))
                    .collect();
                Some((n, items))
            }
            Kind::Set { .. } | Kind::Dict { .. } => {
                let h = l.hash?;
                let hc = if matches!(kind, Kind::Dict { .. }) {
                    c + h.dict_coll
                } else {
                    c
                };
                let used = len_at(mem, hc + h.used)?;
                let n = used.saturating_sub(len_at(mem, hc + h.free)?);
                if n == 0 {
                    return Some((0, Vec::new()));
                }
                let key_off = len_at(mem, hc + h.key)?;
                let (cap, stride, data) = self.qbuffer(mem, &l, memory, hc + h.entries)?;
                let live = (0..used.min(cap))
                    .map(|i| data + i * stride)
                    .filter(|&e| mem.i32_at(e + h.state).map(i64::from) == Some(h.in_use));
                let items = match kind {
                    Kind::Dict { key, value } => {
                        let value_off = len_at(mem, c + h.dict_value)?;
                        let size = il.type_size(mem, key)? as usize;
                        live.take(max as usize)
                            .filter_map(|e| {
                                let mut b = vec![0u8; size];
                                (mem.read_at(e + key_off, &mut b) == size).then_some(())?;
                                Some((key_text(il, mem, key, &b), slot(e + value_off, value)))
                            })
                            .collect()
                    }
                    Kind::Set { elem } => live
                        .take(max as usize)
                        .enumerate()
                        .map(|(i, e)| (i.to_string(), slot(e + key_off, elem)))
                        .collect(),
                    _ => unreachable!(),
                };
                Some((n, items))
            }
            Kind::Fixed { .. } => unreachable!(),
        }
    }

    pub(super) fn coll_field(
        &self,
        il: &Il2cpp,
        mem: &dyn Memory,
        ctx: u64,
        obj: u64,
        k: u64,
        name: &str,
    ) -> Option<Slot> {
        let props = self.props(il, mem, k);
        let p = props.iter().find(|p| p.name == name)?;
        Some(Slot {
            addr: obj.wrapping_add(p.field as u64),
            ty: self.coll.tag(p.kind),
            ctx,
            direct: false,
        })
    }

    pub(super) fn coll_index(
        &self,
        il: &Il2cpp,
        mem: &dyn Memory,
        at: Slot,
        key: &str,
    ) -> Option<Slot> {
        let kind = self.coll.kind(at.ty)?;
        match kind {
            Kind::Fixed { elem, size, len } => {
                let i = parse_index(key).filter(|&i| i < len)?;
                Some(Slot {
                    addr: at.addr + i * size,
                    ty: elem,
                    ctx: at.ctx,
                    direct: false,
                })
            }
            Kind::Dict { key: kt, .. } => {
                let size = il.type_size(mem, kt)? as usize;
                let want = typed_key(il, mem, kt, size, key)?;
                let (_, items) = self.contents(il, mem, at, kind, MAX_LEN)?;
                items.into_iter().find(|(k, _)| *k == want).map(|(_, s)| s)
            }
            _ => {
                let i = parse_index(key)?;
                let (_, items) = self.contents(il, mem, at, kind, i + 1)?;
                items.into_iter().nth(i as usize).map(|(_, s)| s)
            }
        }
    }

    pub(super) fn coll_members(
        &self,
        il: &Il2cpp,
        mem: &dyn Memory,
        ctx: u64,
        obj: u64,
        k: u64,
    ) -> Vec<Member> {
        self.props(il, mem, k)
            .iter()
            .map(|p| {
                let slot = Slot {
                    addr: obj.wrapping_add(p.field as u64),
                    ty: self.coll.tag(p.kind),
                    ctx,
                    direct: false,
                };
                let n = self.contents(il, mem, slot, p.kind, 0).map(|c| c.0);
                let (one, many) = match p.kind {
                    Kind::Fixed { .. } => ("element", "elements"),
                    Kind::List { .. } => ("item", "items"),
                    _ => ("entry", "entries"),
                };
                Member {
                    name: p.name.clone(),
                    slot,
                    ty: p.ty.clone(),
                    text: n.map_or("null".into(), |n| {
                        format!("{n} {}", if n == 1 { one } else { many })
                    }),
                    open: n.is_some(),
                }
            })
            .collect()
    }

    /// A `QListPtr<T>`'s storage in the frame's heap, for the list editor; None for a null
    /// `Ptr` and for the other collections (read-only).
    pub(super) fn coll_list(&self, il: &Il2cpp, mem: &dyn Memory, at: Slot) -> Option<ListParts> {
        let Kind::List { .. } = self.coll.kind(at.ty)? else {
            return None;
        };
        let l = self.coll_layout(il, mem)?;
        let (memory, c) = self.deref(mem, &l, at.ctx, at.addr)?;
        let (capacity, element, data) = self.qbuffer(mem, &l, memory, c + l.list_items)?;
        let count = len_at(mem, c + l.list_count)?;
        (element > 0 && count <= capacity).then_some(ListParts {
            data,
            count,
            capacity,
            element,
            count_at: c + l.list_count,
            version_at: None,
        })
    }

    pub(super) fn coll_elements(
        &self,
        il: &Il2cpp,
        mem: &dyn Memory,
        at: Slot,
        max: u64,
    ) -> Option<Elements> {
        let kind = self.coll.kind(at.ty)?;
        // A null `Ptr`: nothing allocated yet, shown as empty.
        let (len, items) = self.contents(il, mem, at, kind, max).unwrap_or_default();
        let ty = match kind {
            Kind::Fixed { elem, len, .. } => format!("{}[{len}]", il.type_of(mem, elem).0),
            Kind::List { elem } => format!("QList<{}>", il.type_of(mem, elem).0),
            Kind::Set { elem } => format!("QHashSet<{}>", il.type_of(mem, elem).0),
            Kind::Dict { key, value } => format!(
                "QDictionary<{}, {}>",
                il.type_of(mem, key).0,
                il.type_of(mem, value).0
            ),
        };
        Some(Elements {
            ty,
            len,
            items,
            as_fields: true,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::components::detect;
    use crate::il2cpp::fake_quantum::{self, NAMES};
    use crate::il2cpp::{ClassName, Il2cpp, read_ptr};
    use crate::location::{Base, Location};
    use crate::memory::Memory;
    use std::sync::Arc;

    #[test]
    fn props_cached_before_methods_set_up() {
        let g = fake_quantum::game();
        let mem = &g.mem;
        let il = Il2cpp::detect(mem, &mem.regions().unwrap(), &g.ga).unwrap();
        let names: Vec<ClassName> = (0..NAMES.len()).map(|i| il.name(mem, i).unwrap()).collect();
        il.set_ext(Arc::new(detect(&names).unwrap()));
        let walk = |p: &str| {
            let Base::Named(p) = Location::parse(p, &[]).unwrap().base else {
                panic!()
            };
            il.walk(mem, &p, fake_quantum::class).map(|s| s.addr)
        };
        let k = il
            .class_ptr(mem, fake_quantum::class("Quantum.WeaponUser").unwrap())
            .unwrap();
        // IL2CPP sets up `methods` lazily: null at first.
        let at = k + 0x98;
        let saved = read_ptr(mem, at).unwrap();
        mem.write_at(at, &0u64.to_le_bytes()).unwrap();
        let w = "Runner::Frame.WeaponUser[PlayerInfo].items[0]";
        assert_eq!(walk(w), None);
        mem.write_at(at, &saved.to_le_bytes()).unwrap();
        assert!(walk(w).is_some(), "found once the game set its methods up");
    }

    #[test]
    fn fixed_arrays_and_heap_lists() {
        let g = fake_quantum::game();
        let mem = &g.mem;
        let il = Il2cpp::detect(mem, &mem.regions().unwrap(), &g.ga).unwrap();
        let names: Vec<ClassName> = (0..NAMES.len()).map(|i| il.name(mem, i).unwrap()).collect();
        il.set_ext(Arc::new(detect(&names).unwrap()));
        let walk = |p: &str| {
            let Base::Named(p) = Location::parse(p, &[]).unwrap().base else {
                panic!("{p} is not a named path")
            };
            il.walk(mem, &p, fake_quantum::class).map(|s| s.addr)
        };
        let [wu, _] = g.weapon_user;
        let [items, _] = g.items;
        let w = "Runner::Frame.WeaponUser[PlayerInfo]";
        // `FixedArray<int>` over the 16-byte buffer: 4 elements.
        assert_eq!(walk(&format!("{w}.weapons[0]")), Some(wu));
        assert_eq!(walk(&format!("{w}.weapons[3]")), Some(wu + 12));
        assert_eq!(walk(&format!("{w}.weapons[4]")), None, "past the end");
        // The fixed buffer itself, as the bytes it is declared as.
        assert_eq!(walk(&format!("{w}._weapons_[15]")), Some(wu + 15));
        assert_eq!(walk(&format!("{w}._weapons_[16]")), None);
        // `QListPtr<int>` into the frame's heap.
        assert_eq!(walk(&format!("{w}.items[0]")), Some(items));
        assert_eq!(walk(&format!("{w}.items[2]")), Some(items + 8));
        assert_eq!(walk(&format!("{w}.items[3]")), None, "past the count");
        assert_eq!(walk(&format!("{w}.empty[0]")), None, "a null Ptr");
        assert_eq!(walk(&format!("{w}.nope[0]")), None);
        assert_eq!(walk(&format!("{w}.items.x")), None);

        let ext = il.ext().unwrap();
        let frame = read_ptr(mem, walk("Runner::Frame").unwrap()).unwrap();
        let k = il
            .class_ptr(mem, fake_quantum::class("Quantum.WeaponUser").unwrap())
            .unwrap();
        let members: Vec<(String, String, String)> = ext
            .members(&il, mem, frame, wu - 0x10, k)
            .into_iter()
            .map(|m| (m.name, m.ty, m.text))
            .collect();
        assert_eq!(
            members,
            [
                (
                    "weapons".into(),
                    "FixedArray<int>".into(),
                    "4 elements".into()
                ),
                ("items".into(), "QListPtr<int>".into(), "3 items".into()),
                ("empty".into(), "QListPtr<int>".into(), "null".into()),
            ]
        );
        // Without the frame (its heap) a list leads nowhere.
        let list = ext.field(&il, mem, 0, wu - 0x10, k, "items").unwrap();
        assert!(ext.index(&il, mem, list, "0").is_none());
        let list = ext.field(&il, mem, frame, wu - 0x10, k, "items").unwrap();
        let els = ext.elements(&il, mem, list, 100).unwrap();
        assert_eq!(
            (els.ty.as_str(), els.len, els.as_fields),
            ("QList<int>", 3, true)
        );
        let addrs: Vec<u64> = els.items.iter().map(|(_, s)| s.addr).collect();
        assert_eq!(addrs, [items, items + 4, items + 8]);
    }
}
