//! Photon Quantum's components: a frame keeps each component type's
//! storage in native memory no IL2CPP object points into, so named paths reach it through
//! `PathExt` steps: `Frame.Hittable[4]` (by entity index) and `Frame.Hittable[PlayerInfo]`
//! (the first entity that also has a `PlayerInfo`). Layouts come from IL2CPP by field name.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use super::collections::Collections;
use crate::engines::dotnet_string;
use crate::il2cpp::{
    ClassName, Elements, Il2cpp, ListParts, Member, PathExt, Slot, parse_index, read_ptr,
};
use crate::memory::Memory;

/// A storage slot's `ty`: this tag and the component type id. Not a canonical address, so
/// it never names a real `Il2CppType`.
const TAG: u64 = 0x8000_0000_0000_0000;
const ID_MASK: u64 = 0xffff_ffff;
/// A struct's fields count a boxed object's header in their offsets.
const HEADER: u64 = 0x10;
/// More would not be a component storage.
const MAX_COUNT: u64 = 1 << 20;
/// Parents followed to tell a frame.
const MAX_DEPTH: usize = 16;

/// Component type ids by name, from `ComponentTypeId::_reverseStringLookup`.
#[derive(Debug, Default)]
struct Ids {
    by_name: HashMap<String, u32>,
    by_id: HashMap<u32, String>,
}

/// Where things sit, in bytes from the start of each struct in memory.
#[derive(Debug, Clone, Copy)]
struct Layout {
    /// `ComponentDataBuffer`: its size, then its fields.
    size: u64,
    count: u64,
    stride: u64,
    blocks: u64,
    block_cap: u64,
    sparse: u64,
    sparse_cap: u64,
    /// A block: its size, and its pointers to the packed `EntityRef`s and the data.
    block_size: u64,
    handles: u64,
    data: u64,
    /// An `EntityRef`: its size and where its index sits.
    entity_size: u64,
    entity_index: u64,
}

/// One component type's storage, read.
struct Buffer {
    count: u64,
    stride: u64,
    blocks: u64,
    block_cap: u64,
    sparse: u64,
    sparse_cap: u64,
}

#[derive(Debug)]
pub struct Components {
    /// Table indexes of Quantum's classes by full name.
    classes: HashMap<String, usize>,
    ids: Mutex<Option<Arc<Ids>>>,
    layout: Mutex<Option<Layout>>,
    pub(super) coll: Collections,
}

/// The component steps, when the game has Quantum's frame and component type classes.
pub fn detect(names: &[ClassName]) -> Option<Components> {
    let mut classes = HashMap::new();
    for (i, n) in names.iter().enumerate() {
        if n.namespace == "Quantum" || n.namespace.starts_with("Quantum.") {
            classes.entry(n.full()).or_insert(i);
        }
    }
    (classes.contains_key("Quantum.Frame") && classes.contains_key("Quantum.ComponentTypeId")).then(
        || Components {
            classes,
            ids: Mutex::new(None),
            layout: Mutex::new(None),
            coll: Collections::default(),
        },
    )
}

fn i32_at(mem: &dyn Memory, at: u64) -> Option<i32> {
    let mut b = [0u8; 4];
    (mem.read_at(at, &mut b) == 4).then(|| i32::from_le_bytes(b))
}

fn u16_at(mem: &dyn Memory, at: u64) -> Option<u16> {
    let mut b = [0u8; 2];
    (mem.read_at(at, &mut b) == 2).then(|| u16::from_le_bytes(b))
}

impl Components {
    pub(super) fn class(&self, il: &Il2cpp, mem: &dyn Memory, full: &str) -> Option<u64> {
        il.class_ptr(mem, *self.classes.get(full)?)
    }

    /// Whether `k` is `Quantum.Frame` or derives from `Quantum.Core.FrameBase`.
    fn is_frame(&self, il: &Il2cpp, mem: &dyn Memory, k: u64) -> bool {
        let mut c = Some(k);
        for _ in 0..MAX_DEPTH {
            let Some(k) = c else { break };
            if il.class_name_at(mem, k).is_some_and(|(ns, n)| {
                (ns == "Quantum" && n == "Frame") || (ns == "Quantum.Core" && n == "FrameBase")
            }) {
                return true;
            }
            c = il.parent_of(mem, k);
        }
        false
    }

