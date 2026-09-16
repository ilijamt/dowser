//! The structure dissector (feature `memory`): memory at one or more addresses read as
//! fields, guessed (`dissect.rs`) around the fields of a user structure. Structures are
//! plain data kept with the address list, like presets.

use serde::{Deserialize, Serialize};

use super::{Engine, Error, Result, fmt_addr};
use crate::dissect::{self, Field, FieldType, MAX_LEN, MAX_TEXT, Span};
use crate::location::{Location, read_ptr};
use crate::maps::Region;
use crate::memory::read_pages;
use crate::value::parse_hex;

const MAX_STRUCTS: usize = 64;
const MAX_FIELDS: usize = 256;
/// Most addresses compared side by side.
pub const MAX_COLUMNS: usize = 8;
const DEFAULT_LEN: usize = 256;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct StructField {
    /// Hex, from the structure's start.
    pub offset: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(rename = "type")]
    pub ty: FieldType,
    /// Bytes and strings: their size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<usize>,
    /// The structure a pointer leads to.
    #[serde(rename = "struct", default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct StructDef {
    pub name: String,
    pub fields: Vec<StructField>,
}

fn check_name(name: &str) -> std::result::Result<String, String> {
    let n = super::short_name(name, "structure").map_err(|e| e.message())?;
    if n.is_empty() {
        return Err("a structure needs a name".into());
    }
    Ok(n)
}

/// Checks a structure's fields and puts them in offset order, offsets written alike; and
/// their spans (pointers counted as 8 bytes, the largest they are).
fn check_fields(mut fields: Vec<StructField>) -> std::result::Result<Vec<StructField>, String> {
    if fields.len() > MAX_FIELDS {
        return Err(format!("a structure holds at most {MAX_FIELDS} fields"));
    }
    let mut spans = Vec::with_capacity(fields.len());
    for f in &mut fields {
        let off = parse_hex(f.offset.trim())
            .ok()
            .filter(|&o| o < MAX_LEN as u64)
            .ok_or_else(|| format!("{:?} is not an offset below {MAX_LEN:#x}", f.offset))?;
        f.offset = fmt_addr(off);
        f.name = super::short_name(&f.name, "field").map_err(|e| e.message())?;
        let size = if f.ty.variable() {
            let n = f
                .length
                .filter(|n| (1..=MAX_TEXT).contains(n))
                .ok_or_else(|| {
                    format!("field {}: give a length of 1 to {MAX_TEXT} bytes", f.offset)
                })?;
            Some(n)
        } else {
            None
        };
        f.length = size;
        if let Some(t) = &f.target {
            if f.ty != FieldType::Pointer {
                return Err(format!(
                    "field {}: only a pointer leads to a structure",
                    f.offset
                ));
            }
            f.target = Some(check_name(t)?);
        }
        let size = size.unwrap_or_else(|| f.ty.size(8));
        if off as usize + size > MAX_LEN {
            return Err(format!("field {} runs past {MAX_LEN:#x}", f.offset));
        }
        spans.push((off as usize, size));
    }
    let mut order: Vec<usize> = (0..fields.len()).collect();
    order.sort_by_key(|&i| spans[i].0);
    for w in order.windows(2) {
        let (a, b) = (spans[w[0]], spans[w[1]]);
        if a.0 + a.1 > b.0 {
            return Err(format!(
                "fields {} and {} overlap",
                fields[w[0]].offset, fields[w[1]].offset
            ));
        }
    }
    let mut slots: Vec<Option<StructField>> = fields.into_iter().map(Some).collect();
    Ok(order.into_iter().filter_map(|i| slots[i].take()).collect())
}

