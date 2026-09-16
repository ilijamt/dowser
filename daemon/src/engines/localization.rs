//! Unity's Localization package (`UnityEngine.Localization`), which many Unity games use for
//! their text: string tables of one language each, whose keys live in a shared table
//! (`BOOST_DMG_NAME` → "Damage"). Read from the game's memory, by field names only, so any
//! game using the package works. Assets have no link to their text that can be read in
//! general; an asset is matched to a `<NAME>_NAME` key spelled like it (`BoostDmg` ↔
//! `BOOST_DMG_NAME`), and its `<NAME>_DESC` key gives its text.

use std::collections::HashMap;

use super::{Asset, Game, dotnet_string};
use crate::il2cpp::{Il2cpp, read_ptr};
use crate::memory::Memory;

const STRING_TABLE: &str = "UnityEngine.Localization.Tables.StringTable";
const LOCALE: &str = "UnityEngine.Localization.LocaleIdentifier";
/// Larger tables are not text tables.
const MAX_ENTRIES: u64 = 1 << 20;

/// One language's text, by key, from every loaded string table.
pub struct Strings {
    pub locale: String,
    /// By key, lower case.
    text: HashMap<String, String>,
    /// `_name` keys by their base, normalised (`boostdmg` from `BOOST_DMG_NAME`): the base
    /// as written.
    names: HashMap<String, String>,
}