    /// The type ids, read once the game has filled them.
    fn ids(&self, il: &Il2cpp, mem: &dyn Memory) -> Option<Arc<Ids>> {
        let mut cell = self.ids.lock().unwrap();
        if let Some(i) = &*cell {
            return Some(i.clone());
        }
        let k = self.class(il, mem, "Quantum.ComponentTypeId")?;
        let slot = il.static_slot(mem, k, "_reverseStringLookup")?;
        let d = read_ptr(mem, slot.addr).filter(|&d| d != 0)?;
        let mut ids = Ids::default();
        for e in il.dict(mem, d).ok()?.entries(mem).ok()? {
            let (Some(key), Some(id)) = (e.key.get(..8), e.value.get(..4)) else {
                continue;
            };
            let key = u64::from_le_bytes(key.try_into().unwrap());
            let id = u32::from_le_bytes(id.try_into().unwrap());
            // A removed entry has no key.
            if let Some(name) = dotnet_string(mem, key) {
                ids.by_id.insert(id, name.clone());
                ids.by_name.insert(name, id);
            }
        }
        if ids.by_name.is_empty() {
            return None;
        }
        let ids = Arc::new(ids);
        *cell = Some(ids.clone());
        Some(ids)
    }

    fn layout(&self, il: &Il2cpp, mem: &dyn Memory) -> Option<Layout> {
        let mut cell = self.layout.lock().unwrap();
        if let Some(l) = *cell {
            return Some(l);
        }
        let cdb = self.class(il, mem, "Quantum.ComponentDataBuffer")?;
        let field = |k: u64, n: &str| {
            let f = il.field_of(mem, k, n)?;
            Some(((f.offset as u64).checked_sub(HEADER)?, f.ty))
        };
        let off = |n: &str| field(cdb, n).map(|f| f.0);
        let (blocks, blocks_ty) = field(cdb, "_blocksList")?;
        // The block struct by its field names; two pointers when it has none.
        let block = il.pointee_class(mem, blocks_ty).and_then(|bk| {
            let (handles, handles_ty) = field(bk, "PackedHandles")?;
            let (data, _) = field(bk, "PackedData")?;
            Some((il.value_size(mem, bk)?, handles, data, handles_ty))
        });
        let (block_size, handles, data, handles_ty) = block.unwrap_or((16, 0, 8, 0));
        let entity = il
            .pointee_class(mem, handles_ty)
            .and_then(|ek| Some((il.value_size(mem, ek)?, field(ek, "Index")?.0)));
        let (entity_size, entity_index) = entity.unwrap_or((8, 0));
        let l = Layout {
            size: il.value_size(mem, cdb)?,
            count: off("_count")?,
            stride: off("_stride")?,
            blocks,
            block_cap: off("_blockCapacity")?,
            sparse: off("_sparse")?,
            sparse_cap: off("_sparseCapacity")?,
            block_size,
            handles,
            data,
            entity_size,
            entity_index,
        };
        *cell = Some(l);
        Some(l)
    }

    fn buffer(&self, mem: &dyn Memory, l: &Layout, at: u64) -> Option<Buffer> {
        let b = Buffer {
            count: i32_at(mem, at + l.count)? as u64,
            stride: i32_at(mem, at + l.stride)? as u64,
            blocks: read_ptr(mem, at + l.blocks)?,
            block_cap: i32_at(mem, at + l.block_cap)? as u64,
            sparse: read_ptr(mem, at + l.sparse)?,
            sparse_cap: i32_at(mem, at + l.sparse_cap)? as u64,
        };
        (b.count <= MAX_COUNT && b.block_cap > 0 && b.stride > 0 && b.blocks != 0).then_some(b)
    }

    /// Entity `e`'s place in the storage; 0 (none) is not one.
    fn dense(&self, mem: &dyn Memory, b: &Buffer, e: u64) -> Option<u64> {
        (b.sparse != 0 && e < b.sparse_cap)
            .then(|| u16_at(mem, b.sparse + 2 * e))
            .flatten()
            .map(u64::from)
            .filter(|&d| d != 0 && d < b.count)
    }

    fn block(
        &self,
        mem: &dyn Memory,
        l: &Layout,
        b: &Buffer,
        dense: u64,
        field: u64,
    ) -> Option<u64> {
        read_ptr(mem, b.blocks + dense / b.block_cap * l.block_size + field).filter(|&p| p != 0)
    }

