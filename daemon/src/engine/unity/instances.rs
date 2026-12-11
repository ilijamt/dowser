//! Instance tables: the objects of a class (and of the classes
//! deriving from it) in writable memory, with chosen fields read as the browser shows
//! them.

use std::collections::{BTreeMap, HashMap};

use serde::Serialize;

use super::Unity;
use super::browse::field_view;
use crate::engine::{Engine, Error, Result, fmt_addr};
use crate::engines::Assets;
use crate::il2cpp::{Held, Slot, read_ptr, step_name};
use crate::memory::Memory;

/// Most objects one table lists.
pub const MAX_INSTANCES: usize = 2000;
/// Most classes one search looks for (a class and those deriving from it).
const MAX_CLASSES: usize = 4096;
/// Parents followed to tell whether a class derives from another.
const MAX_DEPTH: usize = 16;

#[derive(Serialize, utoipa::ToSchema)]
pub struct InstanceAsset {
    pub id: String,
    pub name: String,
    pub title: Option<String>,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct InstanceItem {
    pub address: String,
    /// The object's own class (`Namespace.Name`).
    pub class: String,
    /// When the object is an engine asset's (`engines`), which one.
    pub asset: Option<InstanceAsset>,
    /// Each asked field that the object has, as the browser shows it.
    pub values: BTreeMap<String, String>,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct InstancePage {
    /// `total`: objects found, also past the ones listed.
    #[serde(flatten)]
    pub page: crate::engine::Page<InstanceItem>,
    /// The fields read: those asked for, or when none were, the ones that tell objects
    /// apart (`default_columns`).
    pub columns: Vec<String>,
}

/// Field names that usually name an object, most telling first (as text).
const NAME_FIELDS: [&str; 8] = [
    "m_Name",
    "name",
    "Name",
    "_name",
    "displayName",
    "DisplayName",
    "title",
    "Title",
];
/// Field names that number an object.
const ID_FIELDS: [&str; 3] = ["id", "Id", "_id"];
const INTEGERS: [&str; 6] = ["int", "uint", "long", "ulong", "short", "ushort"];

/// The instance fields of class `k` and its parents up to the runtime's root classes, `k`'s
/// first: name and type name.
fn class_fields(mem: &dyn Memory, u: &Unity, k: u64) -> Vec<(String, String)> {
    u.il.class_chain(mem, k, true)
        .iter()
        .flat_map(|c| c.fields.iter())
        .filter(|f| !f.is_static && !f.literal)
        .map(|f| (f.name.clone(), u.il.type_of(mem, f.ty).0))
        .collect()
}

/// Columns for a table nobody chose any for, from `(name, type)` fields in order: one that
/// names the object (a string of `NAME_FIELDS`, an integer of `ID_FIELDS`, else the first
/// string), and the first that `is_asset` (refers to an engine asset).
fn pick_columns(fields: &[(&str, &str)], is_asset: impl Fn(&str, &str) -> bool) -> Vec<String> {
    let named = |names: &[&str], types: &[&str]| {
        names.iter().find_map(|want| {
            fields
                .iter()
                .find(|f| step_name(f.0) == *want && types.contains(&f.1))
        })
    };
    let name = named(&NAME_FIELDS, &["string"])
        .or_else(|| named(&ID_FIELDS, &INTEGERS))
        .or_else(|| fields.iter().find(|f| f.1 == "string"));
    let asset = fields.iter().find(|f| is_asset(f.0, f.1));
    let mut out: Vec<String> = name
        .into_iter()
        .chain(asset)
        .map(|f| f.0.to_string())
        .collect();
    out.dedup();
    out
}

impl Engine {
    /// The objects of class `class` (a table index or a name; with `sub`, also of every
    /// loaded class deriving from it), each checked by its header, with `fields` read; at
    /// most `limit` listed from `offset`.
    pub fn unity_instances(
        &self,
        class: &str,
        fields: &[String],
        sub: bool,
        offset: usize,
        limit: usize,
    ) -> Result<InstancePage> {
        let (mem, u, _) = self.unity()?;
        let (mem, il) = (&*mem, &u.il);
        let index = Self::class_ref(&u, class)?;
        let k = il.class_ptr(mem, index).ok_or_else(|| {
            Error::Conflict(format!(
                "{} is not loaded yet: the game has not used it",
                u.names[index].full()
            ))
        })?;
        let mut classes = vec![k];
        if sub {
            for c in il.entries(mem).into_iter().filter(|&c| c != 0 && c != k) {
                let mut p = c;
                for _ in 0..MAX_DEPTH {
                    match il.parent_of(mem, p) {
                        Some(q) if q == k => {
                            classes.push(c);
                            break;
                        }
                        Some(q) => p = q,
                        None => break,
                    }
                }
            }
        }
        if classes.len() > MAX_CLASSES {
            return Err(Error::BadRequest(format!(
                "{} classes derive from it; look for one of them",
                classes.len() - 1
            )));
        }
        classes.sort_unstable();
        classes.dedup();
        self.lock().idle()?;
        let assets = self.assets(mem, &u, None).ok();
        let by_object = assets
            .as_deref()
            .map(|a| asset_objects(mem, a))
            .unwrap_or_default();
        let found: Vec<(u64, u64)> = self
            .words(mem, &u, &classes)?
            .into_iter()
            .filter(|&(obj, c)| il.is_instance(mem, obj, c))
            .collect();
        let from = offset.min(found.len());
        let shown = &found[from..found.len().min(from + limit.min(MAX_INSTANCES))];
        // The engine asset a reference field of `obj` holds, if it holds one.
        let held_asset = |obj: u64, f: &crate::il2cpp::FieldRef| {
            (il.held(mem, f.ty) == Held::Object)
                .then(|| read_ptr(mem, obj.wrapping_add_signed(f.offset as i64)))
                .flatten()
                .and_then(|p| by_object.get(&p))
                .and_then(|&id| assets.as_deref()?.get(id))
        };
        let defaults;
        let fields = if fields.is_empty() {
            let all = class_fields(mem, &u, k);
            let all: Vec<(&str, &str)> = all.iter().map(|f| (f.0.as_str(), f.1.as_str())).collect();
            // An asset by its type (an engine's reference struct), or a reference field that
            // holds an asset's object in one of the first objects found.
            defaults = pick_columns(&all, |name, ty| {
                assets.as_deref().is_some_and(|a| a.reference(ty).is_some())
                    || shown.iter().take(16).any(|&(obj, c)| {
                        il.field_of(mem, c, name)
                            .is_some_and(|f| held_asset(obj, &f).is_some())
                    })
            });
            &defaults[..]
        } else {
            fields
        };
        let mut items = Vec::new();
        let mut names: HashMap<u64, String> = HashMap::new();
        for &(obj, c) in shown {
            let values = fields
                .iter()
                .filter_map(|name| {
                    let f = il.field_of(mem, c, name).filter(|f| !f.is_static)?;
                    if let Some(a) = held_asset(obj, &f) {
                        return Some((name.clone(), a.title.clone().unwrap_or(a.name.clone())));
                    }
                    let slot = Slot {
                        addr: obj.wrapping_add_signed(f.offset as i64),
                        ty: f.ty,
                        ..Default::default()
                    };
                    let v = field_view(
                        mem,
                        &u,
                        assets.as_deref(),
                        name.clone(),
                        String::new(),
                        slot,
                    );
                    let text = v
                        .asset
                        .and_then(|a| a.title.or(a.name).or(a.id))
                        .or(v.value)
                        .or(v.points)
                        .unwrap_or_else(|| "?".into());
                    Some((name.clone(), text))
                })
                .collect();
            let asset = by_object.get(&obj).and_then(|&id| {
                let a = assets.as_deref()?.get(id)?;
                Some(InstanceAsset {
                    id: a.id.to_string(),
                    name: a.name.clone(),
                    title: a.title.clone(),
                })
            });
            items.push(InstanceItem {
                address: fmt_addr(obj),
                class: names
                    .entry(c)
                    .or_insert_with(|| il.class_full_name(mem, c).unwrap_or_else(|| "?".into()))
                    .clone(),
                asset,
                values,
            });
        }
        Ok(InstancePage {
            page: crate::engine::Page {
                total: found.len() as u64,
                offset: offset as u64,
                items,
            },
            columns: fields.to_vec(),
        })
    }
}

/// Each loaded asset's object, by address: the asset's id.
fn asset_objects(mem: &dyn Memory, a: &Assets) -> HashMap<u64, i64> {
    a.list("")
        .into_iter()
        .filter_map(|x| {
            let id = x.id;
            let obj = read_ptr(mem, a.slot(id)?.0).filter(|&o| o != 0)?;
            Some((obj, id))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::pick_columns;

    #[test]
    fn default_columns_name_then_asset() {
        let asset = |_: &str, t: &str| t.starts_with("AssetRef");
        assert_eq!(
            pick_columns(
                &[
                    ("count", "int"),
                    ("label", "string"),
                    ("_name", "LocalizedString"),
                    ("<Name>k__BackingField", "string"),
                    ("weapon", "AssetRefWeapon"),
                    ("m_Name", "string"),
                ],
                asset
            ),
            ["m_Name", "weapon"],
            "m_Name before Name"
        );
        assert_eq!(
            pick_columns(&[("count", "int"), ("label", "string")], asset),
            ["label"],
            "no name field: the first string"
        );
        assert_eq!(
            pick_columns(&[("weapon", "AssetRefWeapon")], asset),
            ["weapon"]
        );
        assert_eq!(
            pick_columns(&[("label", "string"), ("id", "int")], asset),
            ["id"]
        );
        assert!(pick_columns(&[("count", "int")], asset).is_empty());
    }
}
