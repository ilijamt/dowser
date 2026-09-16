//! Feature `unity`: the classes of an IL2CPP game (`il2cpp.rs`), by name.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::{Engine, Error, Result, fmt_addr};
use crate::il2cpp::{Change, ClassName, Dict, Il2cpp, Shape};
use crate::location::{Location, NamePath, Names};
use crate::maps::RegionFilter;
use crate::memory::{Memory, Paused};
use crate::modules::Modules;
use crate::scan::{self, Ctx, Progress};

mod browse;
mod instances;
pub use browse::{BrowseEdit, ListAction, ListEdit};
pub use instances::MAX_INSTANCES;

/// Found once per attach: detection reads `GameAssembly.dll`'s (or `.so`'s) data and every
/// class name.
pub struct Unity {
    pid: i32,
    il: Il2cpp,
    names: Vec<ClassName>,
    /// Table index by full name, and by bare name when only one class has it.
    by_full: HashMap<String, usize>,
    by_name: HashMap<String, Option<usize>>,
    /// The asset engine (`engines`), detected on first use; its error otherwise.
    assets: Mutex<Option<std::result::Result<Arc<dyn crate::engines::Assets>, String>>>,
}

impl Unity {
    fn new(pid: i32, il: Il2cpp, mem: &dyn Memory, quantum: bool) -> Self {
        let names: Vec<ClassName> = (0..il.count)
            .map(|i| {
                il.name(mem, i).unwrap_or(ClassName {
                    namespace: String::new(),
                    name: "?".into(),
                })
            })
            .collect();
        let mut by_full = HashMap::new();
        let mut by_name: HashMap<String, Option<usize>> = HashMap::new();
        for (i, n) in names.iter().enumerate() {
            by_full.entry(n.full()).or_insert(i);
            by_name
                .entry(n.name.clone())
                .and_modify(|e| *e = None)
                .or_insert(Some(i));
        }
        if quantum && let Some(c) = crate::engines::quantum::components::detect(&names) {
            il.set_ext(Arc::new(c));
        }
        Self {
            pid,
            il,
            names,
            by_full,
            by_name,
            assets: Mutex::new(None),
        }
    }

    /// A class's table index: by `Namespace.Name`, or a bare name only one class has.
    fn class_index(&self, name: &str) -> Option<usize> {
        self.by_full
            .get(name)
            .copied()
            .or_else(|| self.by_name.get(name).copied().flatten())
    }
}

/// How long a failed detection is remembered before trying again (the game may not have
/// loaded its metadata yet).
const RETRY: Duration = Duration::from_secs(5);

enum CellState {
    Empty,
    Found(Arc<Unity>),
    Failed(String, Instant),
}

/// The attached process's IL2CPP data, detected on first use by the Unity routes or a
/// named location.
pub struct UnityCell {
    pid: i32,
    /// Photon Quantum's component steps in named paths (feature `quantum`).
    quantum: bool,
    state: Mutex<CellState>,
}

impl std::fmt::Debug for UnityCell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "UnityCell({})", self.pid)
    }
}

impl UnityCell {
    pub(super) fn new(pid: i32, quantum: bool) -> Self {
        Self {
            pid,
            quantum,
            state: Mutex::new(CellState::Empty),
        }
    }

    fn get(&self, mem: &dyn Memory, mods: &Modules) -> std::result::Result<Arc<Unity>, String> {
        let mut st = self.state.lock().unwrap();
        match &*st {
            CellState::Found(u) => return Ok(u.clone()),
            CellState::Failed(e, at) if at.elapsed() < RETRY => return Err(e.clone()),
            _ => {}
        }
        let found = (|| {
            let ga = mods
                .game_assembly()
                .ok_or("not a Unity IL2CPP game (no GameAssembly.dll or GameAssembly.so)")?;
            let regions = mem
                .regions()
                .map_err(|e| format!("reading the memory map: {e}"))?;
            let il = Il2cpp::detect(mem, &regions, ga)?;
            Ok::<_, String>(Arc::new(Unity::new(self.pid, il, mem, self.quantum)))
        })();
        *st = match &found {
            Ok(u) => CellState::Found(u.clone()),
            Err(e) => CellState::Failed(e.clone(), Instant::now()),
        };
        found
    }
}