    /// The entity at place `dense`.
    fn entity_at(&self, mem: &dyn Memory, l: &Layout, b: &Buffer, dense: u64) -> Option<u64> {
        let h = self.block(mem, l, b, dense, l.handles)?;
        let at = h + dense % b.block_cap * l.entity_size + l.entity_index;
        u64::try_from(i32_at(mem, at)?).ok()
    }

    /// Entity `e`'s component, as a struct slot of its class; `frame` is its context.
    #[allow(clippy::too_many_arguments)]
    fn component(
        &self,
        il: &Il2cpp,
        mem: &dyn Memory,
        l: &Layout,
        name: &str,
        b: &Buffer,
        e: u64,
        frame: u64,
    ) -> Option<Slot> {
        let k = self.class(il, mem, &format!("Quantum.{name}"))?;
        let dense = self.dense(mem, b, e)?;
        let data = self.block(mem, l, b, dense, l.data)?;
        Some(Slot {
            addr: data + dense % b.block_cap * b.stride,
            ty: il.class_type(k),
            ctx: frame,
            direct: false,
        })
    }

    /// The storage of type `id` in frame `obj`.
    fn storage(&self, il: &Il2cpp, mem: &dyn Memory, obj: u64, k: u64, id: u32) -> Option<Slot> {
        let l = self.layout(il, mem)?;
        let bufs = il.field_of(mem, k, "_componentBuffers")?;
        let len = il.field_of(mem, k, "_componentBuffersLength")?;
        let base = read_ptr(mem, obj + bufs.offset as u64).filter(|&p| p != 0)?;
        let len = i32_at(mem, obj + len.offset as u64)?;
        (i64::from(id) < i64::from(len)).then(|| Slot {
            addr: base + u64::from(id) * l.size,
            ty: TAG | u64::from(id),
            ctx: obj,
            direct: false,
        })
    }
}

impl PathExt for Components {
    fn field(
        &self,
        il: &Il2cpp,
        mem: &dyn Memory,
        ctx: u64,
        obj: u64,
        k: u64,
        name: &str,
    ) -> Option<Slot> {
        if !self.is_frame(il, mem, k) {
            return self.coll_field(il, mem, ctx, obj, k, name);
        }
        let id = *self.ids(il, mem)?.by_name.get(name)?;
        self.storage(il, mem, obj, k, id)
    }

    fn owns(&self, ty: u64) -> bool {
        ty & !ID_MASK == TAG || self.coll.owns(ty)
    }

    fn index(&self, il: &Il2cpp, mem: &dyn Memory, at: Slot, key: &str) -> Option<Slot> {
        if self.coll.owns(at.ty) {
            return self.coll_index(il, mem, at, key);
        }
        let (ids, l) = (self.ids(il, mem)?, self.layout(il, mem)?);
        let id = (at.ty & ID_MASK) as u32;
        let name = ids.by_id.get(&id)?;
        let b = self.buffer(mem, &l, at.addr)?;
        let e = match parse_index(key) {
            Some(e) => e,
            None => {
                // The first entity that has the named component too.
                let other = *ids.by_name.get(key.trim())?;
                let base = at.addr - u64::from(id) * l.size;
                let ob = self.buffer(mem, &l, base + u64::from(other) * l.size)?;
                (1..ob.count)
                    .filter_map(|d| self.entity_at(mem, &l, &ob, d))
                    .find(|&e| self.dense(mem, &b, e).is_some())?
            }
        };
        self.component(il, mem, &l, name, &b, e, at.ctx)
    }