/// Checks the structures of saved list `file`.
pub(super) fn import_structs(list: Vec<StructDef>, file: &str) -> Result<Vec<StructDef>> {
    if list.len() > MAX_STRUCTS {
        return Err(Error::BadRequest(format!(
            "{file:?} holds more than {MAX_STRUCTS} structures"
        )));
    }
    let mut out: Vec<StructDef> = Vec::with_capacity(list.len());
    for s in list {
        let bad = |e: String| Error::BadRequest(format!("{file:?} structure {:?}: {e}", s.name));
        let name = check_name(&s.name).map_err(bad)?;
        let fields = check_fields(s.fields.clone()).map_err(bad)?;
        if out.iter().any(|q| q.name == name) {
            return Err(bad("named twice".into()));
        }
        out.push(StructDef { name, fields });
    }
    Ok(out)
}

/// The spans of a structure's fields, `ptr` the pointer size.
fn spans(def: &StructDef, ptr: usize) -> Vec<Span> {
    def.fields
        .iter()
        .map(|f| Span {
            offset: parse_hex(&f.offset).unwrap_or(0) as usize,
            size: f.length.unwrap_or_else(|| f.ty.size(ptr)),
            ty: f.ty,
        })
        .collect()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DissectRequest {
    pub addresses: Vec<String>,
    pub length: Option<usize>,
    #[serde(rename = "struct")]
    pub structure: Option<String>,
    /// Pointers followed from each address first: `[[address+o1]+o2]`.
    #[serde(default)]
    pub offsets: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Column {
    /// Where the structure starts; null when the address does not resolve.
    pub address: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Target {
    pub address: String,
    /// `code` (executable) or `data`.
    pub kind: &'static str,
    /// `module+offset` inside an image.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r#static: Option<String>,
    /// The IL2CPP class of the object it points to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub object: Option<String>,
    /// The IL2CPP class it is (an object's header word).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    /// A `System.String`'s text (its first 64 characters).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub string: Option<String>,
}

/// The text of the IL2CPP string object at `obj`: its length at 0x10, UTF-16 from 0x14.
fn il2cpp_string(mem: &dyn crate::memory::Memory, obj: u64) -> Option<String> {
    let mut n = [0u8; 4];
    if mem.read_at(obj + 0x10, &mut n) != 4 {
        return None;
    }
    let n = (i32::from_le_bytes(n).clamp(0, 64) as usize) * 2;
    let mut b = vec![0u8; n];
    let got = mem.read_at(obj + 0x14, &mut b) / 2 * 2;
    Some(crate::value::format_bytes(
        crate::value::ValueType::Utf16,
        &b[..got],
    ))
}

#[derive(Serialize)]
pub struct Cell {
    /// The value as the field's type; null where unreadable.
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<Target>,
}

#[derive(Serialize)]
pub struct Candidate {
    pub r#type: FieldType,
    pub text: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldView {
    pub offset: String,
    pub size: usize,
    pub r#type: FieldType,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// Fixed by the structure, not guessed.
    pub defined: bool,
    /// The structure a pointer leads to.
    #[serde(rename = "struct", skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// The bytes differ between the columns that resolve.
    pub differs: bool,
    /// Other readings of the first column's bytes.
    pub candidates: Vec<Candidate>,
    pub cells: Vec<Cell>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Dissection {
    pub pointer_size: usize,
    pub length: usize,
    pub columns: Vec<Column>,
    pub fields: Vec<FieldView>,
}

/// Where pointers may lead: the readable mappings, by start.
struct Mappings(Vec<Region>);

impl Mappings {
    fn at(&self, v: u64) -> Option<&Region> {
        let i = self.0.partition_point(|r| r.start <= v).checked_sub(1)?;
        let r = &self.0[i];
        (v < r.end && r.read).then_some(r)
    }

    fn is_ptr(&self, v: u64) -> bool {
        v >= 0x10000 && self.at(v).is_some()
    }
}

impl Engine {
    pub fn structs(&self) -> Vec<StructDef> {
        self.lock().structs.clone()
    }

    /// Creates or replaces structure `name`.
    pub fn set_struct(&self, name: &str, fields: Vec<StructField>) -> Result<()> {
        let name = check_name(name).map_err(Error::BadRequest)?;
        let fields = check_fields(fields).map_err(Error::BadRequest)?;
        let mut st = self.lock();
        st.target()?;
        let full = st.structs.len() >= MAX_STRUCTS;
        match st.structs.iter_mut().find(|s| s.name == name) {
            Some(s) => s.fields = fields,
            None if full => {
                return Err(Error::BadRequest(format!(
                    "at most {MAX_STRUCTS} structures"
                )));
            }
            None => st.structs.push(StructDef { name, fields }),
        }
        Ok(())
    }

    pub fn delete_struct(&self, name: &str) -> Result<()> {
        let name = check_name(name).map_err(Error::BadRequest)?;
        let mut st = self.lock();
        let n = st.structs.len();
        st.structs.retain(|s| s.name != name);
        if st.structs.len() == n {
            return Err(Error::NotFound(format!("no structure {name:?}")));
        }
        Ok(())
    }

    /// Reads the memory at each address as fields: the structure's where it names them,
    /// guessed from the first address that resolves elsewhere.
    pub fn dissect(&self, req: &DissectRequest) -> Result<Dissection> {
        if !(1..=MAX_COLUMNS).contains(&req.addresses.len()) {
            return Err(Error::BadRequest(format!(
                "give 1 to {MAX_COLUMNS} addresses"
            )));
        }
        if req.length.is_some_and(|n| !(1..=MAX_LEN).contains(&n)) {
            return Err(Error::BadRequest(format!(
                "the length must be 1 to {MAX_LEN} bytes"
            )));
        }
        let locs = req
            .addresses
            .iter()
            .map(|a| Location::parse(a, &[]))
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Error::BadRequest)?;
        let offsets = req
            .offsets
            .iter()
            .map(|o| {
                parse_hex(o.trim())
                    .map_err(|_| Error::BadRequest(format!("{o:?} is not a hex offset")))
            })
            .collect::<Result<Vec<u64>>>()?;
        let (mem, mods, unity, def, starts) = {
            let mut st = self.lock();
            let def = match &req.structure {
                Some(n) => Some(
                    st.structs
                        .iter()
                        .find(|s| &s.name == n)
                        .cloned()
                        .ok_or_else(|| Error::NotFound(format!("no structure {n:?}")))?,
                ),
                None => None,
            };
            let starts: Vec<Option<u64>> = locs
                .iter()
                .map(|l| {
                    let (mem, mut a, ptr) = st.resolve_expr(l).ok()?;
                    // A pointer field opened inline: `[[address+o1]+o2]`.
                    for &o in &offsets {
                        a = read_ptr(&*mem, a.checked_add(o)?, ptr).filter(|&p| p != 0)?;
                    }
                    Some(a)
                })
                .collect();
            let t = st.target_mut()?;
            let mods = t.modules(std::iter::empty()).clone();
            let unity = t.unity.as_ref().and_then(|c| c.detected());
            (t.mem.clone(), mods, unity, def, starts)
        };
        let ptr = mods.ptr_size;
        let spans = def.as_ref().map(|d| spans(d, ptr)).unwrap_or_default();
        let extent = spans.iter().map(|s| s.offset + s.size).max().unwrap_or(0);
        let len = req
            .length
            .unwrap_or_else(|| extent.next_multiple_of(8).max(DEFAULT_LEN))
            .min(MAX_LEN);

        let mut regions = mem
            .regions()
            .map_err(|e| Error::BadRequest(format!("reading the memory map: {e}")))?;
        regions.sort_by_key(|r| r.start);
        let maps = Mappings(regions);
        let bytes: Vec<Option<Vec<Option<u8>>>> = starts
            .iter()
            .map(|s| s.map(|a| read_pages(&*mem, a, len)))
            .collect();
        let first = bytes.iter().flatten().next();
        let empty = vec![None; len];
        let fields = dissect::layout(first.unwrap_or(&empty), ptr, &spans, &|v| maps.is_ptr(v));

        let target = |v: u64| -> Option<Target> {
            let r = maps.at(v).filter(|_| v >= 0x10000)?;
            let class = unity.as_ref().and_then(|u| u.class_near(&*mem, v));
            Some(Target {
                address: fmt_addr(v),
                kind: if r.exec { "code" } else { "data" },
                r#static: mods.static_name(v),
                string: class
                    .as_ref()
                    .filter(|c| !c.1 && c.0 == "System.String")
                    .and_then(|_| il2cpp_string(&*mem, v)),
                object: class.as_ref().filter(|c| !c.1).map(|c| c.0.clone()),
                class: class.filter(|c| c.1).map(|c| c.0),
            })
        };
        let fields = fields
            .iter()
            .map(|f| field_view(f, def.as_ref(), &bytes, first, ptr, &target))
            .collect();
        let columns = starts
            .iter()
            .map(|s| Column {
                address: s.map(fmt_addr),
                error: s.is_none().then(|| {
                    "does not resolve: a module is missing, or a pointer on the way is null or unreadable"
                        .into()
                }),
            })
            .collect();
        Ok(Dissection {
            pointer_size: ptr,
            length: len,
            columns,
            fields,
        })
    }
}

fn field_view(
    f: &Field,
    def: Option<&StructDef>,
    bytes: &[Option<Vec<Option<u8>>>],
    first: Option<&Vec<Option<u8>>>,
    ptr: usize,
    target: &dyn Fn(u64) -> Option<Target>,
) -> FieldView {
    let d = f.defined.and_then(|i| def?.fields.get(i));
    let cells: Vec<Cell> = bytes
        .iter()
        .map(|b| {
            let Some(b) = b else {
                return Cell {
                    text: None,
                    target: None,
                };
            };
            let text = dissect::text(b, f, f.ty, ptr);
            let tgt = match f.ty {
                FieldType::Pointer => text
                    .as_deref()
                    .and_then(|t| parse_hex(t).ok())
                    .and_then(target),
                _ => None,
            };
            Cell { text, target: tgt }
        })
        .collect();
    // Only readable values are compared: one address that cannot be read hides nothing.
    let spans: Vec<&[Option<u8>]> = bytes
        .iter()
        .flatten()
        .map(|b| &b[f.offset..f.offset + f.size])
        .filter(|s| s.iter().all(Option::is_some))
        .collect();
    let differs = spans.windows(2).any(|w| w[0] != w[1]);
    let candidates = first
        .map(|b| {
            dissect::candidates(b, f, ptr)
                .into_iter()
                .map(|(t, text)| Candidate { r#type: t, text })
                .collect()
        })
        .unwrap_or_default();
    FieldView {
        offset: fmt_addr(f.offset as u64),
        size: f.size,
        r#type: f.ty,
        name: d.map(|d| d.name.clone()).unwrap_or_default(),
        defined: d.is_some(),
        target: d.and_then(|d| d.target.clone()),
        differs,
        candidates,
        cells,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(offset: &str, ty: &str) -> StructField {
        StructField {
            offset: offset.into(),
            name: String::new(),
            ty: FieldType::parse(ty).unwrap(),
            length: None,
            target: None,
        }
    }

    #[test]
    fn fields_are_checked_and_sorted() {
        let f = check_fields(vec![field("50", "fixed"), field("0x8", "pointer")]).unwrap();
        assert_eq!(f[0].offset, "0x8");
        assert_eq!(f[1].offset, "0x50");
        assert!(check_fields(vec![field("0x0", "int64"), field("0x4", "int32")]).is_err());
        assert!(check_fields(vec![field("0x1000", "int8")]).is_err());
        assert!(check_fields(vec![field("0xffe", "int32")]).is_err());
        assert!(
            check_fields(vec![field("0x0", "utf8")]).is_err(),
            "no length"
        );
        let mut s = field("0x0", "utf8");
        s.length = Some(16);
        assert!(check_fields(vec![s]).is_ok());
        let mut p = field("0x0", "int32");
        p.target = Some("Other".into());
        assert!(
            check_fields(vec![p]).is_err(),
            "only pointers lead somewhere"
        );
        let mut p = field("0x0", "pointer");
        p.target = Some(" Other ".into());
        assert_eq!(
            check_fields(vec![p]).unwrap()[0].target.as_deref(),
            Some("Other")
        );
    }
}
