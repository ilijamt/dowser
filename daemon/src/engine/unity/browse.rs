//! The object browser: what a named path leads to, editing its
//! numbers and lists, the copies a game keeps of an object, and asset names from an
//! engine (`engines`).

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::{Choice, Unity, step_name};
use crate::engine::{Engine, Error, Result, fmt_addr};
use crate::engines::{Asset, Assets, Game};
use crate::il2cpp::{Held, Slot, read_ptr};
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
    fn assets(&self, mem: &dyn Memory, u: &Unity) -> std::result::Result<Arc<dyn Assets>, String> {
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
        let Root::Static { class, field } = &joined.root else {
            return Err(Error::BadRequest("the path has no start".into()));
        };
        let idx = u
            .class_index(class)
            .ok_or_else(|| Error::BadRequest(format!("no class {class:?} (or more than one)")))?;
        let k = il
            .class_ptr(m, idx)
            .ok_or_else(|| Error::BadRequest(format!("{class} is not loaded yet")))?;
        let mut at = il.static_slot(m, k, field).ok_or_else(|| {
            Error::BadRequest(format!(
                "{class} has no static field {field} with storage yet"
            ))
        })?;
        let mut holder = 0;
        let mut done = format!("{class}::{field}");
        for s in &joined.steps {
            let next = NamePath {
                root: joined.root.clone(),
                steps: vec![s.clone()],
            }
            .to_text();
            let step = &next[next.find("::").map_or(0, |i| i + 2 + field.len())..];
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
        })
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
        let regions = mem
            .regions()
            .map_err(|e| Error::BadRequest(format!("reading the memory map: {e}")))?;
        let is_ptr = |v: u64| {
            let i = regions.partition_point(|r| r.start <= v);
            v != 0 && i > 0 && v < regions[i - 1].end
        };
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
        parts: &crate::il2cpp::ListParts,
    ) -> Result<Vec<u64>> {
        let items = read(mem, parts.at(0), parts.count * parts.element).unwrap_or_default();
        let regions = mem
            .regions()
            .map_err(|e| Error::BadRequest(format!("reading the memory map: {e}")))?;
        let is_ptr = |v: u64| {
            let i = regions.partition_point(|r| r.start <= v);
            v != 0 && i > 0 && v < regions[i - 1].end
        };
        let version = parts.version_at.map(|v| v - obj);
        Ok(self
            .object_copies(mem, u, obj, version)?
            .into_iter()
            .filter(|&c| {
                c == obj
                    || u.il.list_parts(mem, c).is_some_and(|p| {
                        p.count == parts.count
                            && p.element == parts.element
                            && read(mem, p.at(0), p.count * p.element)
                                .is_some_and(|b| same(&items, &b, &is_ptr))
                    })
            })
            .collect())
    }

    /// Runs `plan` with the game paused (unless the user paused it) and writes what it
    /// returns: one set of writes per object, all planned before any is written.
    fn paused_writes(
        &self,
        mem: &Arc<dyn Memory>,
        u: &Unity,
        plan: impl FnOnce(&dyn Memory) -> Result<Vec<Writes>>,
    ) -> Result<Edited> {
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
        })
    }

    /// Writes the number (or enum name) a path leads to, and with `copies` the same place
    /// in every copy of the object holding it that still has the old value.
    pub fn unity_browse_edit(&self, e: &BrowseEdit) -> Result<Edited> {
        let w = self.walk_path(&e.path)?;
        let (mem, il) = (&*w.mem, &w.u.il);
        if il.held(mem, w.slot.ty) != Held::Value {
            return Err(Error::BadRequest(
                "only numbers and enums can be written; open the object to change its fields"
                    .into(),
            ));
        }
        let shape = il.shape(mem, w.slot.ty, 8);
        if shape.parts.len() != 1 {
            return Err(Error::BadRequest(format!(
                "values of type {} cannot be typed in",
                shape.name
            )));
        }
        let bytes = shape
            .encode(std::slice::from_ref(&e.value))
            .map_err(Error::BadRequest)?;
        let n = bytes.len() as u64;
        self.lock().idle()?;
        let objects = if e.copies && w.holder != 0 {
            self.object_copies(mem, &w.u, w.holder, None)?
        } else {
            vec![w.holder]
        };
        let off = w.slot.addr.wrapping_sub(w.holder);
        let slot = w.slot.addr;
        self.paused_writes(&w.mem, &w.u, |mem| {
            let old = read(mem, slot, n).ok_or_else(|| Error::BadRequest("unreadable".into()))?;
            Ok(objects
                .iter()
                .map(|&o| if o == 0 { slot } else { o.wrapping_add(off) })
                .filter(|&a| a == slot || read(mem, a, n).as_ref() == Some(&old))
                .map(|a| vec![(a, bytes.clone())])
                .collect())
        })
    }

    /// How many objects an edit with `copies` would write for what a path leads to: the
    /// object it holds (a list's, as a list edit finds them), or the object holding the
    /// value; 1 when it has no copies. A scan of writable memory, so asked on demand.
    pub fn unity_copies(&self, path: &str) -> Result<Copies> {
        let w = self.walk_path(path)?;
        let (mem, il) = (&*w.mem, &w.u.il);
        let held = (il.held(mem, w.slot.ty) == Held::Object)
            .then(|| read_ptr(mem, w.slot.addr))
            .flatten()
            .filter(|&o| o != 0);
        let count = match held {
            Some(o) => match il.list_parts(mem, o) {
                Some(p) => self.list_copies(mem, &w.u, o, &p)?.len(),
                None => self.object_copies(mem, &w.u, o, None)?.len(),
            },
            None if w.holder == 0 => 1,
            None => self.object_copies(mem, &w.u, w.holder, None)?.len(),
        };
        Ok(Copies { count })
    }

    /// Adds, removes or moves an element of the `List<T>` a path leads to, in the list and
    /// with `copies` in every copy of it with the same elements.
    pub fn unity_list_edit(&self, e: &ListEdit) -> Result<Edited> {
        let w = self.walk_path(&e.path)?;
        let (mem, il) = (&*w.mem, &w.u.il);
        let obj = (il.held(mem, w.slot.ty) == Held::Object)
            .then(|| read_ptr(mem, w.slot.addr))
            .flatten()
            .filter(|&o| o != 0)
            .ok_or_else(|| Error::BadRequest("the path does not lead to a list".into()))?;
        let parts = il.list_parts(mem, obj).ok_or_else(|| {
            Error::BadRequest(
                "only a List<T> can grow, shrink or be reordered (an array has a fixed length)"
                    .into(),
            )
        })?;
        self.lock().idle()?;
        let lists = if e.copies {
            self.list_copies(mem, &w.u, obj, &parts)?
        } else {
            vec![obj]
        };
        let u = w.u.clone();
        self.paused_writes(&w.mem, &w.u, |mem| {
            lists
                .iter()
                .map(|&l| {
                    list_plan(mem, &u, l, e).map_err(|m| {
                        Error::BadRequest(if l == obj {
                            m
                        } else {
                            format!("the copy at {}: {m}", fmt_addr(l))
                        })
                    })
                })
                .collect()
        })
    }
}

