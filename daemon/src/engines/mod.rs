//! Game engines and frameworks on top of IL2CPP, each its own feature: they name the
//! assets a game refers to by id, so the Unity browser shows `Midas` instead of a number
//! and offers the assets a field can take. Adding one: a module here with a `detect`, a
//! `Feature` variant, and a line in `ALL`.

use std::sync::Arc;

use serde::Serialize;

use crate::features::{Feature, Features};
use crate::il2cpp::Il2cpp;
use crate::memory::Memory;

pub mod localization;
pub mod quantum;

/// A .NET string: length at 0x10, UTF-16 from 0x14.
pub fn dotnet_string(mem: &dyn Memory, p: u64) -> Option<String> {
    if p == 0 {
        return None;
    }
    let mut n = [0u8; 4];
    (mem.read_at(p + 0x10, &mut n) == 4).then_some(())?;
    let n = i32::from_le_bytes(n);
    if !(0..=1 << 16).contains(&n) {
        return None;
    }
    let mut b = vec![0u8; 2 * n as usize];
    (mem.read_at(p + 0x14, &mut b) == b.len()).then_some(())?;
    let u: Vec<u16> = b
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    Some(String::from_utf16_lossy(&u))
}

/// What a detection gets to look at.
pub struct Game<'a> {
    pub mem: &'a dyn Memory,
    pub il: &'a Il2cpp,
    /// A class's table index, by `Namespace.Name` or a bare name only one class has.
    pub class: &'a dyn Fn(&str) -> Option<usize>,
    /// Every 8-byte-aligned place in writable memory holding a value.
    pub find: &'a dyn Fn(u64) -> Vec<u64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Asset {
    /// As the field holding it stores it, a decimal number.
    pub id: String,
    pub name: String,
    pub path: String,
    /// The asset object's class; empty when the game has not loaded it.
    pub class: String,
    /// Its class and every parent's (bare names), which `Reference::kind` is matched
    /// against.
    #[serde(skip)]
    pub kinds: Vec<String>,
    /// Its name and description in the game's own text (`localization`), when found.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// A field type that refers to an asset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reference {
    /// The asset class it takes (bare name), or empty for any asset.
    pub kind: String,
    /// The path steps from the field to the number that holds the id (`.Id.Value`).
    pub steps: &'static str,
}

pub trait Assets: Send + Sync {
    fn engine(&self) -> &'static str;
    /// Whether a field of this type (its name as the browser shows it) refers to an asset.
    fn reference(&self, type_name: &str) -> Option<Reference>;
    fn get(&self, id: i64) -> Option<&Asset>;
    /// The assets of a kind (every one for an empty kind), by name.
    fn list(&self, kind: &str) -> Vec<&Asset>;
}

/// An engine's assets with their names and descriptions from the game's string tables.
pub struct Labeled {
    inner: Arc<dyn Assets>,
    assets: Vec<Asset>,
    by_id: std::collections::HashMap<i64, usize>,
    pub locale: String,
}

impl Labeled {
    pub fn new(inner: Arc<dyn Assets>, s: &localization::Strings) -> Self {
        let assets: Vec<Asset> = inner
            .list("")
            .into_iter()
            .map(|a| {
                let mut a = a.clone();
                if let Some((t, d)) = s.label(&a) {
                    a.title = Some(t);
                    a.text = d;
                }
                a
            })
            .collect();
        let by_id = assets
            .iter()
            .enumerate()
            .filter_map(|(i, a)| Some((a.id.parse().ok()?, i)))
            .collect();
        Self {
            inner,
            assets,
            by_id,
            locale: s.locale.clone(),
        }
    }
}

impl Assets for Labeled {
    fn engine(&self) -> &'static str {
        self.inner.engine()
    }

    fn reference(&self, type_name: &str) -> Option<Reference> {
        self.inner.reference(type_name)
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

pub struct AssetEngine {
    pub feature: Feature,
    pub detect: fn(&Game) -> Result<Arc<dyn Assets>, String>,
}

pub const ALL: &[AssetEngine] = &[AssetEngine {
    feature: Feature::Quantum,
    detect: quantum::detect,
}];

/// The engines whose feature is on.
pub fn enabled(f: Features) -> Vec<&'static AssetEngine> {
    ALL.iter().filter(|e| f.has(e.feature)).collect()
}

/// The first engine that recognises the game.
pub fn detect(engines: &[&'static AssetEngine], g: &Game) -> Result<Arc<dyn Assets>, String> {
    let mut why = Vec::new();
    for e in engines {
        match (e.detect)(g) {
            Ok(a) => return Ok(a),
            Err(m) => why.push(format!("{}: {m}", e.feature.name())),
        }
    }
    Err(if why.is_empty() {
        "no asset engine is enabled".into()
    } else {
        format!("no asset engine recognises this game ({})", why.join("; "))
    })
}
