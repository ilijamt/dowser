//! Feature `unity`: the classes of an IL2CPP game (`il2cpp.rs`), by name.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::{Engine, Error, Page, Result, fmt_addr};
use crate::il2cpp::{Change, ClassName, Dict, Il2cpp, Shape, step_name};
use crate::location::{Location, NamePath, Names};
use crate::memory::Memory;
use crate::modules::Modules;

mod browse;
mod copies;
mod instances;
pub use browse::{
    AssetKinds, AssetPage, BrowseEdit, BrowseView, Copies, Edited, ListAction, ListEdit,
};
pub use instances::{InstancePage, MAX_INSTANCES};

/// Found once per attach: detection reads `GameAssembly.dll`'s (or `.so`'s) data and every
/// class name.
pub struct Unity {
    pid: i32,
    il: Il2cpp,
    names: Vec<ClassName>,
    classes: ClassIndex,
    /// The asset engine (`engines`), detected on first use.
    assets: Mutex<AssetState>,
    /// Recent scans of writable memory (`copies`).
    hits: copies::Hits,
}

impl Unity {
    fn new(pid: i32, il: Il2cpp, mem: &dyn Memory, quantum: bool) -> Self {
        let names = il.names(mem);
        let classes = ClassIndex::new(&names);
        if quantum && let Some(c) = crate::engines::quantum::components::detect(&names) {
            il.set_ext(Arc::new(c));
        }
        Self {
            pid,
            il,
            names,
            classes,
            assets: Mutex::new(AssetState::Empty),
            hits: Default::default(),
        }
    }

    /// The code of method `name` of class `class` (`Namespace.Name`) taking `params` (C#
    /// type names), static or not: None when the game has no such method (or class), an
    /// error while the class is not loaded or the method has no code.
    #[cfg(feature = "debugger")]
    pub(super) fn method_code(
        &self,
        mem: &dyn Memory,
        class: &str,
        name: &str,
        params: &[&str],
        instance: bool,
    ) -> Option<std::result::Result<u64, String>> {
        let Some(index) = *self.classes.by_full.get(class)? else {
            return Some(Err(ClassIndex::ambiguous(class)));
        };
        let Some(c) = self.il.class(mem, index) else {
            return Some(Err(format!(
                "{class} is not loaded yet: the game has not used it"
            )));
        };
        let m = c.methods.iter().find(|m| {
            m.name == name && m.is_static != instance && m.param_types.iter().eq(params)
        })?;
        Some(match m.address {
            0 => Err(format!("{class}.{name} has no compiled code")),
            a => Ok(a),
        })
    }

    /// The image format of `GameAssembly`: the game's calling convention.
    #[cfg(feature = "debugger")]
    pub(super) fn format(&self) -> crate::modules::Format {
        self.il.format
    }

    /// A class's table index: by `Namespace.Name`, or a bare name only one class has.
    fn class_index(&self, name: &str) -> Option<usize> {
        self.classes.find(name).ok()
    }
}

/// Table indexes by full name, and by bare name; None where more than one class has it
/// (nested classes, or the same name in two assemblies).
struct ClassIndex {
    by_full: HashMap<String, Option<usize>>,
    by_name: HashMap<String, Option<usize>>,
}

impl ClassIndex {
    fn new(names: &[ClassName]) -> Self {
        let mut by_full = HashMap::new();
        let mut by_name = HashMap::new();
        let add = |m: &mut HashMap<String, Option<usize>>, k: String, i| {
            m.entry(k).and_modify(|e| *e = None).or_insert(Some(i));
        };
        for (i, n) in names.iter().enumerate() {
            add(&mut by_full, n.full(), i);
            add(&mut by_name, n.name.clone(), i);
        }
        Self { by_full, by_name }
    }

    fn ambiguous(name: &str) -> String {
        format!("{name} is ambiguous: more than one class has that name")
    }

    /// By `Namespace.Name`, or a bare name only one class has.
    fn find(&self, name: &str) -> std::result::Result<usize, String> {
        match self.by_full.get(name).or_else(|| self.by_name.get(name)) {
            Some(Some(i)) => Ok(*i),
            Some(None) => Err(Self::ambiguous(name)),
            None => Err(format!("no class {name:?}")),
        }
    }
}