/// Two objects' bytes alike: equal words, or words that are pointers in both.
fn same(a: &[u8], b: &[u8], is_ptr: &dyn Fn(u64) -> bool) -> bool {
    if a.len() != b.len() {
        return false;
    }
    // The first 16 bytes are the class and the monitor.
    let start = 16.min(a.len());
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
    u: &Unity,
    obj: u64,
    e: &ListEdit,
) -> std::result::Result<Writes, String> {
    let p = u.il.list_parts(mem, obj).ok_or("not a list any more")?;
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
    w.push((p.size_at, (count as u32).to_le_bytes().to_vec()));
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
    Some(AssetRefView {
        kind: r.kind,
        steps: r.steps,
        name: id.and_then(|i| a.get(i)).map(|x| x.name.clone()),
        title: id.and_then(|i| a.get(i)).and_then(|x| x.title.clone()),
        id: id.map(|i| i.to_string()),
    })
}

fn browse_slot(
    mem: &dyn Memory,
    u: &Unity,
    assets: Option<&dyn Assets>,
    path: String,
    at: Slot,
) -> Result<BrowseView> {
    let il = &u.il;
    let (type_name, value_type) = il.type_of(mem, at.ty);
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
    let fields = |base: i64, k: u64| -> Vec<BrowseField> {
        il.instance_fields(mem, k)
            .into_iter()
            .map(|f| {
                let addr = (base + f.offset as i64) as u64;
                let slot = Slot { addr, ty: f.ty };
                let held = il.held(mem, f.ty);
                let points = (held == Held::Object).then(|| {
                    read_ptr(mem, addr)
                        .filter(|&p| p != 0)
                        .and_then(|p| read_ptr(mem, p))
                        .and_then(|k| il.class_name_at(mem, k))
                        .map_or("null".into(), |(_, n)| n)
                });
                let (value, choices) = if held == Held::Value {
                    number(mem, u, slot, f.value_type)
                } else {
                    (None, Vec::new())
                };
                let asset = assets.and_then(|a| asset_ref(mem, u, a, &f.type_name, slot));
                BrowseField {
                    name: step_name(&f.name),
                    value,
                    choices,
                    open: held != Held::Value && points.as_deref() != Some("null"),
                    points,
                    asset,
                    r#type: f.type_name,
                    value_type: f.value_type,
                    offset: format!("0x{:x}", f.offset),
                    address: fmt_addr(addr),
                }
            })
            .collect()
    };
    match il.held(mem, at.ty) {
        Held::Value => {
            (v.value, v.choices) = number(mem, u, at, value_type);
        }
        Held::Struct(k) => {
            v.kind = "struct";
            v.fields = fields(at.addr as i64 - 0x10, k);
        }
        Held::Object => {
            let obj = read_ptr(mem, at.addr).unwrap_or(0);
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
                v.length = il.dict(mem, obj).ok().map(|d| d.count as u64);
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
                        Held::Struct(k) => summary(&fields(e.addr as i64 - 0x10, k))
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
                v.fields = fields(obj as i64, k);
            }
        }
    }
    Ok(v)
}

/// A struct element in one line: its first few asset names and numbers.
fn summary(fields: &[BrowseField]) -> Option<String> {
    let parts: Vec<String> = fields
        .iter()
        .filter_map(|f| {
            f.asset
                .as_ref()
                .and_then(|a| a.title.clone().or_else(|| a.name.clone()))
                .or_else(|| f.value.as_ref().map(|v| format!("{} {v}", f.name)))
        })
        .take(SUMMARY_PARTS)
        .collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}
