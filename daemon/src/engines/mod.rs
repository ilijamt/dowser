//! Game engines and frameworks on top of IL2CPP, each its own feature: they name the
//! assets a game refers to by id, so the Unity browser shows `Midas` instead of a number
//! and offers the assets a field can take. Adding one: a module here with a `detect`, a
//! `Feature` variant, and a line in `ALL`.

use std::collections::HashMap;
use std::sync::Arc;

use serde::Serialize;

use crate::features::{Feature, Features};
use crate::il2cpp::{Il2cpp, read_ptr};
use crate::memory::Memory;

pub mod localization;
pub mod quantum;

/// A .NET string, whole; None past 64 K characters (not a name).
pub fn dotnet_string(mem: &dyn Memory, p: u64) -> Option<String> {
    const MAX: usize = 1 << 16;
    crate::il2cpp::string_at(mem, p, MAX)
        .filter(|(_, len)| *len <= MAX)
        .map(|(s, _)| s)
}

/// Places in memory and the value each holds.
pub type Places = Vec<(u64, u64)>;

/// What a detection gets to look at.
pub struct Game<'a> {
    pub mem: &'a dyn Memory,
    pub il: &'a Il2cpp,
    /// A class's table index, by `Namespace.Name` or a bare name only one class has.
    pub class: &'a dyn Fn(&str) -> Option<usize>,
    /// Every 8-byte-aligned place in writable memory holding one of the values, with the
    /// value, in address order: values asked for together are found in one pass.
    pub find: &'a dyn Fn(&[u64]) -> Places,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct Asset {
    /// As the field holding it stores it; sent as a decimal string (JSON numbers lose
    /// precision past 2^53).
    #[serde(serialize_with = "decimal")]
    #[schema(value_type = String)]
    pub id: i64,
    pub name: String,
    pub path: String,
    /// The asset object's class; empty while the game has not loaded it.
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
    /// The slot holding a pointer to the asset's object (null while not loaded), and its
    /// `Il2CppType`: where a path `@name` starts.
    #[serde(skip)]
    pub slot: Option<(u64, u64)>,
}

fn decimal<S: serde::Serializer>(id: &i64, s: S) -> Result<S::Ok, S::Error> {
    s.collect_str(id)
}

/// The class names of the object a slot holds: its class and every parent's. Empty while
/// the slot holds nothing.
pub fn kinds_of(il: &Il2cpp, mem: &dyn Memory, slot: u64) -> Vec<String> {
    read_ptr(mem, slot)
        .filter(|&a| a != 0)
        .and_then(|a| read_ptr(mem, a))
        .map(|k| {
            il.class_chain(mem, k, false)
                .iter()
                .map(|c| c.name.name.clone())
                .collect()
        })
        .unwrap_or_default()
}

/// A game's assets, by name, with indexes by id and by name (any case).
#[derive(Clone, Default)]
pub struct AssetTable {
    assets: Vec<Asset>,
    by_id: HashMap<i64, usize>,
    by_name: HashMap<String, Vec<usize>>,
}

