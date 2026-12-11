//! .NET `Dictionary<TKey, TValue>` objects: read
//! through the runtime's own field and class data, and changed by key.

use super::{ARRAY_DATA, ARRAY_LEN, Il2cpp, MemExt, OBJECT_HEADER, et, read_ptr, u32_at, u64_at};
use crate::memory::Memory;
use crate::value::{ValueType, format_bytes, parse_bytes};

/// IL2CPP counts a boxed value type's object header in its field offsets.
const BOXED_HEADER: i32 = OBJECT_HEADER as i32;
/// More entries than a dictionary worth editing by hand has.
pub const MAX_ENTRIES: usize = 1 << 16;

/// One number in a key or value: the whole of a number or enum, a field of a struct.
#[derive(Clone, Debug)]
pub struct Part {
    pub name: String,
    /// From the start of the key or value.
    pub offset: usize,
    pub kind: u8,
    pub ty: ValueType,
    /// An enum's named values.
    pub choices: Vec<(String, i64)>,
}

/// A key's or value's type; no parts when it is not made of numbers (a reference, a
/// string, a nested struct), which can only be shown.
#[derive(Clone, Debug)]
pub struct Shape {
    pub name: String,
    pub parts: Vec<Part>,
    pub size: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub hash: i32,
    pub next: i32,
    pub key: Vec<u8>,
    pub value: Vec<u8>,
}

impl Entry {
    /// Not a removed entry: .NET Core keeps those in the array, on its free list, with
    /// `next` at -2 or below (and the key left in place when it holds no references).
    pub fn live(&self) -> bool {
        self.next >= -1
    }
}

/// Offsets in the dictionary object.
#[derive(Clone, Debug)]
struct Fields {
    buckets: u64,
    entries: u64,
    count: u64,
    free_count: u64,
    version: u64,
    comparer: u64,
}

/// What the dictionary object's own fields hold now.
#[derive(Clone, Debug)]
pub struct Storage {
    buckets: u64,
    /// The entries array object.
    pub array: u64,
    n_buckets: usize,
    pub capacity: usize,
    /// Entries in use in the array, removed ones included.
    pub count: usize,
    pub free_count: i32,
    version: i32,
    comparer: u64,
}

impl Fields {
    /// The storage, refused past `max` entries.
    fn storage(&self, mem: &dyn Memory, obj: u64, max: usize) -> Result<Storage, String> {
        let top = [
            self.buckets,
            self.entries,
            self.count,
            self.free_count,
            self.version,
            self.comparer,
        ]
        .into_iter()
        .max()
        .unwrap_or(0);
        let o = mem
            .bytes(obj, top as usize + 8)
            .ok_or("the Dictionary is not readable")?;
        let (buckets, array) = (u64_at(&o, self.buckets), u64_at(&o, self.entries));
        if array == 0 || buckets == 0 {
            return Err("this Dictionary has no storage yet (the game has not added to it)".into());
        }
        let len = |a: u64, what: &str| {
            let n = read_ptr(mem, a + ARRAY_LEN)
                .ok_or_else(|| format!("the {what}' length is not readable"))?;
            usize::try_from(n)
                .ok()
                .filter(|&n| n <= max)
                .ok_or_else(|| format!("the {what} hold {n}, more than the {max} dowser reads"))
        };
        let capacity = len(array, "entries")?;
        let n_buckets = len(buckets, "buckets")?;
        if n_buckets == 0 {
            return Err("the dictionary has no buckets".into());
        }
        let count = u32_at(&o, self.count) as i32;
        if count < 0 || count as usize > capacity {
            return Err(format!("the count {count} does not fit the array"));
        }
        Ok(Storage {
            buckets,
            array,
            n_buckets,
            capacity,
            count: count as usize,
            free_count: u32_at(&o, self.free_count) as i32,
            version: u32_at(&o, self.version) as i32,
            comparer: u64_at(&o, self.comparer),
        })
    }
}

#[derive(Clone, Debug)]
pub struct Dict {
    pub address: u64,
    pub klass: u64,
    pub name: String,
    f: Fields,
    /// What the object's fields held when it was read.
    pub st: Storage,
    /// The most entries read (`MAX_ENTRIES` unless asked otherwise).
    max: usize,
    pub entry_size: usize,
    hash_off: usize,
    next_off: usize,
    key_off: usize,
    pub value_off: usize,
    pub key: Shape,
    pub value: Shape,
    /// The value's `Il2CppType`, for a path that goes on from it.
    pub value_ty: u64,
}

/// What a planned change writes.
pub type Writes = Vec<(u64, Vec<u8>)>;

fn element(kind: u8) -> Option<ValueType> {
    Some(match kind {
        et::BOOLEAN | et::U1 => ValueType::Uint8,
        et::I1 => ValueType::Int8,
        et::CHAR | et::U2 => ValueType::Uint16,
        et::I2 => ValueType::Int16,
        et::I4 => ValueType::Int32,
        et::U4 => ValueType::Uint32,
        et::I8 => ValueType::Int64,
        et::U8 => ValueType::Uint64,
        et::R4 => ValueType::Float32,
        et::R8 => ValueType::Float64,
        _ => return None,
    })
}

