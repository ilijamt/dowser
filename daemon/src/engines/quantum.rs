//! Photon Quantum: assets (weapons, items, ...) are referred to by an `AssetGuid`, a
//! 64-bit number in an `AssetRef<Kind>` struct (`.Id.Value`). The resource manager maps
//! each guid to an `AssetResource` with the asset's path and, once loaded, the asset
//! object, whose class tells its kind.

use std::collections::HashMap;
use std::sync::Arc;

use super::{Asset, Assets, Fixed, Game, Hints, Reference, dotnet_string, kinds_of};

mod collections;
pub mod components;
use crate::il2cpp::read_ptr;

/// Classes holding `_byGuid: Dictionary<AssetGuid, AssetResource>`.
pub const MANAGERS: &[&str] = &[
    "Quantum.ResourceManagerDynamic",
    "Quantum.ResourceManagerStatic",
];
/// More would not be a resource table.
const MAX_ASSETS: usize = 1 << 20;

pub fn detect(g: &Game) -> Result<Assets, String> {
    let (mem, il) = (g.mem, g.il);
    // The managers' classes and where each keeps its table, looked for in one pass.
    let tables: HashMap<u64, u64> = MANAGERS
        .iter()
        .filter_map(|name| {
            let k = (g.class)(name).and_then(|i| il.class_ptr(mem, i))?;
            Some((k, il.field_of(mem, k, "_byGuid")?.offset as u64))
        })
        .collect();
    let classes: Vec<u64> = tables.keys().copied().collect();
    // The largest table among the managers' instances.
    let mut best: Option<Vec<crate::il2cpp::Entry>> = None;
    for (obj, k) in (g.find)(&classes) {
        if read_ptr(mem, obj) != Some(k) {
            continue;
        }
        let Some(d) = read_ptr(mem, obj + tables[&k]).filter(|&d| d != 0) else {
            continue;
        };
        let Ok(mut entries) = il
            .dict_up_to(mem, d, MAX_ASSETS)
            .and_then(|d| d.entries(mem))
        else {
            continue;
        };
        entries.retain(|e| e.live());
        if best.as_ref().is_none_or(|b| entries.len() > b.len()) {
            best = Some(entries);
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
    let mut assets = Vec::new();
    for e in &entries {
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
        let kinds = kinds_of(il, mem, res + asset_at);
        let name = path.rsplit('/').next().unwrap_or(&path).to_string();
        assets.push(Asset {
            id,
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
    Ok(Assets::new(Arc::new(Quantum), assets))
}

/// Photon Quantum's types: asset references, `FP` and `QBoolean`.
pub struct Quantum;

impl Hints for Quantum {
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asset_references() {
        let q = Quantum;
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
        assert_eq!(
            q.reference("AssetGuid").map(|r| r.kind),
            Some(String::new())
        );
    }
}