impl AssetTable {
    pub fn new(mut assets: Vec<Asset>) -> Self {
        assets.sort_by_key(|a| a.name.to_lowercase());
        let by_id = assets.iter().enumerate().map(|(i, a)| (a.id, i)).collect();
        let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, a) in assets.iter().enumerate() {
            by_name.entry(a.name.to_lowercase()).or_default().push(i);
        }
        Self {
            assets,
            by_id,
            by_name,
        }
    }

    pub fn len(&self) -> usize {
        self.assets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.assets.is_empty()
    }

    pub fn get(&self, id: i64) -> Option<&Asset> {
        self.by_id.get(&id).map(|&i| &self.assets[i])
    }

    /// The assets of a kind (every one for an empty kind), by name.
    pub fn list(&self, kind: &str) -> Vec<&Asset> {
        self.assets
            .iter()
            .filter(|a| kind.is_empty() || a.kinds.iter().any(|k| k == kind))
            .collect()
    }

    /// The asset `key` names: its id (a decimal number), or a name only one asset has (any
    /// case).
    pub fn find(&self, key: &str) -> Result<i64, String> {
        if let Ok(id) = key.parse::<i64>() {
            return self
                .get(id)
                .map(|_| id)
                .ok_or_else(|| format!("no asset has the id {id}"));
        }
        match self.by_name.get(&key.to_lowercase()).map(Vec::as_slice) {
            Some([i]) => Ok(self.assets[*i].id),
            Some(more @ [first, ..]) => Err(format!(
                "{} assets are named {key}; use the id (@{})",
                more.len(),
                self.assets[*first].id
            )),
            _ => Err(format!("no asset is named {key}")),
        }
    }

    /// The slot holding asset `id`'s object pointer and its type, read again on every use,
    /// so a path follows the asset when the game reloads it.
    pub fn slot(&self, id: i64) -> Option<(u64, u64)> {
        self.get(id)?.slot
    }

    /// Names and descriptions from the game's own text, for the assets that have none yet.
    pub fn label(&mut self, s: &localization::Strings) {
        for a in self.assets.iter_mut().filter(|a| a.title.is_none()) {
            if let Some((t, d)) = s.label(a) {
                a.title = Some(t);
                a.text = d;
            }
        }
    }

    /// The assets whose object the game loaded since they were read: each one's place and
    /// its class names.
    fn loaded_since(&self, il: &Il2cpp, mem: &dyn Memory) -> Vec<(usize, Vec<String>)> {
        self.assets
            .iter()
            .enumerate()
            .filter(|(_, a)| a.kinds.is_empty())
            .filter_map(|(i, a)| {
                let kinds = kinds_of(il, mem, a.slot?.0);
                (!kinds.is_empty()).then_some((i, kinds))
            })
            .collect()
    }
}

/// What an asset engine found in a game: its type knowledge and the asset table.
pub struct Assets {
    pub hints: Arc<dyn Hints>,
    pub table: AssetTable,
    /// The game's text the titles come from, kept to name assets loaded later.
    pub strings: Option<Arc<localization::Strings>>,
}

impl Assets {
    pub fn new(hints: Arc<dyn Hints>, assets: Vec<Asset>) -> Self {
        Self {
            hints,
            table: AssetTable::new(assets),
            strings: None,
        }
    }

    /// Titles from the game's own text.
    pub fn labeled(mut self, s: localization::Strings) -> Self {
        self.table.label(&s);
        self.strings = Some(Arc::new(s));
        self
    }

    /// A copy of these assets with titles from the game's text.
    pub fn relabeled(&self, s: localization::Strings) -> Self {
        Self {
            hints: self.hints.clone(),
            table: self.table.clone(),
            strings: None,
        }
        .labeled(s)
    }

    pub fn engine(&self) -> &'static str {
        self.hints.engine()
    }

    pub fn reference(&self, type_name: &str) -> Option<Reference> {
        self.hints.reference(type_name)
    }

    pub fn fixed(&self, type_name: &str) -> Option<Fixed> {
        self.hints.fixed(type_name)
    }

    pub fn boolean(&self, type_name: &str) -> Option<&'static str> {
        self.hints.boolean(type_name)
    }

    pub fn get(&self, id: i64) -> Option<&Asset> {
        self.table.get(id)
    }

    pub fn list(&self, kind: &str) -> Vec<&Asset> {
        self.table.list(kind)
    }

    pub fn find(&self, key: &str) -> Result<i64, String> {
        self.table.find(key)
    }

    pub fn slot(&self, id: i64) -> Option<(u64, u64)> {
        self.table.slot(id)
    }

    /// The same assets with the classes (and titles) of those the game loaded since they
    /// were read; None when it loaded none.
    pub fn refreshed(&self, il: &Il2cpp, mem: &dyn Memory) -> Option<Self> {
        let loaded = self.table.loaded_since(il, mem);
        if loaded.is_empty() {
            return None;
        }
        let mut table = self.table.clone();
        for (i, kinds) in loaded {
            let a = &mut table.assets[i];
            a.class = kinds[0].clone();
            a.kinds = kinds;
        }
        if let Some(s) = &self.strings {
            table.label(s);
        }
        Some(Self {
            hints: self.hints.clone(),
            table,
            strings: self.strings.clone(),
        })
    }
}