/// A plain number's names: `false` and `true` for a bool.
fn plain_choices(kind: u8) -> Vec<(String, i64)> {
    if kind == et::BOOLEAN {
        vec![("false".into(), 0), ("true".into(), 1)]
    } else {
        Vec::new()
    }
}

fn is_int(kind: u8) -> bool {
    matches!(kind, et::BOOLEAN..=et::U8)
}

impl Part {
    fn size(&self) -> usize {
        self.ty.size()
    }

    fn bytes<'a>(&self, b: &'a [u8]) -> &'a [u8] {
        &b[self.offset..self.offset + self.size()]
    }

    /// The part as a sign-extended integer (integers only).
    fn int(&self, b: &[u8]) -> i64 {
        let mut w = [0u8; 8];
        let s = self.bytes(b);
        w[..s.len()].copy_from_slice(s);
        let u = u64::from_le_bytes(w);
        let bits = 64 - 8 * s.len() as u32;
        match self.ty {
            ValueType::Int8 | ValueType::Int16 | ValueType::Int32 | ValueType::Int64 => {
                ((u << bits) as i64) >> bits
            }
            _ => u as i64,
        }
    }

    /// The bits a value of this size holds.
    fn mask(&self) -> u64 {
        u64::MAX >> (64 - 8 * self.size() as u32)
    }

    /// The single-bit names of a flags enum (one whose non-zero values are all powers of
    /// two, at least two of them), lowest bit first; empty for any other part.
    fn flags(&self) -> Vec<(&str, u64)> {
        if !is_int(self.kind) {
            return Vec::new();
        }
        let mut f: Vec<_> = self
            .choices
            .iter()
            .filter(|(_, v)| *v != 0)
            .map(|(n, v)| (n.as_str(), *v as u64))
            .collect();
        if f.len() < 2
            || !f
                .iter()
                .all(|(_, v)| (*v as i64) > 0 && v.is_power_of_two())
        {
            return Vec::new();
        }
        f.sort_by_key(|(_, v)| *v);
        f
    }

    /// The number, or the enum name for it; a flags enum's combination as its names
    /// joined by ` | `, a bit without a name in hex (`Used | 0x40`).
    pub fn text(&self, b: &[u8]) -> String {
        let n = format_bytes(self.ty, self.bytes(b));
        if !is_int(self.kind) {
            return n;
        }
        if let Some((name, _)) = self.choices.iter().find(|(_, v)| *v == self.int(b)) {
            return name.clone();
        }
        let mut rest = self.int(b) as u64 & self.mask();
        let mut names = Vec::new();
        for (name, bit) in self.flags() {
            if rest & bit != 0 {
                names.push(name.to_string());
                rest &= !bit;
            }
        }
        if names.is_empty() {
            return n;
        }
        if rest != 0 {
            names.push(format!("0x{rest:x}"));
        }
        names.join(" | ")
    }

    /// The bytes for `s`: a number, one of the enum's names, or for a flags enum names
    /// and numbers joined by `|`.
    fn encode(&self, s: &str) -> Result<Vec<u8>, String> {
        let one = |s: &str| -> Result<Vec<u8>, String> {
            if let Some((_, v)) = self.choices.iter().find(|(n, _)| n == s) {
                return Ok(v.to_le_bytes()[..self.size()].to_vec());
            }
            parse_bytes(self.ty, s).map_err(|e| format!("{}: {e}", self.name))
        };
        let s = s.trim();
        if !s.contains('|') || self.flags().is_empty() {
            return one(s);
        }
        let mut v = 0u64;
        for t in s.split('|') {
            let mut w = [0u8; 8];
            let b = one(t.trim())?;
            w[..b.len()].copy_from_slice(&b);
            v |= u64::from_le_bytes(w);
        }
        Ok(v.to_le_bytes()[..self.size()].to_vec())
    }
}

impl Shape {
    fn opaque(name: String, size: usize) -> Self {
        Self {
            name,
            parts: Vec::new(),
            size,
        }
    }

    /// The bytes that tell two keys apart: the parts, or all of it.
    fn identity(&self, b: &[u8]) -> Vec<u8> {
        if self.parts.is_empty() {
            return b.to_vec();
        }
        self.parts
            .iter()
            .flat_map(|p| p.bytes(b).to_vec())
            .collect()
    }