impl UnityCell {
    /// The IL2CPP data when already found; never detects, never waits.
    pub(super) fn detected(&self) -> Option<Arc<Unity>> {
        match &*self.state.try_lock().ok()? {
            CellState::Found(u) => Some(u.clone()),
            _ => None,
        }
    }
}

impl Unity {
    /// The class of the object at `a` (its header word names it), or the class `a` is
    /// (`true`), as `Namespace.Name`.
    pub(super) fn class_near(&self, mem: &dyn Memory, a: u64) -> Option<(String, bool)> {
        if let Some(n) = self.il.class_full_name(mem, a) {
            return Some((n, true));
        }
        let k = crate::location::read_ptr(mem, a, 8)?;
        Some((self.il.class_full_name(mem, k)?, false))
    }
}

impl Names for UnityCell {
    fn resolve(&self, mem: &dyn Memory, modules: &Modules, path: &NamePath) -> Option<u64> {
        let u = self.get(mem, modules).ok()?;
        u.il.walk_with(mem, path, |c| u.class_index(c), &|key| u.asset_slot(key))
            .map(|s| s.addr)
    }
}

impl Unity {
    /// The asset engine, once detected; never waits for a detection in progress.
    fn detected_assets(&self) -> Option<Arc<dyn crate::engines::Assets>> {
        self.assets
            .try_lock()
            .ok()?
            .as_ref()?
            .as_ref()
            .ok()
            .cloned()
    }

    /// Where a path `@key` starts: the slot holding the asset's object.
    fn asset_slot(&self, key: &str) -> Option<crate::il2cpp::Slot> {
        let a = self.detected_assets()?;
        let (addr, ty) = a.slot(crate::engines::find(&*a, key).ok()?)?;
        Some(crate::il2cpp::Slot {
            addr,
            ty,
            ..Default::default()
        })
    }
}