/// How long a failed detection is remembered before trying again (the game may not have
/// loaded its metadata yet).
const RETRY: Duration = Duration::from_secs(5);

/// The asset engine's detection: like `CellState`, a failure is tried again after `RETRY`.
enum AssetState {
    Empty,
    /// With when the game's text was last looked for and not found (assets loaded before
    /// their string tables get their titles once those appear).
    Found(Arc<crate::engines::Assets>, Option<Instant>),
    Failed(String, Instant),
}

enum CellState {
    Empty,
    Detecting,
    Found(Arc<Unity>),
    Failed(String, Instant),
}

/// The attached process's IL2CPP data, detected on first use by the Unity routes or a
/// named location.
pub struct UnityCell {
    pid: i32,
    /// Photon Quantum's component steps in named paths (feature `quantum`).
    quantum: bool,
    mem: Arc<dyn Memory>,
    /// The state, and a signal when a detection ends.
    state: Arc<(Mutex<CellState>, Condvar)>,
}

impl std::fmt::Debug for UnityCell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "UnityCell({})", self.pid)
    }
}

/// Reads the IL2CPP data of the game whose `GameAssembly` module is `ga`.
fn detect_unity(
    pid: i32,
    quantum: bool,
    mem: &dyn Memory,
    ga: Option<&crate::modules::Module>,
) -> std::result::Result<Arc<Unity>, String> {
    let ga = ga.ok_or("not a Unity IL2CPP game (no GameAssembly.dll or GameAssembly.so)")?;
    let regions = mem
        .regions()
        .map_err(|e| format!("reading the memory map: {e}"))?;
    let il = Il2cpp::detect(mem, &regions, ga)?;
    Ok(Arc::new(Unity::new(pid, il, mem, quantum)))
}

impl UnityCell {
    pub(super) fn new(pid: i32, mem: Arc<dyn Memory>, quantum: bool) -> Self {
        Self {
            pid,
            quantum,
            mem,
            state: Arc::new((Mutex::new(CellState::Empty), Condvar::new())),
        }
    }

    /// Runs a detection and stores its outcome; the state is `Detecting` meanwhile.
    fn run(
        state: &(Mutex<CellState>, Condvar),
        found: impl FnOnce() -> std::result::Result<Arc<Unity>, String>,
    ) -> std::result::Result<Arc<Unity>, String> {
        /// Wakes the waiters however the detection ends, so a panic leaves none waiting.
        struct Done<'a>(&'a (Mutex<CellState>, Condvar));
        impl Drop for Done<'_> {
            fn drop(&mut self) {
                let mut st = self.0.0.lock().unwrap_or_else(|e| e.into_inner());
                if matches!(*st, CellState::Detecting) {
                    *st = CellState::Failed("the detection stopped".into(), Instant::now());
                }
                self.0.1.notify_all();
            }
        }
        let _done = Done(state);
        let found = found();
        *state.0.lock().unwrap() = match &found {
            Ok(u) => CellState::Found(u.clone()),
            Err(e) => CellState::Failed(e.clone(), Instant::now()),
        };
        found
    }

    /// For the Unity routes: detects (again, once the last failure is old enough), or
    /// waits for the detection in progress.
    fn get(&self, mods: &Modules) -> std::result::Result<Arc<Unity>, String> {
        let (lock, done) = &*self.state;
        let mut st = lock.lock().unwrap();
        loop {
            match &*st {
                CellState::Found(u) => return Ok(u.clone()),
                CellState::Failed(e, at) if at.elapsed() < RETRY => return Err(e.clone()),
                CellState::Detecting => st = done.wait(st).unwrap(),
                _ => break,
            }
        }
        *st = CellState::Detecting;
        drop(st);
        Self::run(&self.state, || {
            detect_unity(self.pid, self.quantum, &*self.mem, mods.game_assembly())
        })
    }

    /// For named locations, which the freezer resolves too: the first detection runs
    /// here, a retry after a failure on a thread of its own, and a detection in progress
    /// is never waited for (the location does not resolve meanwhile).
    fn for_names(&self, mods: &Modules) -> Option<Arc<Unity>> {
        let mut st = self.state.0.lock().unwrap();
        match &*st {
            CellState::Found(u) => return Some(u.clone()),
            CellState::Empty => {
                *st = CellState::Detecting;
                drop(st);
                return Self::run(&self.state, || {
                    detect_unity(self.pid, self.quantum, &*self.mem, mods.game_assembly())
                })
                .ok();
            }
            CellState::Failed(_, at) if at.elapsed() >= RETRY => {}
            _ => return None,
        }
        *st = CellState::Detecting;
        drop(st);
        let (pid, quantum, mem) = (self.pid, self.quantum, self.mem.clone());
        let (state, ga) = (self.state.clone(), mods.game_assembly().cloned());
        std::thread::spawn(move || {
            Self::run(&state, || detect_unity(pid, quantum, &*mem, ga.as_ref())).ok();
        });
        None
    }
}

