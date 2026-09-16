//! Find owners: what holds a pointer found in memory, named as a
//! static field, an array element or an object's field, so a path can be built upwards.

use super::{Held, Il2cpp, read, read_u64, u32_at, u64_at};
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

    /// The fields of class `k` and its parents that are not static: name, offset, type.
    pub fn instance_fields(&self, mem: &dyn Memory, k: u64) -> Vec<super::Field> {
        let mut chain = Vec::new();
        let mut c = k;
        while c != 0 && chain.len() < 16 {
            chain.push(c);
            c = read_u64(mem, c + self.layout.parent).unwrap_or(0);
        }
        // The root class's fields first, as C# lays them out.
        chain
            .iter()
            .rev()
            .filter_map(|&c| self.class_at(mem, c))
            .flat_map(|c| c.fields)
            .filter(|f| !f.is_static && !f.literal)
            .collect()
    }

    /// What holds the pointer at `at`, when it is a static field, an array element or a
    /// reference field of an object.
    pub fn owner_of(&self, mem: &dyn Memory, at: u64, statics: &[StaticRange]) -> Option<Owner> {
        let i = statics.partition_point(|r| r.0 <= at);
        if i > 0 {
            let (s, e, k) = statics[i - 1];
            if at < e {
                let off = (at - s) as i32;
                let f = self
                    .class_at(mem, k)?
                    .fields
                    .into_iter()
                    .find(|f| f.is_static && !f.literal && f.offset == off)?;
                return Some(Owner::Static {
                    class: k,
                    field: f.name,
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
            let (_, name) = self.class_name_at(mem, k)?;
            if name.ends_with("[]") {
                let len = read_u64(mem, c + 0x18)?;
                let size =
                    read(mem, k + self.layout.element_size, 4).map(|b| u32_at(&b, 0) as u64)?;
                let off = at.checked_sub(c + 0x20)?;
                let index = (size > 0 && off % size == 0).then_some(off / size)?;
                return (index < len).then_some(Owner::Element {
                    array: c,
                    class: k,
                    index,
                });
            }
            let size = read(mem, k + self.layout.instance_size, 4).map(|b| u32_at(&b, 0) as u64)?;
            if back >= size {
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