/// Whether a location starts at an engine asset (`@name`), also through a variable.
pub(super) fn uses_asset(loc: &Location, vars: &crate::location::Vars) -> bool {
    matches!(&loc.base, crate::location::Base::Named(p)
        if p.joined(vars).is_some_and(|p| matches!(p.root, crate::location::Root::Asset(_))))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnityInfo {
    pub version: u32,
    /// Type definitions.
    pub classes: usize,
    /// Classes the game has set up so far.
    pub loaded: usize,
    /// `windows` (GameAssembly.dll, under Proton) or `linux` (GameAssembly.so).
    pub platform: &'static str,
    /// The register holding a method's first argument (`this`) as it starts.
    pub first_arg: &'static str,
}

#[derive(Serialize)]
pub struct ClassItem {
    pub index: usize,
    pub namespace: String,
    pub name: String,
    /// The `Il2CppClass`; null while the game has not used the class yet.
    pub address: Option<String>,
}

#[derive(Serialize)]
pub struct ClassPage {
    pub total: usize,
    pub items: Vec<ClassItem>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldItem {
    pub name: String,
    pub r#type: String,
    /// dowser's type for an address list entry, when the field maps onto one.
    pub value_type: Option<&'static str>,
    /// Hex; from the object's start, or from the static storage.
    pub offset: String,
    pub r#static: bool,
    /// A `const`: no storage.
    pub literal: bool,
    /// A static field's address.
    pub address: Option<String>,
}

#[derive(Serialize)]
pub struct MethodItem {
    pub name: String,
    pub address: Option<String>,
    /// `module+offset` of the code.
    pub code: Option<String>,
    pub r#static: bool,
    pub returns: String,
    pub params: u8,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClassView {
    pub index: usize,
    pub namespace: String,
    pub name: String,
    pub address: String,
    pub parent: Option<ClassItem>,
    /// The static fields' storage; null until the class's static constructor ran.
    pub static_fields: Option<String>,
    pub fields: Vec<FieldItem>,
    pub methods: Vec<MethodItem>,
}

/// The attached process's memory, its IL2CPP data and its modules.
type Found = (Arc<dyn Memory>, Arc<Unity>, Arc<Modules>);

impl Engine {
    /// The game's IL2CPP data, found on first use after an attach.
    fn unity(&self) -> Result<Found> {
        let (mem, cell, mods) = {
            let mut st = self.lock();
            let t = st.target_mut()?;
            let mods = t
                .modules(std::iter::once(crate::modules::GAME_ASSEMBLY))
                .clone();
            let cell = t
                .unity
                .clone()
                .ok_or_else(|| Error::BadRequest("the unity feature is off".into()))?;
            (t.mem.clone(), cell, mods)
        };
        // Without the engine lock: the first time it reads megabytes of the game's data.
        let u = cell.get(&*mem, &mods).map_err(Error::BadRequest)?;
        Ok((mem, u, mods))
    }

    pub fn unity_info(&self) -> Result<UnityInfo> {
        let (mem, u, _) = self.unity()?;
        Ok(UnityInfo {
            version: u.il.version,
            classes: u.il.count,
            loaded: u.il.entries(&*mem).iter().filter(|&&k| k != 0).count(),
            platform: match u.il.format {
                crate::modules::Format::Pe => "windows",
                crate::modules::Format::Elf => "linux",
            },
            first_arg: crate::il2cpp::first_arg(u.il.format),
        })
    }

    /// Classes whose full name contains `q` (any case), by name; only loaded ones unless
    /// `all`.
    pub fn unity_classes(
        &self,
        q: &str,
        all: bool,
        offset: usize,
        limit: usize,
    ) -> Result<ClassPage> {
        let (mem, u, _) = self.unity()?;
        let entries = u.il.entries(&*mem);
        let q = q.to_lowercase();
        let mut hits: Vec<(String, usize)> = u
            .names
            .iter()
            .enumerate()
            .filter(|&(i, _)| all || entries.get(i).is_some_and(|&k| k != 0))
            .map(|(i, n)| (n.full(), i))
            .filter(|(full, _)| full.to_lowercase().contains(&q))
            .collect();
        hits.sort();
        let total = hits.len();
        let items = hits
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(|(_, i)| item(&u, &entries, i))
            .collect();
        Ok(ClassPage { total, items })
    }

    pub fn unity_class(&self, index: usize) -> Result<ClassView> {
        let (mem, u, mods) = self.unity()?;
        if index >= u.il.count {
            return Err(Error::BadRequest(format!("no class {index}")));
        }
        let c = u.il.class(&*mem, index).ok_or_else(|| {
            Error::BadRequest(format!(
                "{} is not loaded yet: the game has not used it",
                u.names[index].full()
            ))
        })?;
        let entries = u.il.entries(&*mem);
        Ok(ClassView {
            index,
            namespace: c.name.namespace,
            name: c.name.name,
            address: fmt_addr(c.address),
            parent: c.parent.map(|(i, _)| item(&u, &entries, i)),
            static_fields: (c.static_fields != 0).then(|| fmt_addr(c.static_fields)),
            fields: c
                .fields
                .into_iter()
                .map(|f| FieldItem {
                    name: f.name,
                    r#type: f.type_name,
                    value_type: f.value_type,
                    offset: if f.offset < 0 {
                        format!("-0x{:x}", f.offset.unsigned_abs())
                    } else {
                        format!("0x{:x}", f.offset)
                    },
                    r#static: f.is_static,
                    literal: f.literal,
                    address: f.address.map(fmt_addr),
                })
                .collect(),
            methods: c
                .methods
                .into_iter()
                .map(|m| MethodItem {
                    address: (m.address != 0).then(|| fmt_addr(m.address)),
                    code: (m.address != 0)
                        .then(|| mods.static_name(m.address))
                        .flatten(),
                    name: m.name,
                    r#static: m.is_static,
                    returns: m.returns,
                    params: m.params,
                })
                .collect(),
        })
    }
}

fn item(u: &Unity, entries: &[u64], i: usize) -> ClassItem {
    let n = &u.names[i];
    ClassItem {
        index: i,
        namespace: n.namespace.clone(),
        name: n.name.clone(),
        address: entries.get(i).filter(|&&k| k != 0).map(|&k| fmt_addr(k)),
    }
}

#[derive(Serialize)]
pub struct PartView {
    pub name: String,
    pub r#type: crate::value::ValueType,
    /// An enum's named values.
    pub choices: Vec<Choice>,
}

#[derive(Serialize)]
pub struct Choice {
    pub name: String,
    pub value: String,
}

#[derive(Serialize)]
pub struct ShapeView {
    pub name: String,
    /// Empty when the type is not made of numbers: shown only.
    pub parts: Vec<PartView>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DictEntry {
    pub index: usize,
    /// Each part as a number.
    pub key: Vec<String>,
    pub text: String,
    /// The asset a key that is an asset id names (its title, else its name), from the
    /// asset engine.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset: Option<String>,
    /// One number, when the value is one.
    pub value: Option<String>,
    pub value_text: String,
    /// From `at` to this entry's value, for an address list entry.
    pub offsets: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DictView {
    pub address: String,
    pub name: String,
    pub count: usize,
    pub capacity: usize,
    /// Removed entries still in the array; adding and removing need 0.
    pub free: i32,
    pub key: ShapeView,
    pub value: ShapeView,
    /// The entries that match the filter.
    pub total: usize,
    /// One page of them (all without a limit), each with its index among all entries.
    pub entries: Vec<DictEntry>,
    /// The names of the key's enum (its first part with names) that no entry has, the
    /// other parts 0, that match the filter.
    pub missing: Vec<Choice>,
}

/// Which entries `GET /api/unity/dict` lists.
#[derive(Default)]
pub struct DictPage {
    pub offset: usize,
    pub limit: Option<usize>,
    /// Kept when the key, its asset's name or the value contains it, case ignored.
    pub q: String,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum DictAction {
    Set,
    Add,
    Remove,
}

#[derive(Deserialize)]
pub struct DictEdit {
    pub at: String,
    pub action: DictAction,
    pub key: Vec<String>,
    #[serde(default)]
    /// A struct value's parts separated by commas, missing parts 0.
    pub value: Option<String>,
    /// Also every other copy of the dictionary in memory.
    #[serde(default)]
    pub copies: bool,
}

#[derive(Serialize)]
pub struct DictEdited {
    /// Dictionaries written.
    pub changed: usize,
}

fn shape_view(s: &Shape) -> ShapeView {
    ShapeView {
        name: s.name.clone(),
        parts: s
            .parts
            .iter()
            .map(|p| PartView {
                name: p.name.clone(),
                r#type: p.ty,
                choices: p
                    .choices
                    .iter()
                    .map(|(n, v)| Choice {
                        name: n.clone(),
                        value: v.to_string(),
                    })
                    .collect(),
            })
            .collect(),
    }
}

impl Engine {
    /// The dictionary whose reference is stored at `at` (an address list expression).
    fn dict_at(&self, at: &str) -> Result<(Arc<dyn Memory>, Arc<Unity>, Dict)> {
        let (_, u, _) = self.unity()?;
        let loc = Location::parse(at, &[]).map_err(Error::BadRequest)?;
        let (mem, slot, obj) = if matches!(loc.base, crate::location::Base::Named(_)) {
            // A path may start at the dictionary itself (`@0x...`).
            self.path_target(at)?
        } else {
            let (mem, slot, _) = self.lock().resolve_expr(&loc)?;
            let obj = crate::il2cpp::read_ptr(&*mem, slot);
            (mem, slot, obj)
        };
        let obj = obj
            .filter(|&p| p != 0)
            .ok_or_else(|| Error::BadRequest(format!("no object at {}", fmt_addr(slot))))?;
        let d = u.il.dict(&*mem, obj).map_err(Error::BadRequest)?;
        Ok((mem, u, d))
    }

    pub fn unity_dict(&self, at: &str, page: &DictPage) -> Result<DictView> {
        let (mem, u, d) = self.dict_at(at)?;
        let entries = d.entries(&*mem).map_err(Error::BadRequest)?;
        let one = d.value.parts.len() == 1;
        // A key of one number whose type the asset engine takes for an asset id.
        let assets = (d.key.parts.len() == 1)
            .then(|| self.assets(&*mem, &u).ok())
            .flatten()
            .filter(|a| a.reference(&d.key.name).is_some());
        let asset = |key: &[u8]| {
            let a = assets.as_ref()?;
            let id: i64 = d.key.numbers(key).first()?.parse().ok()?;
            a.get(id)
                .map(|x| x.title.clone().unwrap_or_else(|| x.name.clone()))
        };
        let q = page.q.trim().to_lowercase();
        let has = |s: &str| s.to_lowercase().contains(&q);
        // Asset names are looked up for the filter only when there is one, else per page.
        let matching: Vec<usize> = (0..entries.len())
            .filter(|&i| {
                let e = &entries[i];
                q.is_empty()
                    || has(&d.key.text(&e.key))
                    || has(&d.value.text(&e.value))
                    || asset(&e.key).is_some_and(|a| has(&a))
            })
            .collect();
        let limit = page.limit.unwrap_or(usize::MAX);
        let named = d.key.parts.iter().position(|p| !p.choices.is_empty());
        let missing = named.map_or_else(Vec::new, |i| {
            let have: std::collections::HashSet<String> = entries
                .iter()
                .map(|e| d.key.numbers(&e.key))
                .filter(|k| k.iter().enumerate().all(|(j, x)| j == i || x == "0"))
                .map(|mut k| k.swap_remove(i))
                .collect();
            d.key.parts[i]
                .choices
                .iter()
                .map(|(n, v)| (n, v.to_string()))
                .filter(|(n, v)| !have.contains(v) && (q.is_empty() || has(n) || has(v)))
                .map(|(n, v)| Choice {
                    name: n.clone(),
                    value: v,
                })
                .collect()
        });
        Ok(DictView {
            address: fmt_addr(d.address),
            name: d.name.clone(),
            count: d.count,
            capacity: d.capacity,
            free: d.free_count,
            key: shape_view(&d.key),
            value: shape_view(&d.value),
            total: matching.len(),
            entries: matching
                .iter()
                .skip(page.offset)
                .take(limit)
                .map(|&i| {
                    let e = &entries[i];
                    DictEntry {
                        index: i,
                        key: d.key.numbers(&e.key),
                        text: d.key.text(&e.key),
                        asset: asset(&e.key),
                        value: one.then(|| d.value.numbers(&e.value).remove(0)),
                        value_text: d.value.text(&e.value),
                        offsets: vec![
                            format!("0x{:x}", d.entries_field),
                            format!("0x{:x}", d.value_at(i) - d.array),
                        ],
                    }
                })
                .collect(),
            missing,
        })
    }

    /// Every 8-byte-aligned place in writable memory holding `value`, in address order.
    fn find_u64(&self, mem: &dyn Memory, value: u64) -> Result<Vec<u64>> {
        let regions = mem
            .regions()
            .map_err(|e| Error::BadRequest(format!("reading the memory map: {e}")))?;
        let chunks = scan::chunks(&regions, &RegionFilter::default(), 8, (0, u64::MAX));
        let progress = Progress::default();
        let ctx = Ctx {
            mem,
            pool: &self.pool,
            progress: &progress,
            budget: u64::MAX,
        };
        let want = value.to_le_bytes();
        let found = scan::walk_chunks(
            &ctx,
            &chunks,
            || (),
            |_, c, data| {
                let hits: Vec<u64> = data[..c.owned.min(data.len())]
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .enumerate()
                    .filter(|(_, w)| **w == want)
                    .map(|(i, _)| c.base + 8 * i as u64)
                    .collect();
                (hits, 0)
            },
        )
        .map_err(|_| Error::BadRequest("the search stopped".into()))?;
        Ok(found.into_iter().flatten().collect())
    }

    /// Other objects of `d`'s class holding the same keys: copies the game keeps of it.
    fn dict_copies(&self, mem: &dyn Memory, u: &Unity, d: &Dict) -> Result<Vec<u64>> {
        let keys = d.key_set(&d.entries(mem).map_err(Error::BadRequest)?);
        let found = self.find_u64(mem, d.klass)?;
        let mut out: Vec<u64> = found
            .into_iter()
            .filter(|&a| a != d.address)
            .filter(|&a| {
                u.il.dict(mem, a)
                    .ok()
                    .and_then(|c| Some(c.key_set(&c.entries(mem).ok()?)))
                    .is_some_and(|k| k == keys)
            })
            .collect();
        out.insert(0, d.address);
        Ok(out)
    }

    /// Changes the dictionary at `at` (and its copies): every one is planned first, then
    /// written with the game paused, so a copy that cannot take the change changes nothing.
    pub fn unity_dict_edit(&self, e: &DictEdit) -> Result<DictEdited> {
        let (mem, u, d) = self.dict_at(&e.at)?;
        let value = e.value.as_deref().unwrap_or("");
        let change = match e.action {
            DictAction::Set => Change::Set { key: &e.key, value },
            DictAction::Add => Change::Add { key: &e.key, value },
            DictAction::Remove => Change::Remove { key: &e.key },
        };
        if !matches!(e.action, DictAction::Remove) && e.value.is_none() {
            return Err(Error::BadRequest("give a value".into()));
        }
        self.lock().idle()?;
        let targets = if e.copies {
            self.dict_copies(&*mem, &u, &d)?
        } else {
            vec![d.address]
        };
        let st = self.lock();
        st.idle()?;
        let t = st.target()?;
        if t.pid != u.pid {
            return Err(Error::Conflict("the process changed".into()));
        }
        let _paused = if t.paused {
            None
        } else {
            Some(
                Paused::new(&*mem)
                    .map_err(|e| Error::BadRequest(format!("pausing {}: {e}", t.name)))?,
            )
        };
        // Read again with the game stopped: it may have changed them meanwhile.
        let mut plans = Vec::new();
        for &a in &targets {
            let c = u.il.dict(&*mem, a).map_err(Error::BadRequest)?;
            let entries = c.entries(&*mem).map_err(Error::BadRequest)?;
            let w = c.plan(&entries, &change).map_err(|m| {
                Error::BadRequest(if a == d.address {
                    m
                } else {
                    format!("the copy at {}: {m}", fmt_addr(a))
                })
            })?;
            plans.push(w);
        }
        for (a, b) in plans.iter().flatten() {
            mem.write_at(*a, b)
                .map_err(|e| Error::BadRequest(format!("writing {}: {e}", fmt_addr(*a))))?;
        }
        Ok(DictEdited {
            changed: plans.len(),
        })
    }
}

/// Pointers to an object looked at, and owners returned.
const MAX_HITS: usize = 2000;
const MAX_OWNERS: usize = 100;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnerView {
    /// `static`, `field` or `element`.
    pub kind: &'static str,
    pub class: String,
    /// The holder: an object or array; none for a static field.
    pub object: Option<String>,
    /// The path step from the holder to the object.
    pub step: String,
    /// For a static field: the path that starts there (`Class::field`).
    pub path: Option<String>,
}

/// A field name as a path step: `<Game>k__BackingField` reads `Game`.
fn step_name(field: &str) -> String {
    field
        .strip_prefix('<')
        .and_then(|r| r.strip_suffix(">k__BackingField"))
        .unwrap_or(field)
        .to_string()
}

impl Engine {
    /// What holds a pointer to the object at `address`: static fields, array elements and
    /// object fields, statics first.
    pub fn unity_owners(&self, address: &str) -> Result<Vec<OwnerView>> {
        use crate::il2cpp::Owner;
        let obj = super::parse_addr(address)?;
        let (mem, u, _) = self.unity()?;
        let mem = &*mem;
        self.lock().idle()?;
        let hits = self.find_u64(mem, obj)?;
        let statics = u.il.static_ranges(mem);
        let full = |k: u64| {
            u.il.class_name_at(mem, k)
                .map(|(ns, n)| {
                    if ns.is_empty() {
                        n
                    } else {
                        format!("{ns}.{n}")
                    }
                })
                .unwrap_or_else(|| "?".into())
        };
        let mut out: Vec<OwnerView> = Vec::new();
        for h in hits.into_iter().take(MAX_HITS) {
            let Some(o) = u.il.owner_of(mem, h, &statics) else {
                continue;
            };
            let view = match o {
                Owner::Static { class, field } => {
                    let name = full(class);
                    // Only a class the path syntax can name (one in the table).
                    let path = u
                        .class_index(&name)
                        .and_then(|i| u.il.class_ptr(mem, i))
                        .filter(|&k| k == class)
                        .map(|_| format!("{name}::{}", step_name(&field)));
                    OwnerView {
                        kind: "static",
                        class: name,
                        object: None,
                        step: format!(".{}", step_name(&field)),
                        path,
                    }
                }
                Owner::Field {
                    object,
                    class,
                    field,
                } => OwnerView {
                    kind: "field",
                    class: full(class),
                    object: Some(fmt_addr(object)),
                    step: format!(".{}", step_name(&field)),
                    path: None,
                },
                Owner::Element {
                    array,
                    class,
                    index,
                } => OwnerView {
                    kind: "element",
                    class: full(class),
                    object: Some(fmt_addr(array)),
                    step: format!("[{index}]"),
                    path: None,
                },
            };
            if !out
                .iter()
                .any(|x| x.object == view.object && x.step == view.step && x.class == view.class)
            {
                out.push(view);
            }
            if out.len() >= MAX_OWNERS {
                break;
            }
        }
        out.sort_by_key(|o| match o.kind {
            "static" => 0,
            "field" => 1,
            _ => 2,
        });
        Ok(out)
    }
}