impl UnityCell {
    /// The IL2CPP data when already found; never detects.
    pub(super) fn detected(&self) -> Option<Arc<Unity>> {
        match &*self.state.0.lock().unwrap() {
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
        let k = crate::il2cpp::read_ptr(mem, a)?;
        Some((self.il.class_full_name(mem, k)?, false))
    }
}

impl Names for UnityCell {
    fn resolve(&self, mem: &dyn Memory, modules: &Modules, path: &NamePath) -> Option<u64> {
        let u = self.for_names(modules)?;
        u.il.resolve_path(mem, path, &*u).ok().map(|w| w.slot.addr)
    }
}

impl Unity {
    /// The asset engine, once detected; never waits for a detection in progress.
    fn detected_assets(&self) -> Option<Arc<crate::engines::Assets>> {
        match &*self.assets.try_lock().ok()? {
            AssetState::Found(a, _) => Some(a.clone()),
            _ => None,
        }
    }
}

/// Asset roots only once the asset engine is detected: resolving never waits for it.
impl crate::il2cpp::Roots for Unity {
    fn class_index(&self, name: &str) -> std::result::Result<usize, String> {
        self.classes.find(name)
    }

    fn asset(&self, key: &str) -> std::result::Result<crate::il2cpp::Slot, String> {
        let a = self
            .detected_assets()
            .ok_or("the asset engine is not detected yet")?;
        asset_slot(&a, key)
    }
}

/// Where a path `@key` starts: the slot holding the asset's object.
fn asset_slot(
    a: &crate::engines::Assets,
    key: &str,
) -> std::result::Result<crate::il2cpp::Slot, String> {
    let (addr, ty) = a
        .slot(a.find(key)?)
        .ok_or_else(|| format!("the asset {key} has no object to start at"))?;
    Ok(crate::il2cpp::Slot {
        addr,
        ty,
        ..Default::default()
    })
}

/// Whether a location starts at an engine asset (`@name`), also through a variable.
pub(super) fn uses_asset(loc: &Location, vars: &crate::location::Vars) -> bool {
    matches!(&loc.base, crate::location::Base::Named(p)
        if p.joined(vars).is_some_and(|p| matches!(p.root, crate::location::Root::Asset(_))))
}

#[derive(Serialize, utoipa::ToSchema)]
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

#[derive(Serialize, utoipa::ToSchema)]
pub struct ClassItem {
    pub index: usize,
    pub namespace: String,
    pub name: String,
    /// The `Il2CppClass`; null while the game has not used the class yet.
    pub address: Option<String>,
}

/// The page of `all` from `offset`, at most `limit` long.
pub(crate) fn page_of<T>(all: Vec<T>, offset: usize, limit: usize) -> Page<T> {
    Page {
        total: all.len() as u64,
        offset: offset as u64,
        items: all.into_iter().skip(offset).take(limit).collect(),
    }
}

#[derive(Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FieldItem {
    pub name: String,
    pub r#type: String,
    /// dowser's type for an address list entry, when the field maps onto one.
    pub value_type: Option<crate::value::ValueType>,
    /// Hex; from the object's start, or from the static storage.
    pub offset: String,
    pub r#static: bool,
    /// A `const`: no storage.
    pub literal: bool,
    /// A static field's address.
    pub address: Option<String>,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct MethodItem {
    pub name: String,
    pub address: Option<String>,
    /// `module+offset` of the code.
    pub code: Option<String>,
    pub r#static: bool,
    pub returns: String,
    pub params: u8,
}

#[derive(Serialize, utoipa::ToSchema)]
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
    pub(super) fn unity(&self) -> Result<Found> {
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
        let u = cell.get(&mods).map_err(Error::BadRequest)?;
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
    ) -> Result<Page<ClassItem>> {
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
        Ok(Page {
            total: total as u64,
            offset: offset as u64,
            items,
        })
    }