    fn members(&self, il: &Il2cpp, mem: &dyn Memory, ctx: u64, obj: u64, k: u64) -> Vec<Member> {
        if !self.is_frame(il, mem, k) {
            return self.coll_members(il, mem, ctx, obj, k);
        }
        let (Some(ids), Some(l)) = (self.ids(il, mem), self.layout(il, mem)) else {
            return Vec::new();
        };
        let mut out: Vec<Member> = ids
            .by_name
            .iter()
            .filter_map(|(name, &id)| {
                let slot = self.storage(il, mem, obj, k, id)?;
                // Place 0 is no entity.
                let n = self.buffer(mem, &l, slot.addr)?.count.checked_sub(1)?;
                (n > 0).then(|| Member {
                    name: name.clone(),
                    slot,
                    ty: format!("{name} components"),
                    text: format!("{n} {}", if n == 1 { "entity" } else { "entities" }),
                    open: true,
                })
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    fn elements(&self, il: &Il2cpp, mem: &dyn Memory, at: Slot, max: u64) -> Option<Elements> {
        if self.coll.owns(at.ty) {
            return self.coll_elements(il, mem, at, max);
        }
        let (ids, l) = (self.ids(il, mem)?, self.layout(il, mem)?);
        let name = ids.by_id.get(&((at.ty & ID_MASK) as u32))?;
        let b = self.buffer(mem, &l, at.addr)?;
        let items = (1..b.count)
            .take(max as usize)
            .filter_map(|d| {
                let e = self.entity_at(mem, &l, &b, d)?;
                Some((
                    e.to_string(),
                    self.component(il, mem, &l, name, &b, e, at.ctx)?,
                ))
            })
            .collect();
        Some(Elements {
            ty: format!("{name} components"),
            len: b.count.saturating_sub(1),
            items,
            as_fields: false,
        })
    }

    fn list(&self, il: &Il2cpp, mem: &dyn Memory, at: Slot) -> Option<ListParts> {
        self.coll_list(il, mem, at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::il2cpp::fake_quantum::{self, NAMES};
    use crate::location::{Base, Location};

    #[test]
    fn components_by_entity_and_by_other_component() {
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
        let data = |e: u64| g.hittable.iter().find(|h| h.0 == e).unwrap().1;
        // Entity 7 in the first block, 4 and 9 in the second.
        assert_eq!(walk("Runner::Frame.Hittable[7]"), Some(data(7)));
        assert_eq!(walk("Runner::Frame.Hittable[9]"), Some(data(9)));
        assert_eq!(
            walk("Runner::Frame.Hittable[4].currentHealth"),
            Some(data(4) + 0x50)
        );
        assert_eq!(
            walk("Runner::Frame.Hittable[PlayerInfo].maxHealth"),
            Some(data(4) + 0x70)
        );
        assert_eq!(
            walk("Runner::Frame.Hittable[PlayerInfo].currentHealth.RawValue"),
            Some(data(4) + 0x50)
        );
        assert_eq!(walk("Runner::Frame.PlayerInfo[7]"), None, "no such entity");
        assert_eq!(walk("Runner::Frame.Hittable[5]"), None, "no such entity");
        assert_eq!(
            walk("Runner::Frame.Hittable[0]"),
            None,
            "place 0 is no entity"
        );
        assert_eq!(walk("Runner::Frame.Hittable[Empty]"), None);
        assert_eq!(walk("Runner::Frame.Nope[4]"), None, "no such component");
        assert_eq!(walk("Runner::Frame.Hittable[Nope]"), None);
        assert_eq!(walk("Runner::Frame.Hittable.currentHealth"), None);
        assert_eq!(walk("Runner::Decoy.Hittable[4]"), None, "not a frame");

        let frame = read_ptr(mem, walk("Runner::Frame").unwrap()).unwrap();
        assert_eq!(
            walk("Runner::Frame.Number"),
            Some(frame + 0x1c),
            "real fields first"
        );
        let k = read_ptr(mem, frame).unwrap();
        let ext = il.ext().unwrap();
        let members: Vec<(String, String)> = ext
            .members(&il, mem, 0, frame, k)
            .into_iter()
            .map(|m| (m.name, m.text))
            .collect();
        assert_eq!(
            members,
            [
                ("Hittable".into(), "3 entities".into()),
                ("PlayerInfo".into(), "1 entity".into()),
                ("WeaponUser".into(), "1 entity".into())
            ]
        );
        let storage = ext.field(&il, mem, 0, frame, k, "Hittable").unwrap();
        let els = ext.elements(&il, mem, storage, 100).unwrap();
        assert_eq!((els.ty.as_str(), els.len), ("Hittable components", 3));
        let items: Vec<(String, u64)> = els.items.into_iter().map(|(e, s)| (e, s.addr)).collect();
        assert_eq!(
            items,
            [
                ("7".into(), data(7)),
                ("4".into(), data(4)),
                ("9".into(), data(9))
            ]
        );
    }
}