    pub fn text(&self, b: &[u8]) -> String {
        if self.parts.is_empty() {
            return b
                .iter()
                .map(|x| format!("{x:02x}"))
                .collect::<Vec<_>>()
                .join(" ");
        }
        self.parts
            .iter()
            .map(|p| p.text(b))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Each part as a number (enum names as their value), for a form.
    pub fn numbers(&self, b: &[u8]) -> Vec<String> {
        self.parts
            .iter()
            .map(|p| format_bytes(p.ty, p.bytes(b)))
            .collect()
    }

    /// A key as the editor names an entry: its parts, or the raw bytes in hex when it has
    /// none (a reference, such as a string), so entries with such keys can still be set.
    pub fn key_parts(&self, b: &[u8]) -> Vec<String> {
        if self.parts.is_empty() {
            return vec![self.text(b)];
        }
        self.numbers(b)
    }

    /// The bytes of a key given as `key_parts` gives it.
    pub fn encode_key(&self, parts: &[String]) -> Result<Vec<u8>, String> {
        if let ([hex], true) = (parts, self.parts.is_empty()) {
            let b = hex
                .split_whitespace()
                .map(|x| u8::from_str_radix(x, 16))
                .collect::<Result<Vec<u8>, _>>()
                .map_err(|_| format!("a {} key is given as its bytes in hex", self.name))?;
            if b.len() != self.size {
                return Err(format!("a {} key is {} bytes", self.name, self.size));
            }
            return Ok(b);
        }
        self.encode(parts)
    }

    /// The bytes for one string per part.
    pub fn encode(&self, parts: &[String]) -> Result<Vec<u8>, String> {
        if self.parts.is_empty() {
            return Err(format!("values of type {} cannot be typed in", self.name));
        }
        if parts.len() != self.parts.len() {
            return Err(format!(
                "{} needs {} part(s), got {}",
                self.name,
                self.parts.len(),
                parts.len()
            ));
        }
        let mut b = vec![0u8; self.size];
        for (p, s) in self.parts.iter().zip(parts) {
            let v = p.encode(s)?;
            b[p.offset..p.offset + v.len()].copy_from_slice(&v);
        }
        Ok(b)
    }
}

/// A rule for a key's hash code.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Rule {
    /// .NET's `GetHashCode` of a lone number or enum.
    Net,
    /// The parts shifted left by these bits and added.
    Shifts([u32; 4]),
}

fn net_hash(p: &Part, b: &[u8]) -> Option<u32> {
    let v = p.int(b);
    Some(match p.ty {
        ValueType::Int8 => (v as i32 ^ ((v as i32) << 8)) as u32,
        ValueType::Int16 => (v as u16 as u32) | ((v as i32) << 16) as u32,
        // char: value | value << 16; ushort: the value
        ValueType::Uint16 if p.kind == et::CHAR => (v as u32) | ((v as u32) << 16),
        ValueType::Int64 | ValueType::Uint64 => (v as u64 as u32) ^ ((v as u64 >> 32) as u32),
        _ if is_int(p.kind) => v as u32,
        _ => return None,
    })
}

impl Shape {
    fn rules(&self) -> Vec<(Rule, bool)> {
        let ints = !self.parts.is_empty()
            && self.parts.len() <= 4
            && self.parts.iter().all(|p| is_int(p.kind) && p.size() <= 4);
        let mut rules = Vec::new();
        if self.parts.len() == 1 && is_int(self.parts[0].kind) {
            rules.push(Rule::Net);
        }
        if ints {
            let n = self.parts.len() as u32;
            for code in 0..4u32.pow(n) {
                let mut s = [0u32; 4];
                for (i, x) in s.iter_mut().enumerate().take(n as usize) {
                    *x = 8 * ((code / 4u32.pow(i as u32)) % 4);
                }
                rules.push(Rule::Shifts(s));
            }
        }
        rules
            .into_iter()
            .flat_map(|r| [(r, false), (r, true)])
            .collect()
    }

    fn hash(&self, (rule, mask): (Rule, bool), b: &[u8]) -> Option<i32> {
        let h = match rule {
            Rule::Net => net_hash(&self.parts[0], b)?,
            Rule::Shifts(s) => self
                .parts
                .iter()
                .zip(s)
                .fold(0u32, |h, (p, s)| h.wrapping_add((p.int(b) as u32) << s)),
        };
        Some(if mask { h & 0x7fff_ffff } else { h } as i32)
    }
}

impl Il2cpp {
    /// A key's or value's shape, from its `Il2CppType` and the room it has in an entry;
    /// kept per type and room once the classes it needs are loaded.
    pub fn shape(&self, mem: &dyn Memory, ty: u64, size: usize) -> Shape {
        if let Some(s) = self.cache.shapes.lock().unwrap().get(&(ty, size)) {
            return s.clone();
        }
        let (s, keep) = self.read_shape(mem, ty, size);
        if keep {
            self.cache
                .shapes
                .lock()
                .unwrap()
                .insert((ty, size), s.clone());
        }
        s
    }

    /// An enum's class and its named values, for a value type defined at `def`.
    fn enum_at(&self, mem: &dyn Memory, def: u64) -> Option<super::EnumValues> {
        let i = self.def_index(def)?;
        self.enum_values(mem, self.class_ptr(mem, i)?, i)
    }

