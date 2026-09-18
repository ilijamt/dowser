//! Find owners: what holds a pointer found in memory, named as a
//! static field, an array element or an object's field, so a path can be built upwards.

use std::sync::Arc;

use super::{
    ARRAY_DATA, ARRAY_LEN, ClassInfo, FieldInfo, Held, Il2cpp, read, read_u64, u32_at, u64_at,
};
use crate::memory::Memory;

/// How far before a pointer its object's start is looked for.
const LOOK_BACK: u64 = 0x1000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Owner {
    /// A static field of class `class`.
    Static { class: u64, field: String },
    /// Field `field` of the object at `object`, of class `class`.
    Field {
        object: u64,
        class: u64,
        field: String,
    },
    /// Element `index` of the array object at `array`.
    Element { array: u64, class: u64, index: u64 },
}

/// A class's static storage: start, end, class.
pub type StaticRange = (u64, u64, u64);

impl Il2cpp {
    /// Every loaded class's static storage, by start.
    pub fn static_ranges(&self, mem: &dyn Memory) -> Vec<StaticRange> {
        let l = self.layout;
        let mut out: Vec<StaticRange> = self
            .entries(mem)
            .into_iter()
            .filter(|&k| k != 0)
            .filter_map(|k| {
                let s = read_u64(mem, k + l.static_fields).filter(|&s| s != 0)?;
                let size = read(mem, k + l.static_size, 4).map(|b| u32_at(&b, 0) as u64)?;
                (size > 0).then_some((s, s + size, k))
            })
            .collect();
        out.sort();
        out
    }

    /// Class `k` and its parents, `k` first; with `stop_at_roots`, not the runtime's root
    /// classes (`System.Object`, `System.ValueType`, `UnityEngine.Object`).
    pub fn class_chain(
        &self,
        mem: &dyn Memory,
        k: u64,
        stop_at_roots: bool,
    ) -> Vec<Arc<ClassInfo>> {
        let mut chain = Vec::new();
        let mut c = k;
        while c != 0 && chain.len() < 16 {
            let Some(info) = self.info(mem, c) else {
                break;
            };
            if stop_at_roots
                && matches!(
                    info.name.full().as_str(),
                    "System.Object" | "System.ValueType" | "UnityEngine.Object"
                )
            {
                break;
            }
            c = info.parent;
            chain.push(info);
        }
        chain
    }

    /// The fields of class `k` and its parents that are not static, the root class's
    /// first, as C# lays them out.
    pub fn instance_fields(&self, mem: &dyn Memory, k: u64) -> Vec<FieldInfo> {
        self.class_chain(mem, k, false)
            .iter()
            .rev()
            .flat_map(|c| c.fields.iter())
            .filter(|f| !f.is_static && !f.literal)
            .cloned()
            .collect()
    }

    /// Whether `obj`, whose first word is the class `k`, looks like an object of it: not
    /// a word inside a class structure (its own `klass`, a subclass's parent, an array
    /// class's element class), not a list of class pointers (the class table), and every
    /// reference field null or pointing at an object.
    pub fn is_instance(&self, mem: &dyn Memory, obj: u64, k: u64) -> bool {
        let l = self.layout;
        let in_table = (self.table..self.table + 8 * self.count as u64).contains(&obj);
        if in_table || read_u64(mem, obj) != Some(k) || !self.is_class(mem, k) {
            return false;
        }
        let back = l.class_len as u64;
        let from = obj.saturating_sub(back) & !7;
        if let Some(b) = read(mem, from, (obj - from + l.this) as usize + 8) {
            let inside = (from..=obj).step_by(8).any(|c| {
                // A class points at itself (`klass`): cheap to test before `is_class`.
                let at = (c + l.this).wrapping_sub(from);
                at as usize + 8 <= b.len() && u64_at(&b, at) == c && self.is_class(mem, c)
            });
            if inside {
                return false;
            }
        }
        // A monitor is never a class.
        if read_u64(mem, obj + 8).is_some_and(|m| m != 0 && self.is_class(mem, m)) {
            return false;
        }
        let Some(size) = self.info(mem, k).map(|c| c.instance_size) else {
            return false;
        };
        if size < 0x10 || read(mem, obj, size as usize).is_none() {
            return false;
        }
        self.instance_fields(mem, k)
            .into_iter()
            .filter(|f| f.offset >= 0x10 && (f.offset as u64) + 8 <= size)
            .filter(|f| self.held(mem, f.ty) == Held::Object)
            .take(16)
            .all(|f| match read_u64(mem, obj + f.offset as u64) {
                Some(0) => true,
                Some(p) => read_u64(mem, p).is_some_and(|pk| self.is_class(mem, pk)),
                None => false,
            })
    }

    /// What holds the pointer at `at`, when it is a static field, an array element or a
    /// reference field of an object.
    pub fn owner_of(&self, mem: &dyn Memory, at: u64, statics: &[StaticRange]) -> Option<Owner> {
        let i = statics.partition_point(|r| r.0 <= at);
        if i > 0 {
            let (s, e, k) = statics[i - 1];
            if at < e {
                let off = (at - s) as i32;
                let c = self.info(mem, k)?;
                let f = c
                    .fields
                    .iter()
                    .find(|f| f.is_static && !f.literal && f.offset == off)?;
                return Some(Owner::Static {
                    class: k,
                    field: f.name.clone(),
                });
            }
        }
        // The object's start: the nearest class pointer before it.
        let from = at.saturating_sub(LOOK_BACK) & !7;
        let block = read(mem, from, (at - from) as usize + 8)?;
        for back in (0..=(at - from)).step_by(8) {
            let c = at - back;
            let k = u64_at(&block, c - from);
            if k == 0 || !k.is_multiple_of(8) || !self.is_class(mem, k) {
                continue;
            }
            let info = self.info(mem, k)?;
            if info.is_array() {
                let len = read_u64(mem, c + ARRAY_LEN)?;
                let size = info.element.1;
                let off = at.checked_sub(c + ARRAY_DATA)?;
                let index = (size > 0 && off % size == 0).then_some(off / size)?;
                return (index < len).then_some(Owner::Element {
                    array: c,
                    class: k,
                    index,
                });
            }
            if back >= info.instance_size {
                // Past the end of this object: the pointer is not in an object we know.
                return None;
            }
            let f = self
                .instance_fields(mem, k)
                .into_iter()
                .find(|f| f.offset as u64 == back && self.held(mem, f.ty) == Held::Object)?;
            return Some(Owner::Field {
                object: c,
                class: k,
                field: f.name,
            });
        }
        None
    }
}