/// Lower-case letters and digits only, so `Boost_Dmg`, `BoostDmg` and `BOOST_DMG` agree.
fn norm(s: &str) -> String {
    s.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Rich text tags (`<b>`, `<color=...>`) out, smart-string placeholders
/// (`{Asset.Value0}`) as X: the game fills them in from data the text does not hold.
pub fn plain(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth = (0, 0);
    for c in s.chars() {
        match c {
            '<' => depth.0 += 1,
            '>' if depth.0 > 0 => depth.0 -= 1,
            '{' => {
                if depth.1 == 0 && depth.0 == 0 {
                    out.push('X');
                }
                depth.1 += 1;
            }
            '}' if depth.1 > 0 => depth.1 -= 1,
            _ if depth == (0, 0) => out.push(c),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl Strings {
    pub fn new(locale: String, entries: impl IntoIterator<Item = (String, String)>) -> Self {
        let mut text = HashMap::new();
        let mut names = HashMap::new();
        for (k, v) in entries {
            let lower = k.to_ascii_lowercase();
            if let Some(base) = lower.strip_suffix("_name") {
                names.entry(norm(base)).or_insert_with(|| base.to_string());
            }
            text.entry(lower).or_insert(v);
        }
        Self {
            locale,
            text,
            names,
        }
    }

    pub fn len(&self) -> usize {
        self.text.len()
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// The display name and description of an asset, when a key is spelled like it: its
    /// name, without leading underscores, and without a trailing word its kind ends in
    /// (`_BoomerangWeapon` of kind `WeaponData` ↔ `BOOMERANG_NAME`).
    pub fn label(&self, a: &Asset) -> Option<(String, Option<String>)> {
        let name = a.name.trim_start_matches('_');
        let mut tries = vec![norm(name)];
        for k in &a.kinds {
            let k = k.strip_suffix("Data").unwrap_or(k);
            let word = k
                .char_indices()
                .rev()
                .find(|(_, c)| c.is_ascii_uppercase())
                .map_or(k, |(i, _)| &k[i..]);
            for suffix in [k, word] {
                if let Some(rest) = name.strip_suffix(suffix).filter(|r| !r.is_empty()) {
                    tries.push(norm(rest));
                }
            }
        }
        let base = tries.iter().find_map(|t| self.names.get(t))?;
        let title = plain(self.text.get(&format!("{base}_name"))?);
        let text = ["_desc", "_description"]
            .iter()
            .find_map(|s| self.text.get(&format!("{base}{s}")))
            .map(|t| plain(t))
            .filter(|t| !t.is_empty());
        (!title.is_empty()).then_some((title, text))
    }
}

fn field(il: &Il2cpp, mem: &dyn Memory, k: u64, name: &str) -> Result<u64, String> {
    il.field_of(mem, k, name)
        .map(|f| f.offset as u64)
        .ok_or_else(|| format!("no field {name}"))
}

/// The elements of a `List<T>` of references.
fn list(il: &Il2cpp, mem: &dyn Memory, obj: u64) -> Vec<u64> {
    let Some(p) = il.list_parts(mem, obj).filter(|p| p.count <= MAX_ENTRIES) else {
        return Vec::new();
    };
    (0..p.count)
        .filter_map(|i| read_ptr(mem, p.at(i)).filter(|&e| e != 0))
        .collect()
}

/// Every loaded string table, in English when the game has it loaded, else in the language
/// with the most text.
pub fn read(g: &Game) -> Result<Strings, String> {
    let (mem, il) = (g.mem, g.il);
    let k = (g.class)(STRING_TABLE)
        .and_then(|i| il.class_ptr(mem, i))
        .ok_or("the game does not use Unity's Localization package")?;
    let shared_at = field(il, mem, k, "m_SharedData")?;
    let data_at = field(il, mem, k, "m_TableData")?;
    let locale_at = field(il, mem, k, "m_LocaleId")?;
    // The locale is a struct stored in the table: its code's offset less the object header.
    let code_at = (g.class)(LOCALE)
        .and_then(|i| il.class_ptr(mem, i))
        .and_then(|l| il.field_of(mem, l, "m_Code"))
        .map_or(0, |f| (f.offset as u64).saturating_sub(0x10));
    let mut by_locale: HashMap<String, Vec<(String, String)>> = HashMap::new();
    // Two fields of an entry object, by name (offsets cached by `field_of`).
    let pair = |e: u64, a: &str, b: &str| {
        let k = read_ptr(mem, e)?;
        Some((
            e + il.field_of(mem, k, a)?.offset as u64,
            e + il.field_of(mem, k, b)?.offset as u64,
        ))
    };
    let id_at = |at: u64| {
        let mut b = [0u8; 8];
        (mem.read_at(at, &mut b) == 8).then(|| i64::from_le_bytes(b))
    };
    for obj in (g.find)(k) {
        if read_ptr(mem, obj) != Some(k) {
            continue;
        }
        let Some(shared) = read_ptr(mem, obj + shared_at).filter(|&s| s != 0) else {
            continue;
        };
        let Some(code) =
            read_ptr(mem, obj + locale_at + code_at).and_then(|p| dotnet_string(mem, p))
        else {
            continue;
        };
        // Keys: the shared table's entries (m_Id, m_Key).
        let Some(entries_at) = read_ptr(mem, shared)
            .and_then(|sk| il.field_of(mem, sk, "m_Entries"))
            .map(|f| f.offset as u64)
        else {
            continue;
        };
        let mut keys = HashMap::new();
        for e in read_ptr(mem, shared + entries_at).map_or(Vec::new(), |l| list(il, mem, l)) {
            if let Some((i, n)) = pair(e, "m_Id", "m_Key")
                && let (Some(id), Some(key)) = (
                    id_at(i),
                    read_ptr(mem, n).and_then(|p| dotnet_string(mem, p)),
                )
            {
                keys.insert(id, key);
            }
        }
        // Text: the table's entries (m_Id, m_Localized).
        let out = by_locale.entry(code).or_default();
        for e in read_ptr(mem, obj + data_at).map_or(Vec::new(), |l| list(il, mem, l)) {
            if let Some((i, t)) = pair(e, "m_Id", "m_Localized")
                && let (Some(key), Some(text)) = (
                    id_at(i).and_then(|id| keys.get(&id)),
                    read_ptr(mem, t).and_then(|p| dotnet_string(mem, p)),
                )
            {
                out.push((key.clone(), text));
            }
        }
    }
    let locale = by_locale
        .keys()
        .find(|c| *c == "en" || c.starts_with("en-"))
        .cloned()
        .or_else(|| {
            by_locale
                .iter()
                .max_by_key(|(_, v)| v.len())
                .map(|(c, _)| c.clone())
        })
        .ok_or("no string tables are loaded")?;
    let entries = by_locale.remove(&locale).unwrap_or_default();
    Ok(Strings::new(locale, entries))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(name: &str, kinds: &[&str]) -> Asset {
        Asset {
            id: "1".into(),
            name: name.into(),
            path: String::new(),
            class: String::new(),
            kinds: kinds.iter().map(|k| k.to_string()).collect(),
            title: None,
            text: None,
            slot: None,
        }
    }

    fn read_game(tables: &[(&str, &[(i64, &str)])], decoy: bool) -> Result<Strings, String> {
        use crate::il2cpp::fake_loc;
        let keys = [
            (1, "BOOST_DMG_NAME"),
            (2, "BOOST_DMG_DESC"),
            (3, "SWORD_NAME"),
        ];
        let (mem, ga, mut objs) = fake_loc::game(&keys, tables);
        let il = Il2cpp::detect(&mem, &mem.regions().unwrap(), &ga).unwrap();
        if decoy {
            // A word that only looks like a table: its first table's address, read as data.
            objs.push(objs[0] + 0x10);
        }
        let find = |_| objs.clone();
        read(&Game {
            mem: &mem,
            il: &il,
            class: &fake_loc::class,
            find: &find,
        })
    }

    #[test]
    fn reads_string_tables() {
        let en: &[(i64, &str)] = &[(1, "Damage"), (2, "<b>+{0}%</b> damage")];
        let de: &[(i64, &str)] = &[(1, "Schaden"), (2, "+{0}% Schaden"), (3, "Schwert")];
        // English wins over a language with more text; decoys are skipped.
        let s = read_game(&[("de", de), ("en", en)], true).unwrap();
        assert_eq!((s.locale.as_str(), s.len()), ("en", 2));
        assert_eq!(
            s.label(&asset("BoostDmg", &[])),
            Some(("Damage".into(), Some("+X% damage".into())))
        );
        assert_eq!(s.label(&asset("Sword", &[])), None);
        // Without English: the language with the most text.
        let fr: &[(i64, &str)] = &[(3, "Épée")];
        let s = read_game(&[("fr", fr), ("de", de)], false).unwrap();
        assert_eq!(s.locale, "de");
        assert_eq!(
            s.label(&asset("_SwordWeapon", &["WeaponData"]))
                .map(|l| l.0),
            Some("Schwert".into())
        );
        assert!(read_game(&[], false).is_err(), "no tables loaded");
    }

    #[test]
    fn labels_by_spelling() {
        let s = Strings::new(
            "en".into(),
            [
                ("BOOST_DMG_NAME", "Damage"),
                (
                    "BOOST_DMG_DESC",
                    "<b><color=green>+{Asset.Value0}%</color></b> damage.",
                ),
                ("BOOMERANG_NAME", "Boomerang"),
                ("SuperKick_Name", "Super Kick"),
            ]
            .map(|(k, v)| (k.to_string(), v.to_string())),
        );
        let l = |n: &str, k: &[&str]| s.label(&asset(n, k));
        assert_eq!(
            l("BoostDmg", &["BoonData"]),
            Some(("Damage".into(), Some("+X% damage.".into())))
        );
        assert_eq!(
            l("_BoomerangWeapon", &["BowWeaponData", "WeaponData"]),
            Some(("Boomerang".into(), None))
        );
        assert_eq!(l("SuperKick", &[]).map(|x| x.0), Some("Super Kick".into()));
        assert_eq!(l("Unknown", &[]), None);
    }

    #[test]
    fn plain_text() {
        assert_eq!(
            plain("<tooltip=a>Hits</tooltip>  deal {x}  more"),
            "Hits deal X more"
        );
    }
}