    /// `shape`, and whether it may be kept: not when a class it needs is not loaded yet.
    fn read_shape(&self, mem: &dyn Memory, ty: u64, size: usize) -> (Shape, bool) {
        let name = self.type_of(mem, ty).0;
        let Some((kind, data)) = self.type_kind(mem, ty) else {
            return (Shape::opaque(name, size), false);
        };
        if let Some(t) = element(kind) {
            let s = Shape {
                name,
                parts: vec![Part {
                    name: "value".into(),
                    offset: 0,
                    kind,
                    ty: t,
                    choices: plain_choices(kind),
                }],
                size,
            };
            return (s, true);
        }
        if kind != et::VALUETYPE {
            return (Shape::opaque(name, size), true);
        }
        // A value type: an enum, or a struct of numbers and enums.
        let class = self
            .def_index(data)
            .and_then(|i| Some((i, self.class_ptr(mem, i)?)))
            .and_then(|(i, k)| Some((i, k, self.info(mem, k)?)));
        let Some((index, k, c)) = class else {
            return (Shape::opaque(name, size), false);
        };
        (self.value_shape(mem, name, index, k, &c, size), true)
    }

    fn value_shape(
        &self,
        mem: &dyn Memory,
        name: String,
        index: usize,
        k: u64,
        c: &super::ClassInfo,
        size: usize,
    ) -> Shape {
        if let Some((k, choices)) = self.enum_values(mem, k, index) {
            return match element(k) {
                Some(t) => Shape {
                    name,
                    parts: vec![Part {
                        name: "value".into(),
                        offset: 0,
                        kind: k,
                        ty: t,
                        choices,
                    }],
                    size,
                },
                None => Shape::opaque(name, size),
            };
        }
        let mut parts = Vec::new();
        for f in c.fields.iter().filter(|f| !f.is_static && !f.literal) {
            let off = f.offset - BOXED_HEADER;
            let Some((k, d)) = self.type_kind(mem, f.ty) else {
                return Shape::opaque(name, size);
            };
            let (k, choices) = if element(k).is_some() {
                (k, plain_choices(k))
            } else {
                let e = (k == et::VALUETYPE).then(|| self.enum_at(mem, d)).flatten();
                match e {
                    Some(v) => v,
                    None => return Shape::opaque(name, size),
                }
            };
            let Some(t) = element(k) else {
                return Shape::opaque(name, size);
            };
            if off < 0 || off as usize + t.size() > size {
                return Shape::opaque(name, size);
            }
            parts.push(Part {
                name: f.name.clone(),
                offset: off as usize,
                kind: k,
                ty: t,
                choices,
            });
        }
        if parts.is_empty() {
            return Shape::opaque(name, size);
        }
        Shape { name, parts, size }
    }

    /// The dictionary object at `obj`; its layout is worked out once per class.
    pub fn dict(&self, mem: &dyn Memory, obj: u64) -> Result<Dict, String> {
        self.dict_up_to(mem, obj, MAX_ENTRIES)
    }

    /// `dict` for a table larger than one worth editing by hand: at most `max` entries.
    pub fn dict_up_to(&self, mem: &dyn Memory, obj: u64, max: usize) -> Result<Dict, String> {
        let k =
            read_ptr(mem, obj).ok_or_else(|| format!("0x{obj:x} is not a Dictionary object"))?;
        let cached = self.cache.dicts.lock().unwrap().get(&k).cloned();
        if let Some(mut d) = cached {
            d.address = obj;
            d.max = max;
            d.load(mem)?;
            return Ok(d);
        }
        let d = self.dict_layout(mem, obj, max)?;
        self.cache.dicts.lock().unwrap().insert(k, d.clone());
        Ok(d)
    }