    /// The class a route names: its table index, or `Namespace.Name` (a bare name when only
    /// one class has it).
    pub(super) fn class_ref(u: &Unity, class: &str) -> Result<usize> {
        let class = class.trim();
        match class.parse::<usize>().ok().filter(|&i| i < u.il.count) {
            Some(i) => Ok(i),
            None => u.classes.find(class).map_err(Error::NotFound),
        }
    }

    /// Class `class`: a table index or a name.
    pub fn unity_class(&self, class: &str) -> Result<ClassView> {
        let (mem, u, mods) = self.unity()?;
        let index = Self::class_ref(&u, class)?;
        let c = u.il.class(&*mem, index).ok_or_else(|| {
            Error::Conflict(format!(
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
            parent: c
                .parent
                .and_then(|p| entries.iter().position(|&e| e == p))
                .map(|i| item(&u, &entries, i)),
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

#[derive(Serialize, utoipa::ToSchema)]
pub struct PartView {
    pub name: String,
    pub r#type: crate::value::ValueType,
    /// An enum's named values.
    pub choices: Vec<Choice>,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct Choice {
    pub name: String,
    pub value: String,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct ShapeView {
    pub name: String,
    /// Empty when the type is not made of numbers: shown only.
    pub parts: Vec<PartView>,
}

#[derive(Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DictEntry {
    pub index: usize,
    /// The key's parts, each as a number.
    pub key: Vec<String>,
    pub text: String,
    /// The asset a key that is an asset id names (its title, else its name), from the
    /// asset engine.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset: Option<String>,
    /// The value's parts, each as a number (none when it is not made of numbers).
    pub value: Vec<String>,
    pub value_text: String,
    /// From the field holding the dictionary to this entry's value, for an address list
    /// entry.
    pub offsets: Vec<String>,
}

#[derive(Serialize, utoipa::ToSchema)]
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
    pub offset: usize,
    /// One page of them (all without a limit), each with its index among all entries.
    pub items: Vec<DictEntry>,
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

#[derive(Deserialize, Clone, Copy, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum DictAction {
    Set,
    Add,
    Remove,
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct DictEdit {
    /// The field holding the dictionary, or a path to it (`at` is the older name).
    #[serde(alias = "at")]
    pub path: String,
    pub action: DictAction,
    pub key: Vec<String>,
    /// The value's parts, missing ones 0.
    #[serde(default)]
    pub value: Option<Vec<String>>,
    /// Also every other copy of the dictionary in memory.
    #[serde(default)]
    pub copies: bool,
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
    /// The dictionary whose reference is stored at `path` (a named path, or an address
    /// list expression for the field).
    fn dict_at(&self, path: &str) -> Result<(Arc<dyn Memory>, Arc<Unity>, Dict)> {
        let (_, u, _) = self.unity()?;
        let loc = Location::parse(path, &[]).map_err(Error::BadRequest)?;
        let (mem, slot, obj) = if matches!(loc.base, crate::location::Base::Named(_)) {
            // A path may start at the dictionary itself (`@0x...`).
            self.path_target(path)?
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

    pub fn unity_dict(&self, path: &str, page: &DictPage) -> Result<DictView> {
        let (mem, u, d) = self.dict_at(path)?;
        let entries = d.entries(&*mem).map_err(Error::BadRequest)?;
        // A key of one number whose type the asset engine takes for an asset id.
        let assets = (d.key.parts.len() == 1)
            .then(|| self.assets(&*mem, &u, None).ok())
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
                e.live()
                    && (q.is_empty()
                        || has(&d.key.text(&e.key))
                        || has(&d.value.text(&e.value))
                        || asset(&e.key).is_some_and(|a| has(&a)))
            })
            .collect();
        let limit = page.limit.unwrap_or(usize::MAX);
        let named = d.key.parts.iter().position(|p| !p.choices.is_empty());
        let missing = named.map_or_else(Vec::new, |i| {
            let have: std::collections::HashSet<String> = entries
                .iter()
                .filter(|e| e.live())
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
            count: d.live_count(),
            capacity: d.st.capacity,
            free: d.st.free_count,
            key: shape_view(&d.key),
            value: shape_view(&d.value),
            total: matching.len(),
            offset: page.offset,
            items: matching
                .iter()
                .skip(page.offset)
                .take(limit)
                .map(|&i| {
                    let e = &entries[i];
                    DictEntry {
                        index: i,
                        key: d.key.key_parts(&e.key),
                        text: d.key.text(&e.key),
                        asset: asset(&e.key),
                        value: d.value.numbers(&e.value),
                        value_text: d.value.text(&e.value),
                        offsets: vec![
                            format!("0x{:x}", d.entries_field()),
                            format!("0x{:x}", d.value_at(i) - d.st.array),
                        ],
                    }
                })
                .collect(),
            missing,
        })
    }

    /// Changes the dictionary at `path` (and its copies): every one is planned first, then
    /// written with the game paused, so a copy that cannot take the change changes nothing.
    /// `previous` is the value a set or a removal replaced, as parts.
    pub fn unity_dict_edit(&self, e: &DictEdit) -> Result<browse::Edited<Vec<String>>> {
        let (mem, u, d) = self.dict_at(&e.path)?;
        let value = e.value.as_deref().unwrap_or(&[]);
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
        let mut previous = None;
        // Read again with the game stopped: it may have changed them meanwhile.
        let changed = self.paused_writes(&mem, &u, None, |mem| {
            let entries = |a| {
                let c = u.il.dict(mem, a).ok()?;
                Some((c.entries(mem).ok()?, c))
            };
            // Copies that still hold what the original does: the key's value for a set,
            // every entry for an add or a removal. The original's own errors come below.
            let targets = match e.action {
                DictAction::Set => copies::still_holding(&targets, d.address, |a| {
                    let (es, c) = entries(a)?;
                    c.value_of(&es, &e.key)
                }),
                _ => copies::still_holding(&targets, d.address, |a| {
                    let (es, c) = entries(a)?;
                    Some(c.contents(&es))
                }),
            }
            .unwrap_or_else(|| vec![d.address]);
            targets
                .iter()
                .map(|&a| {
                    let c = u.il.dict(mem, a).map_err(Error::BadRequest)?;
                    let entries = c.entries(mem).map_err(Error::BadRequest)?;
                    if a == d.address && !matches!(e.action, DictAction::Add) {
                        previous = c.value_parts(&entries, &e.key);
                    }
                    c.plan(&entries, &change).map_err(|m| {
                        Error::BadRequest(if a == d.address {
                            m
                        } else {
                            format!("the copy at {}: {m}", fmt_addr(a))
                        })
                    })
                })
                .collect()
        })?;
        Ok(browse::Edited { changed, previous })
    }
}

/// Pointers to an object looked at, and owners one page returns.
const MAX_HITS: usize = 2000;
pub const MAX_OWNERS: usize = 100;

#[derive(Serialize, utoipa::ToSchema)]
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

impl Engine {
    /// What holds a pointer to the object `path` leads to (or the object at an address):
    /// static fields, array elements and object fields, statics first.
    pub fn unity_owners(&self, path: &str, offset: usize, limit: usize) -> Result<Page<OwnerView>> {
        use crate::il2cpp::Owner;
        let obj = match super::parse_addr(path) {
            Ok(a) => a,
            Err(_) => self
                .path_target(path)?
                .2
                .filter(|&o| o != 0)
                .ok_or_else(|| Error::BadRequest(format!("{path} holds no object")))?,
        };
        let (mem, u, _) = self.unity()?;
        let mem = &*mem;
        self.lock().idle()?;
        let hits = self.words(mem, &u, &[obj])?;
        let statics = u.il.static_ranges(mem);
        let full = |k: u64| u.il.class_full_name(mem, k).unwrap_or_else(|| "?".into());
        // Every hit is classified before any is dropped, so a static owner far up in
        // memory is not lost behind fields that come before it.
        let mut seen = std::collections::HashSet::new();
        let mut statics_first: [Vec<OwnerView>; 3] = Default::default();
        let still = |&(h, _): &(u64, u64)| crate::il2cpp::read_ptr(mem, h) == Some(obj);
        for (h, _) in hits.into_iter().filter(still).take(MAX_HITS) {
            let Some(o) = u.il.owner_of(mem, h, &statics) else {
                continue;
            };
            let (rank, view) = match o {
                Owner::Static { class, field } => {
                    let name = full(class);
                    // Only a class the path syntax can name (one in the table).
                    let path = u
                        .class_index(&name)
                        .and_then(|i| u.il.class_ptr(mem, i))
                        .filter(|&k| k == class)
                        .map(|_| format!("{name}::{}", step_name(&field)));
                    let view = OwnerView {
                        kind: "static",
                        class: name,
                        object: None,
                        step: format!(".{}", step_name(&field)),
                        path,
                    };
                    (0, view)
                }
                Owner::Field {
                    object,
                    class,
                    field,
                } => (
                    1,
                    OwnerView {
                        kind: "field",
                        class: full(class),
                        object: Some(fmt_addr(object)),
                        step: format!(".{}", step_name(&field)),
                        path: None,
                    },
                ),
                Owner::Element {
                    array,
                    class,
                    index,
                } => (
                    2,
                    OwnerView {
                        kind: "element",
                        class: full(class),
                        object: Some(fmt_addr(array)),
                        step: format!("[{index}]"),
                        path: None,
                    },
                ),
            };
            if seen.insert((view.object.clone(), view.step.clone(), view.class.clone())) {
                statics_first[rank].push(view);
            }
        }
        let all: Vec<OwnerView> = statics_first.into_iter().flatten().collect();
        Ok(page_of(all, offset, limit.min(MAX_OWNERS)))
    }
}

#[cfg(test)]
impl Engine {
    /// Makes the asset engine's last try old enough to be tried again.
    pub fn age_asset_detection(&self) {
        let Ok((_, u, _)) = self.unity() else {
            return;
        };
        if let AssetState::Failed(_, at) | AssetState::Found(_, Some(at)) =
            &mut *u.assets.lock().unwrap()
        {
            *at = at.checked_sub(RETRY).unwrap_or(*at);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::il2cpp::fake_dict::game;

    #[test]
    fn named_locations_never_wait_for_a_detection() {
        let (mem, ga) = game();
        let mods = Modules {
            list: vec![ga],
            ptr_size: 8,
            ..Modules::default()
        };
        let cell = UnityCell::new(1, Arc::new(mem), false);
        *cell.state.0.lock().unwrap() = CellState::Detecting;
        assert!(cell.for_names(&mods).is_none(), "one is in progress");
        *cell.state.0.lock().unwrap() = CellState::Failed("not yet".into(), Instant::now());
        assert!(cell.for_names(&mods).is_none(), "failed a moment ago");
        assert_eq!(cell.get(&mods).err().as_deref(), Some("not yet"));
        // An old failure is retried on a thread of its own; the routes wait for it.
        *cell.state.0.lock().unwrap() = CellState::Failed("not yet".into(), Instant::now() - RETRY);
        assert!(cell.for_names(&mods).is_none());
        assert!(cell.get(&mods).is_ok());
        assert!(cell.for_names(&mods).is_some());
        assert!(cell.detected().is_some());
    }

    #[test]
    fn classes_with_one_name_are_ambiguous() {
        let n = |ns: &str, name: &str| ClassName {
            namespace: ns.into(),
            name: name.into(),
        };
        let c = ClassIndex::new(&[
            n("Game", "Holder"),
            n("Game", "Holder"),
            n("Other", "Holder"),
            n("Game", "Vec"),
        ]);
        let e = c.find("Game.Holder").unwrap_err();
        assert!(e.contains("ambiguous"), "{e}");
        assert_eq!(c.find("Other.Holder"), Ok(2));
        assert!(c.find("Holder").unwrap_err().contains("ambiguous"));
        assert_eq!(c.find("Vec"), Ok(3));
        assert!(c.find("Nope").unwrap_err().contains("no class"));
    }

    #[test]
    fn the_first_detection_runs_where_it_is_asked() {
        let (mem, ga) = game();
        let cell = UnityCell::new(1, Arc::new(mem), false);
        let none = Modules::default();
        assert!(cell.for_names(&none).is_none(), "no GameAssembly");
        let mods = Modules {
            list: vec![ga],
            ..Modules::default()
        };
        assert!(cell.for_names(&mods).is_none(), "remembered for a while");
        let cell = UnityCell::new(1, cell.mem.clone(), false);
        assert!(cell.for_names(&mods).is_some(), "found at once");
    }
}
