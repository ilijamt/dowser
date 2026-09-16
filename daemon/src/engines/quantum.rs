//! Photon Quantum: assets (weapons, items, ...) are referred to by an `AssetGuid`, a
//! 64-bit number in an `AssetRef<Kind>` struct (`.Id.Value`). The resource manager maps
//! each guid to an `AssetResource` with the asset's path and, once loaded, the asset
//! object, whose class tells its kind.

use std::collections::HashMap;
use std::sync::Arc;

use super::{Asset, Assets, Fixed, Game, Reference, dotnet_string};

mod collections;
pub mod components;
use crate::il2cpp::read_ptr;

/// Classes holding `_byGuid: Dictionary<AssetGuid, AssetResource>`.
const MANAGERS: [&str; 2] = [
    "Quantum.ResourceManagerDynamic",
    "Quantum.ResourceManagerStatic",
];
/// More would not be a resource table.
const MAX_ASSETS: usize = 1 << 20;

pub struct Quantum {
    assets: Vec<Asset>,
    by_id: HashMap<i64, usize>,
}

pub fn detect(g: &Game) -> Result<Arc<dyn Assets>, String> {
    let (mem, il) = (g.mem, g.il);
    // The largest table among the managers' instances.
    let mut best: Option<Vec<crate::il2cpp::Entry>> = None;
    for name in MANAGERS {
        let Some(k) = (g.class)(name).and_then(|i| il.class_ptr(mem, i)) else {
            continue;
        };
        let Some(f) = il.field_of(mem, k, "_byGuid") else {
            continue;
        };
        for obj in (g.find)(k) {
            if read_ptr(mem, obj) != Some(k) {
                continue;
            }
            let Some(d) = read_ptr(mem, obj + f.offset as u64).filter(|&d| d != 0) else {
                continue;
            };
            let Ok(entries) = il.dict(mem, d).and_then(|d| d.entries(mem)) else {
                continue;
            };
            if best.as_ref().is_none_or(|b| entries.len() > b.len()) {
                best = Some(entries);
            }
        }
    }
    let entries = best
        .filter(|e| !e.is_empty())
        .ok_or("no Quantum resource manager with assets")?;
    let first = entries
        .iter()
        .find_map(|e| read_ptr(mem, u64::from_le_bytes(e.value.get(..8)?.try_into().ok()?)))
        .ok_or("no asset resources")?;
    let path_at = il
        .field_of(mem, first, "Path")
        .ok_or("AssetResource.Path")?
        .offset as u64;
    let asset = il
        .field_of(mem, first, "Asset")
        .ok_or("AssetResource.Asset")?;
    let (asset_at, asset_ty) = (asset.offset as u64, asset.ty);
    let mut chains: HashMap<u64, Vec<String>> = HashMap::new();
    let mut assets = Vec::new();
    for e in entries.iter().take(MAX_ASSETS) {
        let (Some(id), Some(res)) = (
            e.key
                .get(..8)
                .map(|b| i64::from_le_bytes(b.try_into().unwrap())),
            e.value
                .get(..8)
                .map(|b| u64::from_le_bytes(b.try_into().unwrap())),
        ) else {
            continue;
        };
        let Some(path) = read_ptr(mem, res + path_at).and_then(|p| dotnet_string(mem, p)) else {
            continue;
        };
        let kinds = read_ptr(mem, res + asset_at)
            .filter(|&a| a != 0)
            .and_then(|a| read_ptr(mem, a))
            .map(|k| {
                chains
                    .entry(k)
                    .or_insert_with(|| {
                        let mut out = Vec::new();
                        let mut c = k;
                        while c != 0 && out.len() < 16 {
                            match il.class_name_at(mem, c) {
                                Some((_, n)) => out.push(n),
                                None => break,
                            }
                            c = il.parent_of(mem, c).unwrap_or(0);
                        }
                        out
                    })
                    .clone()
            })
            .unwrap_or_default();
        let name = path.rsplit('/').next().unwrap_or(&path).to_string();
        assets.push(Asset {
            id: id.to_string(),
            name,
            path,
            class: kinds.first().cloned().unwrap_or_default(),
            kinds,
            title: None,
            text: None,
            // The resource stays; its `Asset` is set again when the game reloads it.
            slot: Some((res + asset_at, asset_ty)),
        });
    }
    Ok(Arc::new(Quantum::new(assets)))
}