    fn dict_layout(&self, mem: &dyn Memory, obj: u64, max: usize) -> Result<Dict, String> {
        let not = || format!("0x{obj:x} is not a Dictionary object");
        let k = read_ptr(mem, obj).ok_or_else(not)?;
        let c = self.info(mem, k).ok_or_else(not)?;
        if !c.is_generic("Dictionary`2") {
            return Err(format!(
                "0x{obj:x} is a {}, not a Dictionary",
                c.name.full()
            ));
        }
        let field = |names: [&str; 2]| {
            c.fields
                .iter()
                .find(|f| !f.is_static && names.contains(&f.name.as_str()))
                .map(|f| f.offset as u64)
                .ok_or_else(|| format!("this Dictionary has no {} field", names[0]))
        };
        let f = Fields {
            buckets: field(["_buckets", "buckets"])?,
            entries: field(["_entries", "entries"])?,
            count: field(["_count", "count"])?,
            free_count: field(["_freeCount", "freeCount"])?,
            version: field(["_version", "version"])?,
            comparer: field(["_comparer", "comparer"])?,
        };
        let st = f.storage(mem, obj, max)?;
        let array = st.array;
        let ak = read_ptr(mem, array).ok_or("the entries array could not be read")?;
        let (ek, esize) = self
            .info(mem, ak)
            .ok_or("the entries array has no class")?
            .element;
        let esize = Some(esize as usize)
            .filter(|&s| (8..=4096).contains(&s))
            .ok_or("the entries' size is not readable")?;
        let ec = self
            .info(mem, ek)
            .ok_or("the entries' class is not readable")?;
        let entry_field = |n: &str| {
            ec.fields
                .iter()
                .find(|x| !x.is_static && x.name == n)
                .map(|x| (x.offset - BOXED_HEADER, x.ty))
                .filter(|(o, _)| *o >= 0 && (*o as usize) < esize)
                .ok_or_else(|| format!("the entries have no {n} field"))
        };
        let (hash_off, _) = entry_field("hashCode")?;
        let (next_off, _) = entry_field("next")?;
        let (key_off, key_ty) = entry_field("key")?;
        let (value_off, value_ty) = entry_field("value")?;
        let mut offs = [hash_off, next_off, key_off, value_off].map(|x| x as usize);
        offs.sort();
        let room = |at: i32| {
            let at = at as usize;
            offs.iter().find(|&&o| o > at).copied().unwrap_or(esize) - at
        };
        let key = self.shape(mem, key_ty, room(key_off));
        let value = self.shape(mem, value_ty, room(value_off));
        Ok(Dict {
            address: obj,
            klass: k,
            name: format!("Dictionary<{}, {}>", key.name, value.name),
            f,
            st,
            max,
            entry_size: esize,
            hash_off: hash_off as usize,
            next_off: next_off as usize,
            key_off: key_off as usize,
            value_off: value_off as usize,
            key,
            value,
            value_ty,
        })
    }
}

/// What to change.
pub enum Change<'a> {
    Set {
        key: &'a [String],
        value: &'a [String],
    },
    Add {
        key: &'a [String],
        value: &'a [String],
    },
    Remove {
        key: &'a [String],
    },
}

impl Dict {
    /// Entries in the dictionary: those in use less the removed ones.
    pub fn live_count(&self) -> usize {
        self.st
            .count
            .saturating_sub(usize::try_from(self.st.free_count).unwrap_or(0))
    }

    /// Offset of `_entries` in the object.
    pub fn entries_field(&self) -> u64 {
        self.f.entries
    }

    /// Reads the object's own fields again: storage, count, version.
    fn load(&mut self, mem: &dyn Memory) -> Result<(), String> {
        self.st = self.f.storage(mem, self.address, self.max)?;
        Ok(())
    }

    /// The entry with key `text`: parts separated by commas (enum names or numbers),
    /// missing parts 0.
    pub fn find_key(&self, mem: &dyn Memory, text: &str) -> Option<usize> {
        let mut parts: Vec<String> = text.split(',').map(|p| p.trim().to_string()).collect();
        if parts.len() > self.key.parts.len() {
            return None;
        }
        parts.resize(self.key.parts.len(), "0".into());
        let k = self.key.encode(&parts).ok()?;
        self.find(&self.entries(mem).ok()?, &k)
    }

    fn entry_at(&self, i: usize) -> u64 {
        self.st.array + ARRAY_DATA + (i * self.entry_size) as u64
    }

    /// The address of entry `i`'s value.
    pub fn value_at(&self, i: usize) -> u64 {
        self.entry_at(i) + self.value_off as u64
    }

    /// The array's entries in use, in order, removed ones included (see `Entry::live`):
    /// an entry's place is its index here.
    pub fn entries(&self, mem: &dyn Memory) -> Result<Vec<Entry>, String> {
        let b = mem
            .bytes(self.entry_at(0), self.st.count * self.entry_size)
            .ok_or("the entries could not be read")?;
        Ok(b.chunks_exact(self.entry_size)
            .map(|e| Entry {
                hash: u32_at(e, self.hash_off as u64) as i32,
                next: u32_at(e, self.next_off as u64) as i32,
                key: e[self.key_off..self.key_off + self.key.size].to_vec(),
                value: e[self.value_off..self.value_off + self.value.size].to_vec(),
            })
            .collect())
    }

    /// The keys, to tell two copies of one dictionary apart.
    pub fn key_set(&self, entries: &[Entry]) -> Vec<Vec<u8>> {
        let mut k: Vec<Vec<u8>> = entries
            .iter()
            .filter(|e| e.live())
            .map(|e| self.key.identity(&e.key))
            .collect();
        k.sort();
        k
    }

    /// The entries' keys and values, sorted: alike for two dictionaries holding the same.
    pub fn contents(&self, entries: &[Entry]) -> Vec<(Vec<u8>, Vec<u8>)> {
        let mut c: Vec<_> = entries
            .iter()
            .filter(|e| e.live())
            .map(|e| (self.key.identity(&e.key), self.value.identity(&e.value)))
            .collect();
        c.sort();
        c
    }

    /// The value bytes of the entry with `key`, when there is one.
    pub fn value_of(&self, entries: &[Entry], key: &[String]) -> Option<Vec<u8>> {
        let i = self.find(entries, &self.key.encode_key(key).ok()?)?;
        Some(self.value.identity(&entries[i].value))
    }