/// A field type that refers to an asset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reference {
    /// The asset class it takes (bare name), or empty for any asset.
    pub kind: String,
    /// The path steps from the field to the number that holds the id (`.Id.Value`).
    pub steps: &'static str,
}

/// A fixed-point number type: the integer at `steps` holds the value times 2^`bits`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct Fixed {
    pub steps: &'static str,
    pub bits: u32,
}

/// `raw / 2^bits` as a decimal, at the type's precision; with 16 bits as the address list
/// shows dowser's `fixed` type.
pub fn fixed_text(raw: i64, bits: u32) -> String {
    if bits == 16 {
        return crate::value::format_bytes(crate::value::ValueType::Fixed, &raw.to_le_bytes());
    }
    // 2^-16 is about 0.0000153: five decimals tell neighbouring values apart.
    let decimals = ((bits as f64) * std::f64::consts::LOG10_2).ceil() as usize;
    let s = format!(
        "{:.*}",
        decimals,
        raw as f64 / f64::from(1u32 << bits.min(31))
    );
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

/// What an engine knows about field types: which refer to its assets, and its own number
/// types.
pub trait Hints: Send + Sync {
    fn engine(&self) -> &'static str;
    /// Whether a field of this type (its name as the browser shows it) refers to an asset.
    fn reference(&self, type_name: &str) -> Option<Reference>;
    /// Whether a field of this type is one of the engine's fixed-point numbers.
    fn fixed(&self, _type_name: &str) -> Option<Fixed> {
        None
    }
    /// Whether a field of this type is one of the engine's booleans: the integer at the
    /// returned steps, 0 for false.
    fn boolean(&self, _type_name: &str) -> Option<&'static str> {
        None
    }
}

pub struct AssetEngine {
    pub feature: Feature,
    /// The classes whose objects `detect` looks for, found in one pass with every other
    /// engine's.
    pub classes: &'static [&'static str],
    pub detect: fn(&Game) -> Result<Assets, String>,
}

pub const ALL: &[AssetEngine] = &[AssetEngine {
    feature: Feature::Quantum,
    classes: quantum::MANAGERS,
    detect: quantum::detect,
}];

/// The engines whose feature is on.
pub fn enabled(f: Features) -> Vec<&'static AssetEngine> {
    ALL.iter().filter(|e| f.has(e.feature)).collect()
}

/// The first engine that recognises the game.
pub fn detect(engines: &[&'static AssetEngine], g: &Game) -> Result<Assets, String> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_point_as_decimal() {
        for (raw, want) in [
            (65536, "1"),
            (98304, "1.5"),
            (-32768, "-0.5"),
            (0, "0"),
            (1, "0.00002"),
            (100 * 65536 + 6554, "100.1"),
            // Past 2^53, where a double would round it.
            ((1 << 60) + 1, "17592186044416.00002"),
        ] {
            assert_eq!(fixed_text(raw, 16), want, "{raw}");
        }
    }

    fn asset(id: i64, name: &str, kinds: &[&str]) -> Asset {
        Asset {
            id,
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
    fn table_by_name_kind_and_id() {
        let t = AssetTable::new(vec![
            asset(7, "Sword", &["ClassicWeaponData", "WeaponData"]),
            asset(-3, "Midas", &["ClassicBoonData", "BoonData"]),
            asset(9, "Unloaded", &[]),
            asset(4, "Twin", &[]),
            asset(5, "twin", &[]),
        ]);
        assert_eq!(t.get(-3).map(|a| a.name.as_str()), Some("Midas"));
        let names = |k: &str| t.list(k).iter().map(|a| a.name.clone()).collect::<Vec<_>>();
        assert_eq!(names("WeaponData"), ["Sword"]);
        assert_eq!(names("").len(), 5);
        assert_eq!(names("")[0], "Midas", "by name");
        assert_eq!(t.find("-3"), Ok(-3));
        assert_eq!(t.find("SWORD"), Ok(7));
        assert_eq!(t.slot(7), Some((0x1007, 0)));
        assert!(t.find("Twin").unwrap_err().contains("2 assets"));
        assert!(t.find("Nope").is_err());
        assert!(t.find("8").is_err());
        assert_eq!(
            serde_json::to_value(t.get(-3).unwrap()).unwrap()["id"],
            "-3",
            "ids are sent as text"
        );
    }
}