impl Quantum {
    pub fn new(mut assets: Vec<Asset>) -> Self {
        assets.sort_by_key(|a| a.name.to_lowercase());
        let by_id = assets
            .iter()
            .enumerate()
            .filter_map(|(i, a)| Some((a.id.parse().ok()?, i)))
            .collect();
        Self { assets, by_id }
    }
}

impl Assets for Quantum {
    fn engine(&self) -> &'static str {
        "Photon Quantum"
    }

    // Photon.Deterministic.FP: a long with 16 fraction bits (FP._1 is 65536).
    fn fixed(&self, type_name: &str) -> Option<Fixed> {
        (type_name == "FP").then_some(Fixed {
            steps: ".RawValue",
            bits: 16,
        })
    }

    // QBoolean: an int `Value`, kept deterministic across platforms.
    fn boolean(&self, type_name: &str) -> Option<&'static str> {
        (type_name == "QBoolean").then_some(".Value")
    }

    fn reference(&self, type_name: &str) -> Option<Reference> {
        if type_name == "AssetGuid" {
            return Some(Reference {
                kind: String::new(),
                steps: ".Value",
            });
        }
        let kind = type_name.strip_prefix("AssetRef")?;
        // `AssetRefWeaponData`, not Unity's `AssetReferenceGameObject` (Addressables).
        (kind.starts_with(|c: char| c.is_ascii_uppercase()) && !kind.contains('<')).then(|| {
            Reference {
                kind: kind.to_string(),
                steps: ".Id.Value",
            }
        })
    }

    fn get(&self, id: i64) -> Option<&Asset> {
        self.by_id.get(&id).map(|&i| &self.assets[i])
    }

    fn list(&self, kind: &str) -> Vec<&Asset> {
        self.assets
            .iter()
            .filter(|a| kind.is_empty() || a.kinds.iter().any(|k| k == kind))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(id: i64, name: &str, kinds: &[&str]) -> Asset {
        Asset {
            id: id.to_string(),
            name: name.into(),
            path: format!("DB/{name}"),
            class: kinds.first().map_or("", |k| k).into(),
            kinds: kinds.iter().map(|k| k.to_string()).collect(),
            title: None,
            text: None,
            slot: Some(((0x1000 + id) as u64, 0)),
        }
    }

    #[test]
    fn names_and_kinds() {
        let q = Quantum::new(vec![
            asset(
                7,
                "Sword",
                &["ClassicWeaponData", "WeaponData", "AssetObject"],
            ),
            asset(-3, "Midas", &["ClassicBoonData", "BoonData", "AssetObject"]),
            asset(9, "Unloaded", &[]),
        ]);
        assert_eq!(q.get(-3).map(|a| a.name.as_str()), Some("Midas"));
        assert_eq!(
            q.reference("AssetRefWeaponData"),
            Some(Reference {
                kind: "WeaponData".into(),
                steps: ".Id.Value"
            })
        );
        assert_eq!(q.reference("AssetRef<X>"), None);
        assert_eq!(q.reference("AssetReferenceGameObject"), None);
        assert_eq!(q.reference("int"), None);
        let names = |k: &str| q.list(k).iter().map(|a| a.name.clone()).collect::<Vec<_>>();
        assert_eq!(names("WeaponData"), ["Sword"]);
        assert_eq!(names(""), ["Midas", "Sword", "Unloaded"]);
    }

    #[test]
    fn finds_assets_by_id_or_unique_name() {
        use crate::engines::find;
        let q = Quantum::new(vec![
            asset(7, "Sword", &[]),
            asset(-3, "Midas", &[]),
            asset(4, "Twin", &[]),
            asset(5, "twin", &[]),
        ]);
        assert_eq!(find(&q, "-3"), Ok(-3));
        assert_eq!(find(&q, "SWORD"), Ok(7));
        assert_eq!(q.slot(7), Some((0x1007, 0)));
        assert!(find(&q, "Twin").unwrap_err().contains("2 assets"));
        assert!(find(&q, "Nope").is_err());
        assert!(find(&q, "8").is_err());
    }
}
