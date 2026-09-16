//! The object browser: what a named path leads to, editing its
//! numbers and lists, the copies a game keeps of an object, and asset names from an
//! engine (`engines`).

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::{Choice, Unity, step_name};
use crate::engine::job::Job;
use crate::engine::{Engine, Error, Result, fmt_addr};
use crate::engines::{Asset, Assets, Fixed, Game, fixed_text};
use crate::il2cpp::{Held, Il2cpp, ListParts, Slot, read_ptr};
use crate::location::{Base, Location, NamePath, Root, Step};
use crate::memory::{Memory, Paused};

/// Most elements of an array or list one browse lists.
const MAX_ELEMENTS: u64 = 100;
/// Fields an element's summary shows.
const SUMMARY_PARTS: usize = 4;
/// Larger objects are not compared for copies.
const MAX_COPY_SIZE: u64 = 1 << 20;
/// Most assets one list returns.
const MAX_ASSETS: usize = 2000;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetRefView {
    /// The asset kind the field takes (empty: any).
    pub kind: String,
    /// The steps from the field to the number holding the id.
    pub steps: &'static str,
    pub id: Option<String>,
    /// The asset's name, when the id names one.
    pub name: Option<String>,
    /// Its name in the game's own text.
    pub title: Option<String>,
    /// The asset's class, when the game has loaded it: a field taking any asset (a bare
    /// id) offers assets of this kind first.
    pub class: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowseField {
    /// As a path step takes it (a property's backing field by the property's name).
    pub name: String,
    pub r#type: String,
    pub value_type: Option<&'static str>,
    pub offset: String,
    pub address: String,
    /// A number's value (an enum's name).
    pub value: Option<String>,
    /// An enum's named values.
    pub choices: Vec<Choice>,
    /// A reference: the class of the object it points at, or null for none.
    pub points: Option<String>,
    /// A reference to an asset (`engines`).
    pub asset: Option<AssetRefView>,
    /// An engine's fixed-point number: `value` is the decimal; writes go to `steps`, the
    /// value times 2^`bits`.
    pub fixed: Option<Fixed>,
    /// An engine's boolean (a struct around an integer): `value` is false or true; writes
    /// go to `steps`, 0 or 1.
    pub boolean: Option<&'static str>,
    /// Holds an object or a struct, so the path can go on into it.
    pub open: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowseElement {
    pub index: u64,
    pub address: String,
    pub text: String,
    pub open: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowseView {
    pub path: String,
    /// The slot the path leads to.
    pub address: String,
    pub r#type: String,
    pub value_type: Option<&'static str>,
    /// `value`, `null`, `object`, `struct`, `array`, `list` or `dictionary`.
    pub kind: &'static str,
    pub value: Option<String>,
    pub choices: Vec<Choice>,
    /// For a reference: the object and its class.
    pub object: Option<String>,
    pub class: Option<String>,
    pub fields: Vec<BrowseField>,
    pub length: Option<u64>,
    /// A list's room before the game would have to grow it.
    pub capacity: Option<u64>,
    pub elements: Vec<BrowseElement>,
    /// The asset engine that names this game's assets.
    pub engine: Option<&'static str>,
}

/// `POST /api/unity/browse`: writes the number a path leads to.
#[derive(Deserialize)]
pub struct BrowseEdit {
    pub path: String,
    pub value: String,
    /// Also every copy of the object holding it.
    #[serde(default)]
    pub copies: bool,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum ListAction {
    /// A copy of element `index` at the end.
    Add,
    Remove,
    /// Element `index` to place `to`.
    Move,
}

/// `POST /api/unity/list`: grows, shrinks or reorders the `List<T>` a path leads to.
#[derive(Deserialize)]
pub struct ListEdit {
    pub path: String,
    pub action: ListAction,
    pub index: u64,
    #[serde(default)]
    pub to: u64,
    #[serde(default)]
    pub copies: bool,
}

#[derive(Serialize)]
pub struct Edited {
    /// Objects written: the one browsed and its copies.
    pub changed: usize,
    /// What a typed-in value replaced (as it would be typed), so it can be put back.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous: Option<String>,
}

#[derive(Serialize)]
pub struct Copies {
    pub count: usize,
}

#[derive(Serialize)]
pub struct AssetKind {
    pub name: String,
    pub count: usize,
}

#[derive(Serialize)]
pub struct AssetKinds {
    pub engine: &'static str,
    pub total: usize,
    /// Whether names and descriptions come from the game's own text.
    pub labeled: bool,
    /// Classes assets are of or derive from, most assets first; not the ones every asset
    /// shares (a common base class says nothing).
    pub kinds: Vec<AssetKind>,
}

#[derive(Serialize)]
pub struct AssetPage {
    pub engine: &'static str,
    pub total: usize,
    pub items: Vec<Asset>,
}

/// Where a path got to: the slot, and the object it lies in (0 for static storage, which
/// has no copies).
struct Walked {
    mem: Arc<dyn Memory>,
    u: Arc<Unity>,
    path: String,
    slot: Slot,
    holder: u64,
    /// When the path went through an engine member (a Quantum frame's components), which
    /// live outside any object: the object it was taken on and the steps from there.
    /// Copies are then that member in every object of the same class.
    member: Option<(u64, Vec<Step>)>,
}

type Writes = Vec<(u64, Vec<u8>)>;

fn value_of(mem: &dyn Memory, at: u64, ty: &str) -> Option<String> {
    let t: crate::value::ValueType = serde_json::from_value(serde_json::json!(ty)).ok()?;
    let mut b = vec![0u8; t.size()];
    (mem.read_at(at, &mut b) == b.len()).then(|| crate::value::format_bytes(t, &b))
}

fn read(mem: &dyn Memory, at: u64, n: u64) -> Option<Vec<u8>> {
    let mut b = vec![0u8; n as usize];
    (mem.read_at(at, &mut b) == b.len()).then_some(b)
}

impl Engine {
    /// The asset engine of the game, detected the first time (a scan of writable memory);
    /// a failure is kept until the next attach.
    pub(super) fn assets(
        &self,
        mem: &dyn Memory,
        u: &Unity,
    ) -> std::result::Result<Arc<dyn Assets>, String> {
        let mut cell = u.assets.lock().unwrap();
        if let Some(r) = &*cell {
            return r.clone();
        }
        let engines = self.asset_engines.lock().unwrap().clone();
        let find = |v: u64| self.find_u64(mem, v).unwrap_or_default();
        let class = |c: &str| u.class_index(c);
        let game = Game {
            mem,
            il: &u.il,
            class: &class,
            find: &find,
        };
        // Names from the game's own text, when it uses Unity's Localization package.
        let r =
            crate::engines::detect(&engines, &game).map(
                |a| match crate::engines::localization::read(&game) {
                    Ok(s) if !s.is_empty() => {
                        Arc::new(crate::engines::Labeled::new(a, &s)) as Arc<dyn Assets>
                    }
                    _ => a,
                },
            );
        *cell = Some(r.clone());
        r
    }

    /// Detects the asset engine (once per attach) before locations that start at an asset
    /// are resolved, so they resolve without the Unity card having been opened.
    pub(in crate::engine) fn ready_assets(&self) {
        if let Ok((mem, u, _)) = self.unity() {
            let _ = self.assets(&*mem, &u);
        }
    }

    /// The kinds of asset the game has, for a catalog.
    pub fn unity_asset_kinds(&self) -> Result<AssetKinds> {
        let (mem, u, _) = self.unity()?;
        let a = self.assets(&*mem, &u).map_err(Error::BadRequest)?;
        let all = a.list("");
        // Only loaded assets have a class; a base class all of them share says nothing.
        let loaded = all.iter().filter(|x| !x.kinds.is_empty()).count();
        let mut counts: std::collections::HashMap<&str, usize> = Default::default();
        for x in &all {
            for k in &x.kinds {
                *counts.entry(k.as_str()).or_default() += 1;
            }
        }
        let mut kinds: Vec<AssetKind> = counts
            .into_iter()
            .filter(|&(_, n)| n < loaded)
            .map(|(k, n)| AssetKind {
                name: k.to_string(),
                count: n,
            })
            .collect();
        kinds.sort_by(|x, y| y.count.cmp(&x.count).then_with(|| x.name.cmp(&y.name)));
        Ok(AssetKinds {
            engine: a.engine(),
            total: all.len(),
            labeled: all.iter().any(|x| x.title.is_some()),
            kinds,
        })
    }

    /// The assets a field of `kind` takes, by name; `q` filters by name or path.
    pub fn unity_assets(&self, kind: &str, q: &str, limit: usize) -> Result<AssetPage> {
        let (mem, u, _) = self.unity()?;
        let a = self.assets(&*mem, &u).map_err(Error::BadRequest)?;
        let q = q.to_lowercase();
        let all: Vec<&Asset> = a
            .list(kind)
            .into_iter()
            .filter(|x| {
                q.is_empty()
                    || x.name.to_lowercase().contains(&q)
                    || x.path.to_lowercase().contains(&q)
                    || x.title
                        .as_ref()
                        .is_some_and(|t| t.to_lowercase().contains(&q))
            })
            .collect();
        Ok(AssetPage {
            engine: a.engine(),
            total: all.len(),
            items: all
                .into_iter()
                .take(limit.min(MAX_ASSETS))
                .cloned()
                .collect(),
        })
    }

    fn walk_path(&self, path: &str) -> Result<Walked> {
        let loc = Location::parse(path, &[]).map_err(Error::BadRequest)?;
        let p = match &loc.base {
            Base::Named(p) if loc.offsets.is_empty() => p.clone(),
            Base::Var { name, offset: 0 } if loc.offsets.is_empty() => NamePath {
                root: Root::Var(name.clone()),
                steps: Vec::new(),
            },
            _ => {
                return Err(Error::BadRequest(
                    "give a named path, like Class::staticField.field".into(),
                ));
            }
        };
        let joined = {
            let st = self.lock();
            p.joined(&st.vars)
        }
        .ok_or_else(|| {
            Error::BadRequest("the variable is missing or does not hold a named path".into())
        })?;
        let (mem, u, _) = self.unity()?;
        let m = &*mem;
        let il = &u.il;
        let mut at = match &joined.root {
            Root::Static { class, field } => {
                let idx = u.class_index(class).ok_or_else(|| {
                    Error::BadRequest(format!("no class {class:?} (or more than one)"))
                })?;
                let k = il
                    .class_ptr(m, idx)
                    .ok_or_else(|| Error::BadRequest(format!("{class} is not loaded yet")))?;
                il.static_slot(m, k, field).ok_or_else(|| {
                    Error::BadRequest(format!(
                        "{class} has no static field {field} with storage yet"
                    ))
                })?
            }
            Root::Object(obj) => il
                .object_slot(m, *obj)
                .ok_or_else(|| Error::BadRequest(format!("no object at {}", fmt_addr(*obj))))?,
            Root::Asset(key) => {
                let a = self.assets(m, &u).map_err(Error::BadRequest)?;
                let id = crate::engines::find(&*a, key).map_err(Error::BadRequest)?;
                let (addr, ty) = a.slot(id).ok_or_else(|| {
                    Error::BadRequest(format!("the asset {key} has no object to start at"))
                })?;
                Slot {
                    addr,
                    ty,
                    ..Default::default()
                }
            }
            Root::Var(_) => return Err(Error::BadRequest("the path has no start".into())),
        };
        let mut holder = 0;
        let mut member = None;
        let root_len = NamePath {
            root: joined.root.clone(),
            steps: Vec::new(),
        }
        .to_text()
        .len();
        let mut done = joined.to_text()[..root_len].to_string();
        for (i, s) in joined.steps.iter().enumerate() {
            if let Step::Field(name) = s
                && il.held_at(m, at) == Held::Object
                && let Some((obj, k)) = il.object_in(m, at)
                && il.field_of(m, k, name).is_none()
            {
                member = Some((obj, joined.steps[i..].to_vec()));
            }
            let next = NamePath {
                root: joined.root.clone(),
                steps: vec![s.clone()],
            }
            .to_text();
            let step = &next[root_len..];
            let (slot, h) = il.step_in(m, at, s).ok_or_else(|| {
                Error::BadRequest(format!(
                    "{done} has no {step} (null, missing or past the end)"
                ))
            })?;
            at = slot;
            if let Some(h) = h {
                holder = h;
            }
            done.push_str(step);
        }
        Ok(Walked {
            mem,
            u,
            path: loc.base_string(),
            slot: at,
            holder,
            member,
        })
    }

    /// The memory, the slot a named path leads to and the object it holds (for a path
    /// that starts at an object and goes no further, the object itself).
    pub(super) fn path_target(&self, path: &str) -> Result<(Arc<dyn Memory>, u64, Option<u64>)> {
        let w = self.walk_path(path)?;
        let obj = w.u.il.target(&*w.mem, w.slot);
        Ok((w.mem, w.slot.addr, obj))
    }

    /// The slots a path's engine member leads to in every object of the class it was
    /// taken on (the same entity's component in each frame) that hold the same `n` bytes
    /// as the walked slot; the walked slot first. In a struct a word that is a pointer in
    /// both counts as the same; a lone number must match exactly (a raw value can look
    /// like an address). The class pointer also turns up in words that are not objects,
    /// which the comparison leaves out.
    fn member_copies(&self, w: &Walked, n: u64) -> Result<Vec<u64>> {
        let mem = &*w.mem;
        let me = read(mem, w.slot.addr, n).ok_or_else(|| Error::BadRequest("unreadable".into()))?;
        let is_ptr = pointer_test(mem)?;
        Ok(self
            .member_slots(w)?
            .into_iter()
            .map(|s| s.addr)
            .enumerate()
            .filter(|&(i, a)| {
                i == 0
                    || read(mem, a, n).is_some_and(|b| {
                        if n > 8 {
                            same(&me, &b, &is_ptr)
                        } else {
                            b == me
                        }
                    })
            })
            .map(|(_, a)| a)
            .collect())
    }

    /// The slots a path's engine member leads to, re-walked from every object of the class
    /// it was taken on of the same size; the walked slot first, each address once.
    fn member_slots(&self, w: &Walked) -> Result<Vec<Slot>> {
        let (mem, il) = (&*w.mem, &w.u.il);
        let Some((obj, steps)) = &w.member else {
            return Ok(vec![w.slot]);
        };
        let (Some(k), Some(size)) = (read_ptr(mem, *obj), il.object_size(mem, *obj)) else {
            return Ok(vec![w.slot]);
        };
        let (Some(Step::Field(name)), Some(ext)) = (steps.first(), il.ext()) else {
            return Ok(vec![w.slot]);
        };
        let mut out = vec![w.slot];
        for c in self.find_u64(mem, k)? {
            if il.object_size(mem, c) != Some(size) {
                continue;
            }
            let slot = ext.field(il, mem, 0, c, k, name).and_then(|first| {
                steps[1..]
                    .iter()
                    .try_fold(first, |at, s| il.step(mem, at, s))
            });
            if let Some(s) = slot.filter(|s| out.iter().all(|o| o.addr != s.addr)) {
                out.push(s);
            }
        }
        Ok(out)
    }

    /// The copies of a list an engine owns: the same member in the other objects it was
    /// taken on (the other frames), holding the same elements. The walked slot first.
    fn engine_list_copies(&self, w: &Walked, parts: &ListParts) -> Result<Vec<Slot>> {
        let (mem, il) = (&*w.mem, &w.u.il);
        let Some(ext) = il.ext() else {
            return Ok(vec![w.slot]);
        };
        let items = read(mem, parts.at(0), parts.count * parts.element).unwrap_or_default();
        let is_ptr = pointer_test(mem)?;
        Ok(self
            .member_slots(w)?
            .into_iter()
            .enumerate()
            .filter(|&(i, s)| {
                i == 0
                    || ext
                        .list(il, mem, s)
                        .is_some_and(|p| same_elements(mem, &items, parts, &p, &is_ptr))
            })
            .map(|(_, s)| s)
            .collect())
    }

    /// What a named path leads to, for the browser.
    pub fn unity_browse(&self, path: &str) -> Result<BrowseView> {
        let w = self.walk_path(path)?;
        let assets = self.assets(&*w.mem, &w.u).ok();
        browse_slot(&*w.mem, &w.u, assets.as_deref(), w.path, w.slot)
    }

    /// Other objects of `obj`'s class with the same contents: copies the game keeps (one
    /// per frame, say). Pointers may differ between copies (each points at its own
    /// copies), so a word that is a pointer in both counts as the same. `ignore` is the
    /// offset of a 4-byte counter that may differ too (a list's `_version`). `obj` first.
    fn object_copies(
        &self,
        mem: &dyn Memory,
        u: &Unity,
        obj: u64,
        ignore: Option<u64>,
    ) -> Result<Vec<u64>> {
        let il = &u.il;
        let k = read_ptr(mem, obj).ok_or_else(|| Error::BadRequest("unreadable object".into()))?;
        let size = il
            .object_size(mem, obj)
            .filter(|&s| s <= MAX_COPY_SIZE)
            .ok_or_else(|| {
                Error::BadRequest("the object is too large to look for copies".into())
            })?;
        let mask = |mut b: Vec<u8>| {
            if let Some(r) = ignore.map(|o| o as usize..o as usize + 4)
                && r.end <= b.len()
            {
                b[r].fill(0);
            }
            b
        };
        let me = read(mem, obj, size)
            .map(mask)
            .ok_or_else(|| Error::BadRequest("unreadable object".into()))?;
        let is_ptr = pointer_test(mem)?;
        let mut out = vec![obj];
        for c in self.find_u64(mem, k)? {
            if c == obj || il.object_size(mem, c) != Some(size) {
                continue;
            }
            if read(mem, c, size).is_some_and(|b| same(&me, &mask(b), &is_ptr)) {
                out.push(c);
            }
        }
        Ok(out)
    }

    /// The copies of a list: copies of the list object (its `_version` may differ) whose
    /// elements match too. `obj` first.
    fn list_copies(
        &self,
        mem: &dyn Memory,
        u: &Unity,
        obj: u64,
        parts: &ListParts,
    ) -> Result<Vec<u64>> {
        let items = read(mem, parts.at(0), parts.count * parts.element).unwrap_or_default();
        let is_ptr = pointer_test(mem)?;
        let version = parts.version_at.map(|v| v - obj);
        Ok(self
            .object_copies(mem, u, obj, version)?
            .into_iter()
            .filter(|&c| {
                c == obj
                    || u.il
                        .list_parts(mem, c)
                        .is_some_and(|p| same_elements(mem, &items, parts, &p, &is_ptr))
            })
            .collect())
    }

    /// Runs `plan` with the game paused (unless the user paused it) and writes what it
    /// returns: one set of writes per object, all planned before any is written. `own` is
    /// the job making the edit (a preset), which does not count as busy.
    fn paused_writes(
        &self,
        mem: &Arc<dyn Memory>,
        u: &Unity,
        own: Option<Job>,
        plan: impl FnOnce(&dyn Memory) -> Result<Vec<Writes>>,
    ) -> Result<Edited> {
        let st = self.lock();
        st.idle_but(own)?;
        let t = st.target()?;
        if t.pid != u.pid {
            return Err(Error::Conflict("the process changed".into()));
        }
        let _paused = if t.paused {
            None
        } else {
            Some(
                Paused::new(&**mem)
                    .map_err(|e| Error::BadRequest(format!("pausing {}: {e}", t.name)))?,
            )
        };
        let plans = plan(&**mem)?;
        for (a, b) in plans.iter().flatten() {
            mem.write_at(*a, b)
                .map_err(|e| Error::BadRequest(format!("writing {}: {e}", fmt_addr(*a))))?;
        }
        Ok(Edited {
            changed: plans.len(),
            previous: None,
        })
    }

    /// Writes the number (or enum name) a path leads to, and with `copies` the same place
    /// in every copy of the object holding it that still has the old value.
    pub fn unity_browse_edit(&self, e: &BrowseEdit) -> Result<Edited> {
        self.browse_write(e, None)
    }

    /// `unity_browse_edit` for `own`, the job making it (a preset).
    pub(in crate::engine) fn browse_write(
        &self,
        e: &BrowseEdit,
        own: Option<Job>,
    ) -> Result<Edited> {
        let w = self.walk_path(&e.path)?;
        let (mem, il) = (&*w.mem, &w.u.il);
        if il.held_at(mem, w.slot) != Held::Value {
            return Err(Error::BadRequest(
                "only numbers and enums can be written; open the object to change its fields"
                    .into(),
            ));
        }
        let mut shape = il.shape(mem, w.slot.ty, 8);
        if shape.parts.len() != 1 {
            return Err(Error::BadRequest(format!(
                "values of type {} cannot be typed in",
                shape.name
            )));
        }
        // Only the field's own bytes: a wider write would clobber its neighbours.
        shape.size = shape.parts[0].ty.size();
        let bytes = shape
            .encode(std::slice::from_ref(&e.value))
            .map_err(Error::BadRequest)?;
        let n = bytes.len() as u64;
        self.lock().idle_but(own)?;
        let slot = w.slot.addr;
        let targets = if !e.copies {
            vec![slot]
        } else if w.member.is_some() {
            self.member_copies(&w, n)?
        } else if w.holder != 0 {
            let off = slot.wrapping_sub(w.holder);
            self.object_copies(mem, &w.u, w.holder, None)?
                .into_iter()
                .map(|o| o.wrapping_add(off))
                .collect()
        } else {
            vec![slot]
        };
        let mut previous = None;
        let mut done = self.paused_writes(&w.mem, &w.u, own, |mem| {
            let old = read(mem, slot, n).ok_or_else(|| Error::BadRequest("unreadable".into()))?;
            let plans = targets
                .iter()
                .copied()
                .filter(|&a| a == slot || read(mem, a, n).as_ref() == Some(&old))
                .map(|a| vec![(a, bytes.clone())])
                .collect();
            previous = Some(shape.text(&old));
            Ok(plans)
        })?;
        done.previous = previous;
        Ok(done)
    }

    /// How many objects an edit with `copies` would write for what a path leads to: the
    /// object it holds (a list's, as a list edit finds them), or the object holding the
    /// value; 1 when it has no copies. A scan of writable memory, so asked on demand.
    pub fn unity_copies(&self, path: &str) -> Result<Copies> {
        let w = self.walk_path(path)?;
        let (mem, il) = (&*w.mem, &w.u.il);
        let held = (il.held_at(mem, w.slot) == Held::Object)
            .then(|| il.target(mem, w.slot))
            .flatten()
            .filter(|&o| o != 0);
        let count = match held {
            Some(o) => match il.list_parts(mem, o) {
                Some(p) => self.list_copies(mem, &w.u, o, &p)?.len(),
                None => self.object_copies(mem, &w.u, o, None)?.len(),
            },
            None if let Some((ListAt::Engine(_), p)) = list_at(mem, il, w.slot) => {
                self.engine_list_copies(&w, &p)?.len()
            }
            None if w.member.is_some() => {
                let n = match il.held_at(mem, w.slot) {
                    Held::Struct(k) => il.value_size(mem, k),
                    _ => il
                        .shape(mem, w.slot.ty, 8)
                        .parts
                        .first()
                        .map(|p| p.ty.size() as u64),
                }
                .filter(|&n| n > 0 && n <= MAX_COPY_SIZE)
                .unwrap_or(8);
                self.member_copies(&w, n)?.len()
            }
            None if w.holder == 0 => 1,
            None => self.object_copies(mem, &w.u, w.holder, None)?.len(),
        };
        Ok(Copies { count })
    }

    /// Adds, removes or moves an element of the list a path leads to (a `List<T>`, or one
    /// an engine owns), in the list and with `copies` in every copy of it with the same
    /// elements.
    pub fn unity_list_edit(&self, e: &ListEdit) -> Result<Edited> {
        let w = self.walk_path(&e.path)?;
        let (mem, il) = (&*w.mem, &w.u.il);
        let (at, parts) = list_at(mem, il, w.slot).ok_or_else(|| {
            Error::BadRequest(
                "only a list can grow, shrink or be reordered (an array has a fixed length)".into(),
            )
        })?;
        self.lock().idle()?;
        let lists = match (e.copies, at) {
            (false, _) => vec![at],
            (true, ListAt::Object(obj)) => self
                .list_copies(mem, &w.u, obj, &parts)?
                .into_iter()
                .map(ListAt::Object)
                .collect(),
            (true, ListAt::Engine(_)) => self
                .engine_list_copies(&w, &parts)?
                .into_iter()
                .map(ListAt::Engine)
                .collect(),
        };
        let u = w.u.clone();
        self.paused_writes(&w.mem, &w.u, None, |mem| {
            lists
                .iter()
                .enumerate()
                .map(|(i, &l)| {
                    list_plan(mem, &u.il, l, e).map_err(|m| {
                        Error::BadRequest(if i == 0 {
                            m
                        } else {
                            format!("the copy at {}: {m}", fmt_addr(l.addr()))
                        })
                    })
                })
                .collect()
        })
    }
}

/// A list the list editor can change: a `List<T>` object, or an engine's own slot.
#[derive(Clone, Copy)]
enum ListAt {
    Object(u64),
    Engine(Slot),
}

impl ListAt {
    fn addr(self) -> u64 {
        match self {
            ListAt::Object(o) => o,
            ListAt::Engine(s) => s.addr,
        }
    }

    fn parts(self, mem: &dyn Memory, il: &Il2cpp) -> Option<ListParts> {
        match self {
            ListAt::Object(o) => il.list_parts(mem, o),
            ListAt::Engine(s) => il.ext()?.list(il, mem, s),
        }
    }
}

/// The list a slot leads to, and its storage now.
fn list_at(mem: &dyn Memory, il: &Il2cpp, at: Slot) -> Option<(ListAt, ListParts)> {
    let l = if il.ext().is_some_and(|e| e.owns(at.ty)) {
        ListAt::Engine(at)
    } else {
        (il.held_at(mem, at) == Held::Object)
            .then(|| il.target(mem, at))
            .flatten()
            .filter(|&o| o != 0)
            .map(ListAt::Object)?
    };
    Some((l, l.parts(mem, il)?))
}

/// Whether a value points into mapped memory.
fn pointer_test(mem: &dyn Memory) -> Result<impl Fn(u64) -> bool> {
    let regions = mem
        .regions()
        .map_err(|e| Error::BadRequest(format!("reading the memory map: {e}")))?;
    Ok(move |v: u64| {
        let i = regions.partition_point(|r| r.start <= v);
        v != 0 && i > 0 && v < regions[i - 1].end
    })
}

/// Two objects' bytes alike: equal words, or words that are pointers in both. The first
/// 16 bytes (the class and the monitor) are not compared.
fn same(a: &[u8], b: &[u8], is_ptr: &dyn Fn(u64) -> bool) -> bool {
    same_from(a, b, is_ptr, 16)
}

/// Two lists with the same elements (`items`, read from `a`'s), as `same` compares bytes.
fn same_elements(
    mem: &dyn Memory,
    items: &[u8],
    a: &ListParts,
    b: &ListParts,
    is_ptr: &dyn Fn(u64) -> bool,
) -> bool {
    b.count == a.count
        && b.element == a.element
        && read(mem, b.at(0), b.count * b.element).is_some_and(|x| same_from(items, &x, is_ptr, 0))
}

fn same_from(a: &[u8], b: &[u8], is_ptr: &dyn Fn(u64) -> bool, start: usize) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let start = start.min(a.len());
    let (wa, ra) = a[start..].as_chunks::<8>();
    let (wb, rb) = b[start..].as_chunks::<8>();
    ra == rb
        && wa.iter().zip(wb).all(|(x, y)| {
            x == y || {
                let (x, y) = (u64::from_le_bytes(*x), u64::from_le_bytes(*y));
                is_ptr(x) && is_ptr(y)
            }
        })
}

fn list_plan(
    mem: &dyn Memory,
    il: &Il2cpp,
    at: ListAt,
    e: &ListEdit,
) -> std::result::Result<Writes, String> {
    let p = at.parts(mem, il).ok_or("not a list any more")?;
    let (n, es) = (p.count, p.element);
    let mut items = read(mem, p.at(0), n * es).ok_or("unreadable elements")?;
    let elem = |i: u64| (i * es) as usize..((i + 1) * es) as usize;
    if e.index >= n {
        return Err(format!("no element {} (it has {n})", e.index));
    }
    let count = match e.action {
        ListAction::Add => {
            if n >= p.capacity {
                return Err(format!(
                    "the list is full ({n} of {}); the game would have to grow it",
                    p.capacity
                ));
            }
            let copy = items[elem(e.index)].to_vec();
            items.extend(copy);
            n + 1
        }
        ListAction::Remove => {
            items.drain(elem(e.index));
            // The freed place is cleared, as .NET does.
            items.extend(std::iter::repeat_n(0, es as usize));
            n - 1
        }
        ListAction::Move => {
            if e.to >= n {
                return Err(format!("no place {} (it has {n})", e.to));
            }
            let x: Vec<u8> = items.drain(elem(e.index)).collect();
            let at = (e.to * es) as usize;
            items.splice(at..at, x);
            n
        }
    };
    let mut w = vec![(p.at(0), items)];
    w.push((p.count_at, (count as u32).to_le_bytes().to_vec()));
    if let Some(v) = p.version_at {
        let mut b = [0u8; 4];
        mem.read_at(v, &mut b);
        w.push((
            v,
            u32::from_le_bytes(b).wrapping_add(1).to_le_bytes().to_vec(),
        ));
    }
    Ok(w)
}

fn choices(mem: &dyn Memory, u: &Unity, ty: u64) -> (Vec<Choice>, Option<crate::il2cpp::Part>) {
    let s = u.il.shape(mem, ty, 8);
    match s.parts.as_slice() {
        [p] if !p.choices.is_empty() => (
            p.choices
                .iter()
                .map(|(n, v)| Choice {
                    name: n.clone(),
                    value: v.to_string(),
                })
                .collect(),
            Some(p.clone()),
        ),
        _ => (Vec::new(), None),
    }
}

/// What an engine's boolean can be typed as.
fn bool_choices() -> Vec<Choice> {
    ["false", "true"]
        .iter()
        .enumerate()
        .map(|(i, n)| Choice {
            name: n.to_string(),
            value: i.to_string(),
        })
        .collect()
}

/// A number's text: an enum's name when it has one.
fn number(
    mem: &dyn Memory,
    u: &Unity,
    at: Slot,
    ty: Option<&str>,
) -> (Option<String>, Vec<Choice>) {
    let (c, part) = choices(mem, u, at.ty);
    let text = match part {
        Some(p) => read(mem, at.addr, p.ty.size() as u64).map(|b| {
            let mut whole = vec![0u8; p.offset];
            whole.extend(b);
            p.text(&whole)
        }),
        None => ty.and_then(|t| value_of(mem, at.addr, t)),
    };
    (text, c)
}

/// The slot an engine's steps (`.RawValue`) lead to from `at`.
fn steps_slot(mem: &dyn Memory, u: &Unity, steps: &str, at: Slot) -> Option<Slot> {
    let mut s = at;
    for st in &NamePath::parse_steps(steps).ok()? {
        s = u.il.step(mem, s, st)?;
    }
    Some(s)
}

/// Where a fixed-point number's raw integer sits, through the engine's steps.
fn fixed_slot(mem: &dyn Memory, u: &Unity, fx: Fixed, at: Slot) -> Option<u64> {
    steps_slot(mem, u, fx.steps, at).map(|s| s.addr)
}

/// An engine's boolean, read through its steps: the integer slot and false or true.
fn boolean_value(
    mem: &dyn Memory,
    u: &Unity,
    steps: &str,
    at: Slot,
) -> Option<(Slot, Option<&'static str>, Option<String>)> {
    let s = steps_slot(mem, u, steps, at)?;
    let ty = u.il.type_of(mem, s.ty).1;
    let text = ty
        .and_then(|t| value_of(mem, s.addr, t))
        .map(|v| (if v == "0" { "false" } else { "true" }).to_string());
    Some((s, ty, text))
}

/// A fixed-point number's value, read through the engine's steps.
fn fixed_value(mem: &dyn Memory, u: &Unity, fx: Fixed, at: Slot) -> Option<String> {
    let a = fixed_slot(mem, u, fx, at)?;
    let raw = i64::from_le_bytes(read(mem, a, 8)?.try_into().ok()?);
    Some(fixed_text(raw, fx.bits))
}

/// The asset a field of this type refers to, read through the engine's steps.
fn asset_ref(
    mem: &dyn Memory,
    u: &Unity,
    a: &dyn Assets,
    type_name: &str,
    at: Slot,
) -> Option<AssetRefView> {
    let r = a.reference(type_name)?;
    let steps = NamePath::parse_steps(r.steps).ok()?;
    let mut s = at;
    for st in &steps {
        s = u.il.step(mem, s, st)?;
    }
    let id = read(mem, s.addr, 8).map(|b| i64::from_le_bytes(b.try_into().unwrap()));
    let found = id.and_then(|i| a.get(i));
    Some(AssetRefView {
        kind: r.kind,
        steps: r.steps,
        name: found.map(|x| x.name.clone()),
        title: found.and_then(|x| x.title.clone()),
        class: found.map(|x| x.class.clone()).filter(|c| !c.is_empty()),
        id: id.map(|i| i.to_string()),
    })
}

/// A field (or an element shown like one) as the browser shows it.
pub(super) fn field_view(
    mem: &dyn Memory,
    u: &Unity,
    assets: Option<&dyn Assets>,
    name: String,
    offset: String,
    slot: Slot,
) -> BrowseField {
    let il = &u.il;
    let (type_name, value_type) = il.type_of(mem, slot.ty);
    let addr = slot.addr;
    let held = il.held(mem, slot.ty);
    let buffer = match held {
        Held::Struct(k) => il.fixed_buffer(mem, k),
        _ => None,
    };
    let points = match (held, buffer) {
        (_, Some((_, _, n))) => Some(format!(
            "{n} {}",
            if n == 1 { "element" } else { "elements" }
        )),
        (Held::Struct(k), None) => struct_text(mem, u, assets, addr as i64 - 0x10, k, slot.ctx),
        _ => None,
    };
    let points = points.or_else(|| {
        (held == Held::Object).then(|| {
            read_ptr(mem, addr)
                .filter(|&p| p != 0)
                .and_then(|p| Some((p, read_ptr(mem, p)?)))
                .and_then(|(p, k)| Some((p, k, il.class_name_at(mem, k)?)))
                .map_or("null".into(), |(p, k, (ns, n))| {
                    held_text(mem, il, p, k, &ns, &n)
                })
        })
    });
    let fixed = assets.and_then(|a| a.fixed(&type_name));
    let boolean = assets
        .and_then(|a| a.boolean(&type_name))
        .filter(|_| held != Held::Value);
    let inner = boolean.and_then(|st| boolean_value(mem, u, st, slot));
    let (value, choices) = if held == Held::Value {
        number(mem, u, slot, value_type)
    } else if let Some(fx) = fixed {
        (fixed_value(mem, u, fx, slot), Vec::new())
    } else if let Some((_, _, text)) = &inner {
        (text.clone(), bool_choices())
    } else {
        (None, Vec::new())
    };
    let asset = assets.and_then(|a| asset_ref(mem, u, a, &type_name, slot));
    // dowser's `fixed` is Q48.16 at the field itself; a boolean's integer, when it sits at
    // the field, is added to the address list as that integer.
    let value_type = match (fixed, &inner) {
        (Some(fx), _) if fx.bits == 16 && fixed_slot(mem, u, fx, slot) == Some(addr) => {
            Some("fixed")
        }
        (_, Some((s, ty, _))) if s.addr == addr => *ty,
        _ => value_type,
    };
    BrowseField {
        name,
        value,
        choices,
        open: held != Held::Value && points.as_deref() != Some("null"),
        points,
        asset,
        fixed,
        boolean: inner.is_some().then_some(boolean).flatten(),
        // A fixed buffer by what it holds (`byte[32]`), not the compiler's `<x>e__FixedBuffer`.
        r#type: buffer.map_or(type_name, |(ty, _, n)| {
            format!("{}[{n}]", il.type_of(mem, ty).0)
        }),
        value_type,
        offset,
        address: fmt_addr(addr),
    }
}

fn browse_slot(
    mem: &dyn Memory,
    u: &Unity,
    assets: Option<&dyn Assets>,
    path: String,
    at: Slot,
) -> Result<BrowseView> {
    let il = &u.il;
    let (type_name, value_type) = match il.object_in(mem, at).filter(|_| at.direct) {
        Some((_, k)) => (il.class_name_at(mem, k).unwrap_or_default().1, None),
        None => il.type_of(mem, at.ty),
    };
    let mut v = BrowseView {
        path,
        address: fmt_addr(at.addr),
        r#type: type_name,
        value_type,
        kind: "value",
        value: None,
        choices: Vec::new(),
        object: None,
        class: None,
        fields: Vec::new(),
        length: None,
        capacity: None,
        elements: Vec::new(),
        engine: assets.map(|a| a.engine()),
    };
    let field =
        |name: String, offset: String, slot: Slot| field_view(mem, u, assets, name, offset, slot);
    let fields = |base: i64, k: u64, ctx: u64| -> Vec<BrowseField> {
        il.instance_fields(mem, k)
            .into_iter()
            .map(|f| {
                let slot = Slot {
                    addr: (base + f.offset as i64) as u64,
                    ty: f.ty,
                    ctx,
                    direct: false,
                };
                field(step_name(&f.name), format!("0x{:x}", f.offset), slot)
            })
            .collect()
    };
    // What an engine adds besides the fields: a Quantum frame's components, a
    // component's collections.
    let members = |obj: u64, k: u64| -> Vec<BrowseField> {
        il.ext()
            .map(|e| e.members(il, mem, at.ctx, obj, k))
            .unwrap_or_default()
            .into_iter()
            .map(|m| BrowseField {
                name: m.name,
                r#type: m.ty,
                value_type: None,
                offset: String::new(),
                address: fmt_addr(m.slot.addr),
                value: None,
                choices: Vec::new(),
                points: Some(m.text),
                asset: None,
                fixed: None,
                boolean: None,
                open: m.open,
            })
            .collect()
    };
    // Elements shown like fields, `[i]` each, so numbers and assets edit in place.
    let element_fields = |items: Vec<(String, Slot)>, start: u64| -> Vec<BrowseField> {
        items
            .into_iter()
            .map(|(key, s)| {
                let off = s.addr.wrapping_sub(start);
                let offset = if off < 1 << 32 {
                    format!("0x{off:x}")
                } else {
                    String::new()
                };
                field(format!("[{key}]"), offset, s)
            })
            .collect()
    };
    // An engine's own slot (`PathExt`), such as a component storage: its elements.
    if let Some(els) = il
        .ext()
        .filter(|e| e.owns(at.ty))
        .and_then(|e| e.elements(il, mem, at, MAX_ELEMENTS))
    {
        v.kind = "array";
        v.r#type = els.ty;
        v.value_type = None;
        v.length = Some(els.len);
        // A list the engine lets the list editor change.
        if let Some(p) = il.ext().and_then(|e| e.list(il, mem, at)) {
            v.kind = "list";
            v.capacity = Some(p.capacity);
        }
        if els.as_fields {
            v.fields = element_fields(els.items, at.addr);
            return Ok(v);
        }
        v.elements = els
            .items
            .into_iter()
            .filter_map(|(index, s)| {
                Some(BrowseElement {
                    index: index.parse().ok()?,
                    address: fmt_addr(s.addr),
                    text: match il.held(mem, s.ty) {
                        Held::Struct(k) => summary(&fields(s.addr as i64 - 0x10, k, s.ctx)),
                        _ => None,
                    }
                    .unwrap_or_else(|| il.type_of(mem, s.ty).0),
                    open: true,
                })
            })
            .collect();
        return Ok(v);
    }
    match il.held_at(mem, at) {
        Held::Value => {
            (v.value, v.choices) = number(mem, u, at, value_type);
        }
        Held::Struct(k) => {
            if let Some((ty, size, len)) = il.fixed_buffer(mem, k) {
                v.kind = "array";
                v.r#type = format!("{}[{len}]", il.type_of(mem, ty).0);
                v.length = Some(len);
                let items = (0..len.min(MAX_ELEMENTS))
                    .map(|i| {
                        let s = Slot {
                            addr: at.addr + i * size,
                            ty,
                            ctx: at.ctx,
                            direct: false,
                        };
                        (i.to_string(), s)
                    })
                    .collect();
                v.fields = element_fields(items, at.addr);
                return Ok(v);
            }
            v.kind = "struct";
            let base = at.addr.wrapping_sub(0x10);
            v.fields = fields(base as i64, k, at.ctx);
            v.fields.extend(members(base, k));
        }
        Held::Object => {
            let obj = il.target(mem, at).unwrap_or(0);
            let Some(k) = (obj != 0)
                .then(|| read_ptr(mem, obj))
                .flatten()
                .filter(|&k| il.class_name_at(mem, k).is_some())
            else {
                v.kind = "null";
                return Ok(v);
            };
            let (ns, name) = il.class_name_at(mem, k).unwrap_or_default();
            v.object = Some(fmt_addr(obj));
            v.class = Some(if ns.is_empty() {
                name.clone()
            } else {
                format!("{ns}.{name}")
            });
            let generic = ns == "System.Collections.Generic";
            if generic && name == "Dictionary`2" {
                v.kind = "dictionary";
                v.length = il
                    .dict(mem, obj)
                    .ok()
                    .map(|d| d.count as u64)
                    .or_else(|| field_count(mem, il, obj, k));
            } else if (generic && name == "List`1") || name.ends_with("[]") {
                let array = name.ends_with("[]");
                v.kind = if array { "array" } else { "list" };
                let mut elements = Vec::new();
                for i in 0..MAX_ELEMENTS {
                    let Some(e) = il.step(mem, at, &Step::Index(i.to_string())) else {
                        break;
                    };
                    let held = il.held(mem, e.ty);
                    let text = match held {
                        Held::Object => read_ptr(mem, e.addr)
                            .filter(|&p| p != 0)
                            .and_then(|p| read_ptr(mem, p))
                            .and_then(|k| il.class_name_at(mem, k))
                            .map_or("null".into(), |(_, n)| n),
                        Held::Struct(k) => summary(&fields(e.addr as i64 - 0x10, k, e.ctx))
                            .unwrap_or_else(|| il.type_of(mem, e.ty).0),
                        Held::Value => number(mem, u, e, il.type_of(mem, e.ty).1)
                            .0
                            .unwrap_or_else(|| "?".into()),
                    };
                    elements.push(BrowseElement {
                        index: i,
                        address: fmt_addr(e.addr),
                        open: held != Held::Value && text != "null",
                        text,
                    });
                }
                if array {
                    v.length = read_ptr(mem, obj + 0x18);
                } else {
                    let p = il.list_parts(mem, obj);
                    v.length = p.map(|p| p.count);
                    v.capacity = p.map(|p| p.capacity);
                }
                v.elements = elements;
            } else {
                v.kind = "object";
                v.length = collection_count(mem, il, obj, k, &ns, &name);
                v.fields = fields(obj as i64, k, at.ctx);
                v.fields.extend(members(obj, k));
            }
        }
    }
    Ok(v)
}

/// What a reference field shows: how many a collection holds, else the object's class
/// without its generic arity (`HashSet`1` as `HashSet`).
fn held_text(mem: &dyn Memory, il: &Il2cpp, obj: u64, k: u64, ns: &str, name: &str) -> String {
    let count = |n: u64, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    if ns == "System" && name == "String" {
        return string_text(mem, obj).unwrap_or_else(|| "String".into());
    }
    let generic = ns == "System.Collections.Generic";
    let n = if generic && name == "List`1" {
        il.list_parts(mem, obj)
            .map(|p| count(p.count, "item", "items"))
    } else if name.ends_with("[]") {
        read_ptr(mem, obj + 0x18).map(|n| count(n, "element", "elements"))
    } else {
        let dict = generic && name == "Dictionary`2";
        dict.then(|| il.dict(mem, obj).ok().map(|d| d.count as u64))
            .flatten()
            .or_else(|| collection_count(mem, il, obj, k, ns, name))
            .map(|n| {
                if keyed(name) {
                    count(n, "entry", "entries")
                } else {
                    count(n, "item", "items")
                }
            })
    };
    n.unwrap_or_else(|| name.split('`').next().unwrap_or(name).to_string())
}

/// Most characters of a string shown.
const STRING_SHOWN: usize = 80;

/// A `System.String` as quoted text: its length at 0x10, UTF-16 from 0x14; a long one
/// cut short with `…`.
fn string_text(mem: &dyn Memory, obj: u64) -> Option<String> {
    let len = i32::from_le_bytes(read(mem, obj + 0x10, 4)?.try_into().ok()?);
    let len = usize::try_from(len).ok()?;
    let n = len.min(STRING_SHOWN);
    let b = if n == 0 {
        Vec::new()
    } else {
        read(mem, obj + 0x14, 2 * n as u64)?
    };
    let units: Vec<u16> = b
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    let s = String::from_utf16_lossy(&units);
    Some(format!("\"{s}{}\"", if len > n { "…" } else { "" }))
}

/// Sets and dictionaries hold entries; other collections items.
fn keyed(name: &str) -> bool {
    name.contains("Set") || name.contains("Dictionary")
}

/// How many a collection the browser has no reader for holds (a `HashSet`, a `Queue`, a
/// dictionary whose layout it does not know), from its count field. Only for the .NET
/// collections and generic classes, so a game's own `count` field is not taken for one.
fn collection_count(
    mem: &dyn Memory,
    il: &Il2cpp,
    obj: u64,
    k: u64,
    ns: &str,
    name: &str,
) -> Option<u64> {
    (ns.starts_with("System.Collections") || name.contains('`')).then_some(())?;
    field_count(mem, il, obj, k)
}

/// An `int` count field by its usual names. .NET's hashed collections count freed slots
/// in `_count` too, so `_freeCount` is taken off.
fn field_count(mem: &dyn Memory, il: &Il2cpp, obj: u64, k: u64) -> Option<u64> {
    let int = |name: &str| {
        let f = il
            .field_of(mem, k, name)
            .filter(|f| !f.is_static && f.offset >= 0)?;
        (il.type_of(mem, f.ty).1 == Some("int32")).then_some(())?;
        let b = read(mem, obj + f.offset as u64, 4)?;
        Some(i32::from_le_bytes(b.try_into().ok()?))
    };
    let n = ["_count", "count", "_size"].into_iter().find_map(int)?;
    u64::try_from(n - int("_freeCount").unwrap_or(0)).ok()
}

/// A struct field in one line, one level deep: its first asset names and numbers.
fn struct_text(
    mem: &dyn Memory,
    u: &Unity,
    assets: Option<&dyn Assets>,
    base: i64,
    k: u64,
    ctx: u64,
) -> Option<String> {
    let parts: Vec<String> =
        u.il.instance_fields(mem, k)
            .into_iter()
            .filter_map(|f| {
                let slot = Slot {
                    addr: (base + f.offset as i64) as u64,
                    ty: f.ty,
                    ctx,
                    direct: false,
                };
                if let Some(a) = assets.and_then(|a| asset_ref(mem, u, a, &f.type_name, slot)) {
                    return a.title.or(a.name);
                }
                if let Some(st) = assets.and_then(|a| a.boolean(&f.type_name))
                    && let Some((_, _, Some(v))) = boolean_value(mem, u, st, slot)
                {
                    return Some(format!("{} {v}", step_name(&f.name)));
                }
                let v = match u.il.held(mem, f.ty) {
                    Held::Value => number(mem, u, slot, f.value_type).0,
                    _ => None,
                }?;
                Some(format!("{} {v}", step_name(&f.name)))
            })
            .collect();
    pick(parts)
}

/// Up to `SUMMARY_PARTS` of a summary's parts, those that are not zero first (an unused
/// counter says nothing about the row), in their order.
fn pick(parts: Vec<String>) -> Option<String> {
    let zero = |p: &String| p.ends_with(" 0") || p.ends_with(" false");
    let mut kept: Vec<&String> = parts.iter().filter(|p| !zero(p)).collect();
    kept.extend(parts.iter().filter(|p| zero(p)));
    let mut kept: Vec<&String> = kept.into_iter().take(SUMMARY_PARTS).collect();
    kept.sort_by_key(|p| parts.iter().position(|q| std::ptr::eq(q, *p)));
    (!kept.is_empty()).then(|| {
        kept.iter()
            .map(|p| p.as_str())
            .collect::<Vec<_>>()
            .join(" · ")
    })
}

/// A struct element in one line: a few of its asset names and numbers.
fn summary(fields: &[BrowseField]) -> Option<String> {
    let parts: Vec<String> = fields
        .iter()
        .filter_map(|f| {
            f.asset
                .as_ref()
                .and_then(|a| a.title.clone().or_else(|| a.name.clone()))
                .or_else(|| f.value.as_ref().map(|v| format!("{} {v}", f.name)))
        })
        .collect();
    pick(parts)
}