    /// The value of the entry with `key` (parts as numbers), when there is one.
    pub fn value_parts(&self, entries: &[Entry], key: &[String]) -> Option<Vec<String>> {
        let i = self.find(entries, &self.key.encode_key(key).ok()?)?;
        Some(self.value.numbers(&entries[i].value))
    }

    fn find(&self, entries: &[Entry], key: &[u8]) -> Option<usize> {
        let id = self.key.identity(key);
        entries
            .iter()
            .position(|e| e.live() && self.key.identity(&e.key) == id)
    }

    /// The hash code for a new key: every rule that fits all entries must agree on it.
    fn hash_for(&self, entries: &[Entry], key: &[u8]) -> Result<i32, String> {
        let rules = self.key.rules();
        if rules.is_empty() {
            return Err(format!(
                "keys of type {} cannot be added: their hash code is not known",
                self.key.name
            ));
        }
        let fitting: Vec<_> = if entries.is_empty() {
            if self.st.comparer != 0 || !rules.iter().any(|r| r.0 == Rule::Net) {
                return Err(
                    "the dictionary is empty, so the rule for its hash codes cannot be checked"
                        .into(),
                );
            }
            vec![(Rule::Net, false)]
        } else {
            rules
                .into_iter()
                .filter(|&r| {
                    entries
                        .iter()
                        .all(|e| self.key.hash(r, &e.key) == Some(e.hash))
                })
                .collect()
        };
        let hashes: Vec<i32> = fitting
            .iter()
            .filter_map(|&r| self.key.hash(r, key))
            .collect();
        match hashes.first() {
            None => Err("no known rule gives the hash codes of the entries there".into()),
            Some(&h) if hashes.iter().all(|&x| x == h) => Ok(h),
            Some(_) => Err(
                "the entries there do not tell how this key's hash code is made (its parts \
                 differ from every entry's)"
                    .into(),
            ),
        }
    }

    /// Entries, buckets, count and version for `entries`, in this order.
    fn rebuild(&self, entries: &[Entry]) -> Writes {
        let mut buckets = vec![0i32; self.st.n_buckets];
        let mut w = Writes::new();
        for (i, e) in entries.iter().enumerate() {
            let b = (e.hash as u32 as usize) % self.st.n_buckets;
            let mut x = vec![0u8; self.entry_size];
            x[self.hash_off..self.hash_off + 4].copy_from_slice(&e.hash.to_le_bytes());
            x[self.next_off..self.next_off + 4].copy_from_slice(&(buckets[b] - 1).to_le_bytes());
            x[self.key_off..self.key_off + e.key.len()].copy_from_slice(&e.key);
            x[self.value_off..self.value_off + e.value.len()].copy_from_slice(&e.value);
            buckets[b] = i as i32 + 1;
            w.push((self.entry_at(i), x));
        }
        for i in entries.len()..self.st.count {
            w.push((self.entry_at(i), vec![0u8; self.entry_size]));
        }
        w.push((
            self.st.buckets + ARRAY_DATA,
            buckets.iter().flat_map(|b| b.to_le_bytes()).collect(),
        ));
        w.push((
            self.address + self.f.count,
            (entries.len() as i32).to_le_bytes().to_vec(),
        ));
        w.push((
            self.address + self.f.version,
            self.st.version.wrapping_add(1).to_le_bytes().to_vec(),
        ));
        w
    }

    /// A value from its parts, missing parts 0, like a key's.
    fn value_bytes(&self, parts: &[String]) -> Result<Vec<u8>, String> {
        let mut parts: Vec<String> = parts.iter().map(|p| p.trim().to_string()).collect();
        if parts.len() < self.value.parts.len() {
            parts.resize(self.value.parts.len(), "0".into());
        }
        let mut v = self.value.encode(&parts)?;
        v.resize(self.value.size, 0);
        Ok(v)
    }

    /// The writes `change` makes to this dictionary, holding `entries`.
    pub fn plan(&self, entries: &[Entry], change: &Change) -> Result<Writes, String> {
        let structural = !matches!(change, Change::Set { .. });
        if structural && self.st.free_count != 0 {
            return Err(
                "this dictionary has removed entries in it; adding or removing is not supported"
                    .into(),
            );
        }
        match *change {
            Change::Set { key, value } => {
                let k = self.key.encode_key(key)?;
                let i = self
                    .find(entries, &k)
                    .ok_or("that key is not in the dictionary")?;
                let v = self.value_bytes(value)?;
                Ok(vec![(self.value_at(i), v)])
            }
            Change::Add { key, value } => {
                let k = self.key.encode(key)?;
                if self.find(entries, &k).is_some() {
                    return Err("that key is already in the dictionary".into());
                }
                if entries.len() >= self.st.capacity {
                    return Err(
                        "the dictionary is full; the game would have to make it larger".into(),
                    );
                }
                let hash = self.hash_for(entries, &k)?;
                let mut all = entries.to_vec();
                all.push(Entry {
                    hash,
                    next: -1,
                    key: k,
                    value: self.value_bytes(value)?,
                });
                Ok(self.rebuild(&all))
            }
            Change::Remove { key } => {
                let k = self.key.encode_key(key)?;
                let i = self
                    .find(entries, &k)
                    .ok_or("that key is not in the dictionary")?;
                let mut all = entries.to_vec();
                all.remove(i);
                Ok(self.rebuild(&all))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A value's parts, from text separated by commas.
    fn v(s: &str) -> Vec<String> {
        s.split(',').map(|p| p.trim().to_string()).collect()
    }

    fn part(name: &str, offset: usize, kind: u8) -> Part {
        Part {
            name: name.into(),
            offset,
            kind,
            ty: element(kind).unwrap(),
            choices: Vec::new(),
        }
    }

    #[test]
    fn flags_enum_names_and_parses_combinations() {
        let mut p = part("value", 0, 0x08);
        p.choices = [("None", 0), ("Seen", 1), ("Used", 4), ("Dropped", 16)]
            .map(|(n, v)| (n.to_string(), v))
            .to_vec();
        let t = |v: i32| p.text(&v.to_le_bytes());
        assert_eq!(t(4), "Used");
        assert_eq!(t(0), "None");
        assert_eq!(t(20), "Used | Dropped");
        assert_eq!(t(4 | 0x40), "Used | 0x40");
        assert_eq!(t(0x40), "64");
        let e = |s: &str| i32::from_le_bytes(p.encode(s).unwrap().try_into().unwrap());
        assert_eq!(e("Used | Dropped"), 20);
        assert_eq!(e("Used|0x40"), 0x44);
        assert_eq!(e("20"), 20);
        assert_eq!(e("Dropped"), 16);
        assert!(p.encode("Used | Nope").is_err());

        // Not every value a power of two: a plain enum, whose other numbers stay numbers.
        p.choices = [("A", 1), ("B", 2), ("C", 3)]
            .map(|(n, v)| (n.to_string(), v))
            .to_vec();
        assert_eq!(p.text(&7i32.to_le_bytes()), "7");
        assert!(p.encode("A | B").is_err());
    }

    #[test]
    fn compressed_constants() {
        assert_eq!(super::super::constant(0x05, &[7]), Some(7));
        assert_eq!(super::super::constant(0x09, &[0x81, 0x02]), Some(0x102));
        // zig-zag: 3 is -2, 4 is 2
        assert_eq!(super::super::constant(0x08, &[3]), Some(-2));
        assert_eq!(super::super::constant(0x08, &[4]), Some(2));
        assert_eq!(
            super::super::constant(0x09, &[0xf0, 1, 0, 0, 0x80]),
            Some(0x8000_0001)
        );
    }

    #[test]
    fn hash_rules_fit_the_entries() {
        // A struct key {byte type; byte difficulty}, hashed as type << 8 | difficulty.
        let key = Shape {
            name: "Info".into(),
            parts: vec![part("type", 0, 0x05), part("difficulty", 1, 0x05)],
            size: 4,
        };
        let e = |t: u8, h: i32| Entry {
            hash: h,
            next: -1,
            key: vec![t, 0, 0, 0],
            value: vec![1, 0, 0, 0],
        };
        let d = |entries: usize| Dict {
            address: 0x1000,
            klass: 0,
            name: String::new(),
            f: Fields {
                buckets: 0x10,
                entries: 0x18,
                count: 0x20,
                free_count: 0x28,
                version: 0x2c,
                comparer: 0x30,
            },
            st: Storage {
                buckets: 0x2000,
                array: 0x3000,
                n_buckets: 7,
                capacity: 7,
                count: entries,
                free_count: 0,
                version: 5,
                comparer: 0,
            },
            max: MAX_ENTRIES,
            entry_size: 16,
            hash_off: 0,
            next_off: 4,
            key_off: 8,
            value_off: 12,
            key: key.clone(),
            value: Shape {
                name: "uint".into(),
                parts: vec![part("value", 0, 0x09)],
                size: 4,
            },
            value_ty: 0,
        };
        let entries = vec![e(0, 0), e(2, 0x200), e(3, 0x300)];
        let dict = d(3);
        let k = |t: &str, diff: &str| vec![t.to_string(), diff.to_string()];
        assert_eq!(
            dict.hash_for(&entries, &key.encode(&k("1", "0")).unwrap()),
            Ok(0x100)
        );
        // The difficulty's shift is not known: every entry has 0 there.
        assert!(
            dict.hash_for(&entries, &key.encode(&k("1", "1")).unwrap())
                .is_err()
        );

        let w = dict
            .plan(
                &entries,
                &Change::Add {
                    key: &k("1", "0"),
                    value: &v("9"),
                },
            )
            .unwrap();
        // The new entry goes last, chained into bucket 0x100 % 7 = 4.
        let (at, bytes) = &w[3];
        assert_eq!(*at, 0x3020 + 3 * 16);
        assert_eq!(bytes[0..4], 0x100i32.to_le_bytes());
        assert_eq!(bytes[8], 1);
        assert_eq!(bytes[12], 9);
        let buckets = &w[4].1;
        let b = |i: usize| i32::from_le_bytes(buckets[4 * i..4 * i + 4].try_into().unwrap());
        // 0 % 7 = 0, 0x200 % 7 = 1, 0x300 % 7 = 5, 0x100 % 7 = 4 (1-based entry numbers)
        assert_eq!((b(0), b(1), b(5), b(4)), (1, 2, 3, 4));
        assert_eq!(w[5], (0x1020, 4i32.to_le_bytes().to_vec()));
        assert_eq!(w[6], (0x102c, 6i32.to_le_bytes().to_vec()));

        assert!(
            dict.plan(
                &entries,
                &Change::Add {
                    key: &k("2", "0"),
                    value: &v("1")
                }
            )
            .is_err(),
            "already there"
        );
        let w = dict
            .plan(&entries, &Change::Remove { key: &k("0", "0") })
            .unwrap();
        // Two left, moved up; the third slot cleared.
        assert_eq!(w[0].1[8], 2);
        assert_eq!(w[2], (0x3020 + 32, vec![0u8; 16]));
        assert_eq!(w[4], (0x1020, 2i32.to_le_bytes().to_vec()));
        let w = dict
            .plan(
                &entries,
                &Change::Set {
                    key: &k("3", "0"),
                    value: &v("42"),
                },
            )
            .unwrap();
        assert_eq!(
            w,
            vec![(0x3020 + 2 * 16 + 12, 42u32.to_le_bytes().to_vec())]
        );

        // A full dictionary, or one with removed entries, is not rebuilt.
        let mut full = d(3);
        full.st.capacity = 3;
        assert!(
            full.plan(
                &entries,
                &Change::Add {
                    key: &k("1", "0"),
                    value: &v("1")
                }
            )
            .is_err()
        );
        let mut freed = d(3);
        freed.st.free_count = 1;
        assert!(
            freed
                .plan(&entries, &Change::Remove { key: &k("0", "0") })
                .is_err()
        );
    }

    #[test]
    fn struct_values_take_comma_separated_parts() {
        let value = Shape {
            name: "Meta".into(),
            parts: vec![
                part("flags", 0, 0x05),
                part("count", 1, 0x05),
                part("ban", 4, 0x08),
                part("id", 8, 0x07),
            ],
            size: 12,
        };
        let dict = Dict {
            address: 0x1000,
            klass: 0,
            name: String::new(),
            f: Fields {
                buckets: 0x10,
                entries: 0x18,
                count: 0x20,
                free_count: 0x28,
                version: 0x2c,
                comparer: 0x30,
            },
            st: Storage {
                buckets: 0x2000,
                array: 0x3000,
                n_buckets: 7,
                capacity: 7,
                count: 1,
                free_count: 0,
                version: 5,
                comparer: 0,
            },
            max: MAX_ENTRIES,
            entry_size: 24,
            hash_off: 0,
            next_off: 4,
            key_off: 8,
            value_off: 12,
            key: Shape {
                name: "int".into(),
                parts: vec![part("value", 0, 0x08)],
                size: 4,
            },
            value,
            value_ty: 0,
        };
        let entries = vec![Entry {
            hash: 3,
            next: -1,
            key: 3i32.to_le_bytes().to_vec(),
            value: vec![0; 12],
        }];
        let want = vec![21, 0, 0, 0, 0, 0, 0, 0, 87, 0, 0, 0];
        assert_eq!(dict.value_bytes(&v("21, 0, 0, 87")).unwrap(), want);
        // Missing trailing parts are 0, as for a key.
        assert_eq!(dict.value_bytes(&v("21")).unwrap()[..2], [21, 0]);
        assert!(dict.value_bytes(&v("1,2,3,4,5")).is_err());
        let k = ["3".to_string()];
        let w = dict
            .plan(
                &entries,
                &Change::Set {
                    key: &k,
                    value: &v("21, 0, 0, 87"),
                },
            )
            .unwrap();
        assert_eq!(w, vec![(0x3020 + 12, want.clone())]);
        let k = ["4".to_string()];
        let w = dict
            .plan(
                &entries,
                &Change::Add {
                    key: &k,
                    value: &v("21, 0, 0, 87"),
                },
            )
            .unwrap();
        assert_eq!(w[1].0, 0x3020 + 24);
        assert_eq!(w[1].1[12..], want[..]);
    }

    #[test]
    fn net_hash_of_numbers() {
        let p = part("value", 0, 0x08);
        assert_eq!(net_hash(&p, &(-5i32).to_le_bytes()), Some(-5i32 as u32));
        let p = part("value", 0, 0x0a);
        assert_eq!(net_hash(&p, &0x1_0000_0002u64.to_le_bytes()), Some(3));
        let p = part("value", 0, 0x06);
        assert_eq!(net_hash(&p, &(-1i16).to_le_bytes()), Some(0xffff_ffff));
    }
}
