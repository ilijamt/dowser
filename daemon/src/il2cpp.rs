//! Unity IL2CPP games: their classes, read from the runtime's own structures (see
//! `docs/dev/unity-il2cpp.md`). IL2CPP maps `global-metadata.dat` into the process and keeps one
//! `Il2CppClass*` per type definition in a table it fills as classes are first used;
//! class, field and method names are `char*` into the mapped metadata.
//!
//! Layouts are per metadata version and 64-bit only; each was measured on a real game.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use crate::maps::Region;
use crate::memory::Memory;
use crate::modules::{Format, Module};
use crate::value::ValueType;

mod dict;
mod owners;
mod path;
pub use dict::{Change, Dict, Entry, Part, Shape};
pub use owners::{Owner, StaticRange};
pub use path::{
    Elements, FieldRef, Held, Holder, ListParts, Member, PathExt, Roots, Slot, Walk, WalkError,
    parse_index,
};

pub const MAGIC: u32 = 0xFAB1_1BAF;

/// The runtime layout of one metadata version (64-bit).
#[derive(Debug)]
struct Layout {
    version: u32,
    /// Header section indexes; v38+ headers are (offset, size, count) triples after the
    /// magic and version.
    strings_section: usize,
    typedefs_section: usize,
    /// Field default values (field, type, data index) and the data they point into.
    defaults_section: usize,
    default_data_section: usize,
    /// A type definition's first field definition (u32).
    typedef_field_start: u64,
    /// Method and parameter definitions, read for a class whose `methods` array is not
    /// set up (the widths of their indexes come from the entry sizes, `Defs`).
    methods_section: usize,
    params_section: usize,
    /// `Il2CppClass.image`, `Il2CppImage.codeGenModule`, and the module's
    /// `methodPointerCount` (u32) and `methodPointers` (one per method token row).
    class_image: u64,
    image_codegen: u64,
    codegen_count: u64,
    codegen_pointers: u64,
    // Il2CppClass
    name: u64,
    namespace: u64,
    parent: u64,
    /// The class's own `Il2CppType`, inline.
    byval_arg: u64,
    /// An array class's element class.
    element_class: u64,
    /// An array class's element size (u32).
    element_size: u64,
    /// An object's size (u32), and the size of the static storage (u32).
    instance_size: u64,
    static_size: u64,
    /// The class's pointer to itself (`klass`), used to recognise a class.
    this: u64,
    fields: u64,
    methods: u64,
    static_fields: u64,
    method_count: u64,
    field_count: u64,
    class_len: usize,
    // MethodInfo
    m_klass: u64,
    m_name: u64,
    m_return: u64,
    /// `const Il2CppType**`, one per parameter (`ParameterInfo` before Unity 2021.2).
    m_params: u64,
    m_flags: u64,
    m_argc: u64,
    method_len: usize,
}

/// Unity 6 (6000.x).
const V39: Layout = Layout {
    version: 39,
    strings_section: 2,
    typedefs_section: 19,
    defaults_section: 7,
    default_data_section: 8,
    typedef_field_start: 26,
    methods_section: 5,
    params_section: 10,
    class_image: 0x00,
    image_codegen: 0x38,
    codegen_count: 0x08,
    codegen_pointers: 0x10,
    name: 0x10,
    namespace: 0x18,
    parent: 0x58,
    byval_arg: 0x20,
    element_class: 0x40,
    element_size: 0x104,
    instance_size: 0xf8,
    static_size: 0x10c,
    this: 0x78,
    fields: 0x80,
    methods: 0x98,
    static_fields: 0xb8,
    method_count: 0x120,
    field_count: 0x124,
    class_len: 0x128,
    m_klass: 0x20,
    m_name: 0x18,
    m_return: 0x28,
    m_params: 0x30,
    m_flags: 0x4c,
    m_argc: 0x52,
    method_len: 0x58,
};

const LAYOUTS: [&Layout; 1] = [&V39];

/// `FieldInfo`: name, type, parent, offset (i32), token. Unchanged for years.
const FIELD_LEN: usize = 32;
const FIELD_ATTRIBUTE_STATIC: u16 = 0x10;
const FIELD_ATTRIBUTE_LITERAL: u16 = 0x40;
const METHOD_ATTRIBUTE_STATIC: u16 = 0x10;
/// A thread-static field's offset.
const THREAD_STATIC: i32 = -1;
/// More than any real class has; a bad count must not read megabytes.
const MAX_MEMBERS: usize = 8192;

/// An object's header (class, monitor), which a boxed value type's field offsets count.
pub const OBJECT_HEADER: u64 = 0x10;
/// An array object's length and first element.
pub const ARRAY_LEN: u64 = 0x18;
pub const ARRAY_DATA: u64 = 0x20;
/// A `System.String`'s length (i32) and its UTF-16 characters.
const STRING_LEN: u64 = 0x10;
const STRING_CHARS: u64 = 0x14;

/// `Il2CppTypeEnum` (ECMA-335 `ELEMENT_TYPE_*`) values the readers branch on; the
/// primitives are mapped in tables (`primitive`).
pub mod et {
    pub const VOID: u8 = 0x01;
    pub const BOOLEAN: u8 = 0x02;
    pub const CHAR: u8 = 0x03;
    pub const I1: u8 = 0x04;
    pub const U1: u8 = 0x05;
    pub const I2: u8 = 0x06;
    pub const U2: u8 = 0x07;
    pub const I4: u8 = 0x08;
    pub const U4: u8 = 0x09;
    pub const I8: u8 = 0x0a;
    pub const U8: u8 = 0x0b;
    pub const R4: u8 = 0x0c;
    pub const R8: u8 = 0x0d;
    pub const STRING: u8 = 0x0e;
    pub const PTR: u8 = 0x0f;
    pub const VALUETYPE: u8 = 0x11;
    pub const CLASS: u8 = 0x12;
    pub const VAR: u8 = 0x13;
    pub const ARRAY: u8 = 0x14;
    pub const GENERICINST: u8 = 0x15;
    pub const TYPEDBYREF: u8 = 0x16;
    pub const I: u8 = 0x18;
    pub const U: u8 = 0x19;
    pub const OBJECT: u8 = 0x1c;
    pub const SZARRAY: u8 = 0x1d;
    pub const MVAR: u8 = 0x1e;
}

/// Little-endian reads that fail on a short read.
pub trait MemExt {
    fn bytes(&self, at: u64, n: usize) -> Option<Vec<u8>>;
    fn u16_at(&self, at: u64) -> Option<u16>;
    fn i32_at(&self, at: u64) -> Option<i32>;
    fn u32_at(&self, at: u64) -> Option<u32>;
    fn i64_at(&self, at: u64) -> Option<i64>;
}

impl<M: Memory + ?Sized> MemExt for M {
    fn bytes(&self, at: u64, n: usize) -> Option<Vec<u8>> {
        let mut b = vec![0u8; n];
        (self.read_at(at, &mut b) == n).then_some(b)
    }
    fn u16_at(&self, at: u64) -> Option<u16> {
        let mut b = [0u8; 2];
        (self.read_at(at, &mut b) == 2).then(|| u16::from_le_bytes(b))
    }
    fn i32_at(&self, at: u64) -> Option<i32> {
        self.u32_at(at).map(|v| v as i32)
    }
    fn u32_at(&self, at: u64) -> Option<u32> {
        let mut b = [0u8; 4];
        (self.read_at(at, &mut b) == 4).then(|| u32::from_le_bytes(b))
    }
    fn i64_at(&self, at: u64) -> Option<i64> {
        let mut b = [0u8; 8];
        (self.read_at(at, &mut b) == 8).then(|| i64::from_le_bytes(b))
    }
}

/// The `System.String` at `obj`, at most `max` characters of it, and its whole length.
pub fn string_at(mem: &dyn Memory, obj: u64, max: usize) -> Option<(String, usize)> {
    if obj == 0 {
        return None;
    }
    let len = usize::try_from(mem.i32_at(obj + STRING_LEN)?).ok()?;
    let n = len.min(max);
    let b = mem.bytes(obj + STRING_CHARS, 2 * n)?;
    let units: Vec<u16> = b
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    Some((String::from_utf16_lossy(&units), len))
}

/// A field name as a path step: the compiler's `<Game>k__BackingField` reads `Game`.
pub fn step_name(field: &str) -> &str {
    field
        .strip_prefix('<')
        .and_then(|r| r.strip_suffix(">k__BackingField"))
        .unwrap_or(field)
}

fn u16_at(b: &[u8], o: u64) -> u16 {
    u16::from_le_bytes(b[o as usize..o as usize + 2].try_into().unwrap())
}
fn u32_at(b: &[u8], o: u64) -> u32 {
    u32::from_le_bytes(b[o as usize..o as usize + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], o: u64) -> u64 {
    u64::from_le_bytes(b[o as usize..o as usize + 8].try_into().unwrap())
}

/// A 64-bit pointer (IL2CPP support is 64-bit only).
pub fn read_ptr(mem: &dyn Memory, at: u64) -> Option<u64> {
    mem.i64_at(at).map(|v| v as u64)
}

/// What dowser knows about an IL2CPP process.
#[derive(Clone, Debug)]
pub struct Il2cpp {
    pub version: u32,
    layout: &'static Layout,
    /// The mapped metadata file.
    meta: (u64, u64),
    strings: u64,
    typedefs: u64,
    typedef_len: u64,
    /// Type definitions, and so table entries.
    pub count: usize,
    /// `Il2CppClass*[count]`, null for a class not used yet.
    pub table: u64,
    /// `GameAssembly.dll` (a Windows build under Proton) or `GameAssembly.so` (native).
    pub format: Format,
    /// The method and parameter definitions, when their sizes add up.
    defs: Option<Defs>,
    cache: std::sync::Arc<Cache>,
}

/// The metadata's method and parameter definitions. v38+ metadata stores type, type
/// definition and generic container indexes in 1, 2 or 4 bytes, whichever their counts
/// need, so the entry sizes give the widths: a parameter is name, token and a type index;
/// a type definition 68 bytes plus three type indexes and a container index; a method
/// 24 bytes plus a type definition, a type and a container index.
#[derive(Clone, Copy, Debug)]
struct Defs {
    methods: u64,
    method_len: u64,
    method_count: u64,
    params: u64,
    param_len: u64,
    param_count: u64,
    /// Widths of a type, a type definition and a generic container index.
    ty: u64,
    typedef: u64,
    container: u64,
}

impl Defs {
    fn new(
        typedef_len: u64,
        (methods, method_size, method_count): (u64, u64, u64),
        (params, param_size, param_count): (u64, u64, u64),
    ) -> Option<Self> {
        if method_count == 0 || param_count == 0 {
            return None;
        }
        let (method_len, param_len) = (method_size / method_count, param_size / param_count);
        let width = |w: u64| [1, 2, 4].contains(&w).then_some(w);
        let ty = width(param_len.checked_sub(8)?)?;
        let container = width(typedef_len.checked_sub(68 + 3 * ty)?)?;
        let typedef = width(method_len.checked_sub(24 + ty + container)?)?;
        Some(Self {
            methods,
            method_len,
            method_count,
            params,
            param_len,
            param_count,
            ty,
            typedef,
            container,
        })
    }

    /// A type definition's `fieldStart`; `methodStart` follows it, and the counts start
    /// 32 bytes after it (`method_count` first).
    fn field_start(&self) -> u64 {
        8 + 3 * self.ty + self.container + 4
    }
}

/// An index of `w` bytes at `o`; None for all ones (no index).
fn index_at(b: &[u8], o: u64, w: u64) -> Option<u32> {
    let mut v = [0u8; 4];
    v[..w as usize].copy_from_slice(b.get(o as usize..(o + w) as usize)?);
    let v = u32::from_le_bytes(v);
    (v != u32::MAX >> (32 - 8 * w)).then_some(v)
}

/// C# names of the primitive types, as `type_name` writes them.
const ALIASES: [(&str, &str); 17] = [
    ("Void", "void"),
    ("Boolean", "bool"),
    ("Char", "char"),
    ("SByte", "sbyte"),
    ("Byte", "byte"),
    ("Int16", "short"),
    ("UInt16", "ushort"),
    ("Int32", "int"),
    ("UInt32", "uint"),
    ("Int64", "long"),
    ("UInt64", "ulong"),
    ("Single", "float"),
    ("Double", "double"),
    ("String", "string"),
    ("Object", "object"),
    ("IntPtr", "IntPtr"),
    ("UIntPtr", "UIntPtr"),
];

/// Lookups that hold for the process's life: classes and types do not change once set
/// up, IL2CPP never frees them, and the metadata file is mapped read-only.
#[derive(Debug, Default)]
struct Cache {
    /// Field lookups by class and name, misses too.
    fields: Mutex<HashMap<(u64, String), Option<FieldRef>>>,
    /// Classes by address, once set up.
    classes: Mutex<HashMap<u64, Arc<ClassInfo>>>,
    /// An `Il2CppType`'s data and its word of attrs and element type.
    types: Mutex<HashMap<u64, (u64, u32)>>,
    /// Type names (and dowser types) by `Il2CppType`.
    type_names: Mutex<HashMap<u64, (String, Option<ValueType>)>>,
    /// Enums' element type and named values by class; None for a class that is no enum.
    enums: Mutex<HashMap<u64, Option<EnumValues>>>,
    /// Key and value shapes by type and room.
    shapes: Mutex<HashMap<(u64, usize), Shape>>,
    /// The metadata's strings section, read once.
    strings: OnceLock<Bytes>,
    /// Type names by type index, from the type definitions' `byvalTypeIndex` (types made
    /// at run time, generic instances and arrays, have none).
    type_indexes: OnceLock<HashMap<u32, String>>,
    /// Field default values: the data index by field definition.
    defaults: OnceLock<HashMap<u32, u32>>,
    /// Dictionary layouts by class (the per-object fields are read each time).
    dicts: std::sync::Mutex<std::collections::HashMap<u64, Dict>>,
    /// Path steps an engine adds (`PathExt`).
    ext: std::sync::OnceLock<std::sync::Arc<dyn PathExt>>,
}

/// An enum's element type and its named values, in declaration order.
type EnumValues = (u8, Vec<(String, i64)>);

/// Bytes kept from the game, not printed whole.
#[derive(Default)]
struct Bytes(Vec<u8>);

impl std::fmt::Debug for Bytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} bytes", self.0.len())
    }
}

/// A class as named paths and the readers need it, kept once the class is set up.
#[derive(Debug)]
pub struct ClassInfo {
    pub name: ClassName,
    /// 0 for none.
    pub parent: u64,
    /// An object's size, header included.
    pub instance_size: u64,
    /// For an array class: its element class and element size.
    pub element: (u64, u64),
    /// Its own fields, not its parents'.
    pub fields: Vec<FieldInfo>,
}

#[derive(Clone, Debug)]
pub struct FieldInfo {
    pub name: String,
    /// Its `Il2CppType`.
    pub ty: u64,
    pub offset: i32,
    pub is_static: bool,
    /// A `const`: no storage.
    pub literal: bool,
}

impl ClassInfo {
    pub fn is_array(&self) -> bool {
        self.name.name.ends_with("[]")
    }

    /// A class of `System.Collections.Generic` by name (`List`1`).
    pub fn is_generic(&self, name: &str) -> bool {
        self.name.namespace == "System.Collections.Generic" && self.name.name == name
    }
}

/// One class's name, from its type definition (also for a class not loaded yet).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClassName {
    pub namespace: String,
    pub name: String,
}

impl ClassName {
    pub fn full(&self) -> String {
        if self.namespace.is_empty() {
            self.name.clone()
        } else {
            format!("{}.{}", self.namespace, self.name)
        }
    }
}

#[derive(Clone, Debug)]
pub struct Field {
    pub name: String,
    pub type_name: String,
    /// dowser's value type for the field, when it maps onto one (`uint64` for references).
    pub value_type: Option<ValueType>,
    /// Its `Il2CppType`.
    pub ty: u64,
    pub offset: i32,
    pub is_static: bool,
    /// A `const`: no storage.
    pub literal: bool,
    /// A static field's address, once the class has its static storage.
    pub address: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct Method {
    pub name: String,
    /// The compiled code; 0 for an abstract or not yet compiled generic method.
    pub address: u64,
    pub is_static: bool,
    pub returns: String,
    pub params: u8,
    /// Each parameter's C# type name (`int`, `float`), `?` where unreadable.
    pub param_types: Vec<String>,
}

/// A `MethodInfo` as the runtime set it up.
pub(crate) struct MethodInfo {
    pub name: String,
    pub code: u64,
    pub flags: u16,
    pub argc: u8,
    /// The `Il2CppType` it returns.
    pub returns: u64,
    /// Its `const Il2CppType**`, one per parameter.
    pub params: u64,
}

#[derive(Clone, Debug)]
pub struct Class {
    pub address: u64,
    pub name: ClassName,
    pub parent: Option<u64>,
    pub static_fields: u64,
    pub fields: Vec<Field>,
    pub methods: Vec<Method>,
}

/// `ELEMENT_TYPE_*`: a primitive's C# name and dowser type.
fn primitive(kind: u8) -> Option<(&'static str, Option<ValueType>)> {
    use ValueType as V;
    Some(match kind {
        et::VOID => ("void", None),
        et::BOOLEAN => ("bool", Some(V::Uint8)),
        et::CHAR => ("char", Some(V::Uint16)),
        et::I1 => ("sbyte", Some(V::Int8)),
        et::U1 => ("byte", Some(V::Uint8)),
        et::I2 => ("short", Some(V::Int16)),
        et::U2 => ("ushort", Some(V::Uint16)),
        et::I4 => ("int", Some(V::Int32)),
        et::U4 => ("uint", Some(V::Uint32)),
        et::I8 => ("long", Some(V::Int64)),
        et::U8 => ("ulong", Some(V::Uint64)),
        et::R4 => ("float", Some(V::Float32)),
        et::R8 => ("double", Some(V::Float64)),
        et::STRING => ("string", Some(V::Uint64)),
        et::TYPEDBYREF => ("TypedReference", None),
        et::I => ("IntPtr", Some(V::Uint64)),
        et::U => ("UIntPtr", Some(V::Uint64)),
        et::OBJECT => ("object", Some(V::Uint64)),
        _ => return None,
    })
}

/// The metadata file's mapping, if the process has one.
fn metadata_region(regions: &[Region]) -> Option<(u64, u64)> {
    let r = regions.iter().find(|r| {
        r.offset == 0
            && r.path
                .rsplit('/')
                .next()
                .is_some_and(|n| n.eq_ignore_ascii_case("global-metadata.dat"))
    })?;
    // The whole file is one read-only mapping, possibly split; take every piece of it.
    let end = regions
        .iter()
        .filter(|x| x.path == r.path)
        .map(|x| x.end)
        .max()?;
    Some((r.start, end))
}

/// The first argument of a function, `this` of an instance method, at its first
/// instruction: Windows x64 passes it in rcx, System V (Linux) in rdi.
pub fn first_arg(format: Format) -> &'static str {
    match format {
        Format::Pe => "rcx",
        Format::Elf => "rdi",
    }
}

impl Il2cpp {
    /// Recognises an IL2CPP process: its metadata mapping, a supported version, and the
    /// class table, found through a pointer in the writable data of `GameAssembly.dll`
    /// (PE sections) or `GameAssembly.so` (ELF segments).
    pub fn detect(
        mem: &dyn Memory,
        regions: &[Region],
        game_assembly: &Module,
    ) -> Result<Self, String> {
        let image = crate::modules::read_header(mem, game_assembly.start)
            .filter(|h| h.bits64)
            .ok_or(format!(
                "{} is not a 64-bit PE or ELF image",
                game_assembly.name
            ))?;
        let meta = metadata_region(regions).ok_or(
            "no global-metadata.dat is mapped (not loaded yet, or the game moved or encrypted it)",
        )?;
        let head = mem
            .bytes(meta.0, 8)
            .ok_or("the metadata could not be read")?;
        if u32_at(&head, 0) != MAGIC {
            return Err(
                "global-metadata.dat does not start with IL2CPP's magic; it may be encrypted"
                    .into(),
            );
        }
        let version = u32_at(&head, 4);
        let layout = LAYOUTS
            .iter()
            .find(|l| l.version == version)
            .ok_or(format!(
                "IL2CPP metadata version {version} is not supported yet"
            ))?;
        let section = |i: usize| -> Option<(u64, u64, u64)> {
            let b = mem.bytes(meta.0 + 8 + 12 * i as u64, 12)?;
            Some((
                u32_at(&b, 0) as u64,
                u32_at(&b, 4) as u64,
                u32_at(&b, 8) as u64,
            ))
        };
        let (strings, strings_size, _) =
            section(layout.strings_section).ok_or("the metadata header could not be read")?;
        let (typedefs, size, count) =
            section(layout.typedefs_section).ok_or("the metadata header could not be read")?;
        if count == 0 || size % count != 0 {
            return Err("the metadata's type definitions do not add up".into());
        }
        let at = |(off, size, count): (u64, u64, u64)| (meta.0 + off, size, count);
        let defs = section(layout.methods_section)
            .zip(section(layout.params_section))
            .and_then(|(m, p)| Defs::new(size / count, at(m), at(p)));
        let mut me = Self {
            version,
            layout,
            meta,
            strings: meta.0 + strings,
            typedefs: meta.0 + typedefs,
            typedef_len: size / count,
            count: count as usize,
            table: 0,
            format: image.format,
            defs,
            cache: Default::default(),
        };
        // Every name in the metadata is read from this copy (megabytes at most).
        if let Some(b) = mem.bytes(me.strings, strings_size as usize) {
            let _ = me.cache.strings.set(Bytes(b));
        }
        let writable: Vec<(u64, u64)> = image
            .writable
            .iter()
            .map(|&(a, b)| (game_assembly.start + a, game_assembly.start + b))
            .collect();
        me.table = me.find_table(mem, game_assembly, &writable).ok_or(format!(
            "the class table was not found in {}'s data",
            game_assembly.name
        ))?;
        Ok(me)
    }

    fn in_meta(&self, p: u64) -> bool {
        (self.meta.0..self.meta.1).contains(&p)
    }

    /// Whether `k` points at an `Il2CppClass`: its names point into the metadata and its
    /// `klass` field points back at it.
    fn is_class(&self, mem: &dyn Memory, k: u64) -> bool {
        self.cache.classes.lock().unwrap().contains_key(&k) || self.is_class_in(mem, k, 1)
    }

    /// An array class's name (`Foo[]`) is made at run time, outside the metadata; its
    /// element class is checked instead (`depth` bounds arrays of arrays).
    fn is_class_in(&self, mem: &dyn Memory, k: u64, depth: u8) -> bool {
        let l = self.layout;
        k != 0
            && k.is_multiple_of(8)
            && mem
                .bytes(k, l.this.max(l.element_class) as usize + 8)
                .is_some_and(|b| {
                    if u64_at(&b, l.this) != k {
                        return false;
                    }
                    if self.in_meta(u64_at(&b, l.name)) {
                        return self.in_meta(u64_at(&b, l.namespace));
                    }
                    let ek = u64_at(&b, l.element_class);
                    depth > 0
                        && ek != k
                        && self.is_class_in(mem, ek, depth - 1)
                        && self.cstr(mem, u64_at(&b, l.name)).ends_with("[]")
                })
    }

    /// A pointer in the image's writable data to an array of `count` entries whose
    /// non-null ones are classes.
    fn find_table(&self, mem: &dyn Memory, ga: &Module, writable: &[(u64, u64)]) -> Option<u64> {
        const PROBE: usize = 64;
        let mut tried = std::collections::HashSet::new();
        for &(start, end) in writable {
            let mut a = start;
            while a < end {
                let len = ((end - a) as usize).min(1 << 20);
                let mut buf = vec![0u8; len];
                let n = mem.read_at(a, &mut buf) / 8 * 8;
                for w in buf[..n].as_chunks::<8>().0 {
                    let v = u64::from_le_bytes(*w);
                    if v == 0 || v % 8 != 0 || (ga.start..ga.end).contains(&v) || self.in_meta(v) {
                        continue;
                    }
                    if !tried.insert(v) {
                        continue;
                    }
                    let Some(head) = mem.bytes(v, PROBE * 8) else {
                        continue;
                    };
                    let entries: Vec<u64> = head
                        .as_chunks::<8>()
                        .0
                        .iter()
                        .map(|w| u64::from_le_bytes(*w))
                        .collect();
                    let set: Vec<u64> = entries.iter().copied().filter(|&e| e != 0).collect();
                    // A class is recognised by two names in the metadata and a pointer
                    // to itself, so two of them do not happen by chance.
                    if set.len() >= 2
                        && set.iter().all(|&k| self.is_class(mem, k))
                        && self.whole_table(mem, v)
                    {
                        return Some(v);
                    }
                }
                if n == 0 {
                    break;
                }
                a += n as u64;
            }
        }
        None
    }

    /// Whether all `count` entries at `v` hold classes or nulls, checked at 64 places
    /// spread over the table: a shorter array of classes runs into other data.
    fn whole_table(&self, mem: &dyn Memory, v: u64) -> bool {
        let step = (self.count / 64).max(1);
        (0..self.count)
            .step_by(step)
            .chain([self.count - 1])
            .all(|i| {
                read_ptr(mem, v + i as u64 * 8).is_some_and(|k| k == 0 || self.is_class(mem, k))
            })
    }

    /// A C string of at most 256 bytes: from the metadata's strings when it lies there.
    fn cstr(&self, mem: &dyn Memory, at: u64) -> String {
        const MAX: usize = 256;
        let kept = self.cache.strings.get().and_then(|b| {
            let off = usize::try_from(at.checked_sub(self.strings)?).ok()?;
            b.0.get(off..)
        });
        let mut b = [0u8; MAX];
        let s = match kept {
            Some(s) => &s[..s.len().min(MAX)],
            None => {
                let n = mem.read_at(at, &mut b);
                &b[..n]
            }
        };
        let s = &s[..s.iter().position(|&c| c == 0).unwrap_or(s.len())];
        String::from_utf8_lossy(s).into_owned()
    }

    /// Every class pointer of the table (0 while not loaded).
    pub fn entries(&self, mem: &dyn Memory) -> Vec<u64> {
        let mut b = vec![0u8; self.count * 8];
        let n = mem.read_at(self.table, &mut b) / 8 * 8;
        b[..n]
            .as_chunks::<8>()
            .0
            .iter()
            .map(|w| u64::from_le_bytes(*w))
            .collect()
    }

    /// Type definition `index`'s name, from the metadata.
    pub fn name(&self, mem: &dyn Memory, index: usize) -> Option<ClassName> {
        if index >= self.count {
            return None;
        }
        let d = mem.bytes(self.typedefs + index as u64 * self.typedef_len, 8)?;
        Some(self.def_name(mem, &d))
    }

    fn def_name(&self, mem: &dyn Memory, d: &[u8]) -> ClassName {
        ClassName {
            name: self.cstr(mem, self.strings + u32_at(d, 0) as u64),
            namespace: self.cstr(mem, self.strings + u32_at(d, 4) as u64),
        }
    }

    /// Every type definition's name, in table order, from one read of the definitions.
    pub fn names(&self, mem: &dyn Memory) -> Vec<ClassName> {
        let all = mem.bytes(self.typedefs, self.count * self.typedef_len as usize);
        (0..self.count)
            .map(|i| {
                let at = i * self.typedef_len as usize;
                all.as_ref()
                    .map(|b| self.def_name(mem, &b[at..at + 8]))
                    .or_else(|| self.name(mem, i))
                    .unwrap_or(ClassName {
                        namespace: String::new(),
                        name: "?".into(),
                    })
            })
            .collect()
    }

    /// Class `k`, read once it is set up: its fields are kept only once the game has set
    /// them up (a class is in the table before its first use fills them in).
    pub fn info(&self, mem: &dyn Memory, k: u64) -> Option<Arc<ClassInfo>> {
        if let Some(c) = self.cache.classes.lock().unwrap().get(&k) {
            return Some(c.clone());
        }
        if !self.is_class_in(mem, k, 1) {
            return None;
        }
        let l = self.layout;
        let b = mem.bytes(k, l.class_len)?;
        let fp = u64_at(&b, l.fields);
        let fc = (u16_at(&b, l.field_count) as usize).min(MAX_MEMBERS);
        let mut fields = Vec::new();
        let mut complete = fc == 0;
        if fp != 0
            && fc > 0
            && let Some(fb) = mem.bytes(fp, fc * FIELD_LEN)
        {
            complete = true;
            for f in fb.as_chunks::<FIELD_LEN>().0 {
                // Each field names its class; past the end something else starts.
                if u64_at(f, 16) != k {
                    break;
                }
                let ty = u64_at(f, 8);
                let attrs = self.type_word(mem, ty).map_or(0, |(_, w)| w as u16);
                fields.push(FieldInfo {
                    name: self.cstr(mem, u64_at(f, 0)),
                    ty,
                    offset: u32_at(f, 24) as i32,
                    is_static: attrs & FIELD_ATTRIBUTE_STATIC != 0,
                    literal: attrs & FIELD_ATTRIBUTE_LITERAL != 0,
                });
            }
        }
        let c = Arc::new(ClassInfo {
            name: ClassName {
                name: self.cstr(mem, u64_at(&b, l.name)),
                namespace: self.cstr(mem, u64_at(&b, l.namespace)),
            },
            parent: u64_at(&b, l.parent),
            instance_size: u32_at(&b, l.instance_size) as u64,
            element: (
                u64_at(&b, l.element_class),
                u32_at(&b, l.element_size) as u64,
            ),
            fields,
        });
        if complete {
            self.cache.classes.lock().unwrap().insert(k, c.clone());
        }
        Some(c)
    }

    /// The index of the type definition at `def` (a pointer into the metadata).
    fn def_index(&self, def: u64) -> Option<usize> {
        let off = def.checked_sub(self.typedefs)?;
        (off % self.typedef_len == 0 && off / self.typedef_len < self.count as u64)
            .then(|| (off / self.typedef_len) as usize)
    }

    /// A type's C# name, and dowser's value type for a field of that type.
    pub fn type_of(&self, mem: &dyn Memory, ty: u64) -> (String, Option<ValueType>) {
        if let Some(t) = self.cache.type_names.lock().unwrap().get(&ty) {
            return t.clone();
        }
        let t = self.type_name(mem, ty, 0);
        if self.type_word(mem, ty).is_some() {
            self.cache.type_names.lock().unwrap().insert(ty, t.clone());
        }
        t
    }

    /// The same, `depth` levels into a generic's arguments.
    fn type_name(&self, mem: &dyn Memory, ty: u64, depth: u32) -> (String, Option<ValueType>) {
        let unknown = ("?".to_string(), None);
        if depth > 6 {
            return unknown;
        }
        let Some((kind, data)) = self.type_kind(mem, ty) else {
            return unknown;
        };
        if let Some((n, t)) = primitive(kind) {
            return (n.into(), t);
        }
        use et::*;
        let named = |def: u64| {
            self.def_index(def)
                .and_then(|i| self.name(mem, i))
                .map_or("?".into(), |n| n.name)
        };
        match kind {
            // ptr
            PTR => (
                format!("{}*", self.type_name(mem, data, depth + 1).0),
                Some(ValueType::Uint64),
            ),
            // valuetype: an enum reads as its underlying integer, but which one is not
            // known here, so no dowser type
            VALUETYPE => (named(data), None),
            // class
            CLASS => (named(data), Some(ValueType::Uint64)),
            // var, mvar: a generic parameter
            VAR | MVAR => ("T".into(), None),
            // array, szarray
            ARRAY => (
                format!(
                    "{}[,]",
                    self.type_name(mem, read_ptr(mem, data).unwrap_or(0), depth + 1)
                        .0
                ),
                Some(ValueType::Uint64),
            ),
            SZARRAY => (
                format!("{}[]", self.type_name(mem, data, depth + 1).0),
                Some(ValueType::Uint64),
            ),
            // genericinst: Il2CppGenericClass {type, class_inst, ..}
            GENERICINST => {
                let Some(g) = mem.bytes(data, 16) else {
                    return unknown;
                };
                let (base, value) = self.type_name(mem, u64_at(&g, 0), depth + 1);
                let base = base.split('`').next().unwrap_or(&base).to_string();
                let inst = u64_at(&g, 8);
                let args = mem
                    .bytes(inst, 16)
                    .map(|i| {
                        let argc = (u32_at(&i, 0) as u64).min(8);
                        let argv = u64_at(&i, 8);
                        (0..argc)
                            .map(|j| {
                                read_ptr(mem, argv + 8 * j)
                                    .map_or("?".into(), |t| self.type_name(mem, t, depth + 1).0)
                            })
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_else(|| "?".into());
                (format!("{base}<{args}>"), value)
            }
            _ => unknown,
        }
    }

    /// Class `index`, or None while it is not loaded.
    pub fn class(&self, mem: &dyn Memory, index: usize) -> Option<Class> {
        self.class_at(mem, self.class_ptr(mem, index)?)
    }

    /// The class at `k`, also one made from a generic, with its methods and what its
    /// fields hold, for the class view.
    pub fn class_at(&self, mem: &dyn Memory, k: u64) -> Option<Class> {
        let l = self.layout;
        let info = self.info(mem, k)?;
        let b = mem.bytes(k, l.class_len)?;
        let statics = u64_at(&b, l.static_fields);
        let fields = info
            .fields
            .iter()
            .map(|f| {
                let (type_name, value_type) = self.type_of(mem, f.ty);
                Field {
                    name: f.name.clone(),
                    type_name,
                    value_type,
                    ty: f.ty,
                    offset: f.offset,
                    is_static: f.is_static,
                    literal: f.literal,
                    address: (f.is_static
                        && !f.literal
                        && statics != 0
                        && f.offset != THREAD_STATIC)
                        .then(|| statics.wrapping_add(f.offset as u64)),
                }
            })
            .collect();

        let methods = match self.method_infos(mem, k, &b) {
            Some(infos) => infos
                .into_iter()
                .map(|m| {
                    let param_types = mem
                        .bytes(m.params, m.argc as usize * 8)
                        .map(|p| {
                            p.as_chunks::<8>()
                                .0
                                .iter()
                                .map(|t| self.type_name(mem, u64::from_le_bytes(*t), 0).0)
                                .collect()
                        })
                        .unwrap_or_else(|| vec!["?".into(); m.argc as usize]);
                    Method {
                        name: m.name,
                        address: m.code,
                        is_static: m.flags & METHOD_ATTRIBUTE_STATIC != 0,
                        returns: self.type_name(mem, m.returns, 0).0,
                        params: m.argc,
                        param_types,
                    }
                })
                .collect(),
            // IL2CPP sets up `methods` only when asked by reflection.
            None => self.metadata_methods(mem, k, &b).unwrap_or_default(),
        };
        Some(Class {
            address: k,
            name: info.name.clone(),
            parent: (info.parent != 0).then_some(info.parent),
            static_fields: statics,
            fields,
            methods,
        })
    }

    /// The class's own `MethodInfo`s (`b` its bytes), from its `methods` array; None
    /// while IL2CPP has not set that array up although the class has methods.
    pub(crate) fn method_infos(
        &self,
        mem: &dyn Memory,
        k: u64,
        b: &[u8],
    ) -> Option<Vec<MethodInfo>> {
        let l = self.layout;
        let mp = u64_at(b, l.methods);
        let mc = (u16_at(b, l.method_count) as usize).min(MAX_MEMBERS);
        if mp == 0 && mc > 0 {
            return None;
        }
        let Some(list) = mem.bytes(mp, mc * 8) else {
            return Some(Vec::new());
        };
        Some(
            list.as_chunks::<8>()
                .0
                .iter()
                .filter_map(|w| {
                    let mb = mem.bytes(u64::from_le_bytes(*w), l.method_len)?;
                    (u64_at(&mb, l.m_klass) == k).then(|| MethodInfo {
                        name: self.cstr(mem, u64_at(&mb, l.m_name)),
                        code: u64_at(&mb, 0),
                        flags: u16_at(&mb, l.m_flags),
                        argc: mb[l.m_argc as usize],
                        returns: u64_at(&mb, l.m_return),
                        params: u64_at(&mb, l.m_params),
                    })
                })
                .collect(),
        )
    }

    /// The methods of class `k` (`b` its bytes) from the metadata's definitions, with their
    /// code from the image's code-gen module (`methodPointers`, by the token's row). For a
    /// class whose `methods` array is not set up; not for generic instances, whose code
    /// is elsewhere.
    fn metadata_methods(&self, mem: &dyn Memory, k: u64, b: &[u8]) -> Option<Vec<Method>> {
        let (l, d) = (self.layout, self.defs?);
        let (kind, td) = self.type_kind(mem, k + l.byval_arg)?;
        let off = td.checked_sub(self.typedefs)?;
        if !matches!(kind, et::CLASS | et::VALUETYPE)
            || !off.is_multiple_of(self.typedef_len)
            || off / self.typedef_len >= self.count as u64
        {
            return None;
        }
        let t = mem.bytes(td, self.typedef_len as usize)?;
        let fs = d.field_start();
        let start = u32_at(&t, fs + 4) as u64;
        let count = (u16_at(&t, fs + 32) as u64).min(MAX_MEMBERS as u64);
        if start + count > d.method_count {
            return None;
        }
        let pointers = read_ptr(mem, u64_at(b, l.class_image) + l.image_codegen)
            .and_then(|cg| mem.bytes(cg, (l.codegen_pointers + 8) as usize))
            .map(|cg| {
                (
                    u32_at(&cg, l.codegen_count) as u64,
                    u64_at(&cg, l.codegen_pointers),
                )
            });
        let list = mem.bytes(
            d.methods + start * d.method_len,
            (count * d.method_len) as usize,
        )?;
        let names = self.type_indexes(mem);
        let type_name = |i: Option<u32>| {
            i.and_then(|i| names.and_then(|n| n.get(&i)).cloned())
                .unwrap_or_else(|| "?".into())
        };
        // Name, declaring type, return type, return parameter token, parameterStart,
        // generic container, token, flags, iflags, slot, parameter count.
        let ret = 4 + d.typedef;
        let params_at = ret + d.ty + 4;
        let token_at = params_at + 4 + d.container;
        Some(
            list.chunks_exact(d.method_len as usize)
                .map(|m| {
                    let token = u32_at(m, token_at) as u64;
                    let argc = u16_at(m, token_at + 10).min(u8::MAX as u16) as u8;
                    let row = token & 0xff_ffff;
                    let address = pointers
                        .filter(|&(n, _)| (1..=n).contains(&row))
                        .and_then(|(_, p)| read_ptr(mem, p + (row - 1) * 8))
                        .unwrap_or(0);
                    let first = u32_at(m, params_at) as u64;
                    let param_types = (first + argc as u64 <= d.param_count)
                        .then(|| {
                            mem.bytes(
                                d.params + first * d.param_len,
                                argc as usize * d.param_len as usize,
                            )
                        })
                        .flatten()
                        .map(|p| {
                            p.chunks_exact(d.param_len as usize)
                                .map(|e| type_name(index_at(e, 8, d.ty)))
                                .collect()
                        })
                        .unwrap_or_else(|| vec!["?".into(); argc as usize]);
                    Method {
                        name: self.cstr(mem, self.strings + u32_at(m, 0) as u64),
                        address,
                        is_static: u16_at(m, token_at + 4) & METHOD_ATTRIBUTE_STATIC != 0,
                        returns: type_name(index_at(m, ret, d.ty)),
                        params: argc,
                        param_types,
                    }
                })
                .collect(),
        )
    }

    /// Type names by type index, read once from every type definition's `byvalTypeIndex`:
    /// C#'s names for the primitives, the class name otherwise.
    fn type_indexes(&self, mem: &dyn Memory) -> Option<&HashMap<u32, String>> {
        if let Some(m) = self.cache.type_indexes.get() {
            return Some(m);
        }
        let d = self.defs?;
        let all = mem.bytes(self.typedefs, self.count * self.typedef_len as usize)?;
        let map = all
            .chunks_exact(self.typedef_len as usize)
            .filter_map(|t| {
                let i = index_at(t, 8, d.ty)?;
                let name = self.cstr(mem, self.strings + u32_at(t, 0) as u64);
                let ns = self.cstr(mem, self.strings + u32_at(t, 4) as u64);
                let alias = (ns == "System")
                    .then(|| ALIASES.iter().find(|(n, _)| *n == name))
                    .flatten();
                Some((i, alias.map_or(name, |(_, a)| (*a).to_string())))
            })
            .collect();
        Some(self.cache.type_indexes.get_or_init(|| map))
    }

    /// An `Il2CppType`'s data, and the word holding its attrs (low 16 bits) and element
    /// type (the next 8).
    fn type_word(&self, mem: &dyn Memory, ty: u64) -> Option<(u64, u32)> {
        if let Some(&t) = self.cache.types.lock().unwrap().get(&ty) {
            return Some(t);
        }
        let b = mem.bytes(ty, 12)?;
        let t = (u64_at(&b, 0), u32_at(&b, 8));
        self.cache.types.lock().unwrap().insert(ty, t);
        Some(t)
    }

    /// An `Il2CppType`'s element type and data.
    fn type_kind(&self, mem: &dyn Memory, ty: u64) -> Option<(u8, u64)> {
        self.type_word(mem, ty)
            .map(|(data, w)| ((w >> 16) as u8, data))
    }

    /// A metadata header section: its address and size.
    fn section(&self, mem: &dyn Memory, i: usize) -> Option<(u64, u64)> {
        let b = mem.bytes(self.meta.0 + 8 + 12 * i as u64, 12)?;
        Some((self.meta.0 + u32_at(&b, 0) as u64, u32_at(&b, 4) as u64))
    }

    /// Field default values: the data index by field definition, read once.
    fn defaults(&self, mem: &dyn Memory) -> Option<&HashMap<u32, u32>> {
        if let Some(d) = self.cache.defaults.get() {
            return Some(d);
        }
        let (defaults, size) = self.section(mem, self.layout.defaults_section)?;
        let table = mem.bytes(defaults, size as usize)?;
        let lookup = table
            .as_chunks::<12>()
            .0
            .iter()
            .map(|e| (u32_at(e, 0), u32_at(e, 8)))
            .collect();
        Some(self.cache.defaults.get_or_init(|| lookup))
    }

    /// The enum `k` (type definition `index`): its element type and named values, in
    /// declaration order; None when it is not an enum. Kept per class.
    fn enum_values(&self, mem: &dyn Memory, k: u64, index: usize) -> Option<EnumValues> {
        if let Some(e) = self.cache.enums.lock().unwrap().get(&k) {
            return e.clone();
        }
        let c = self.info(mem, k)?;
        let e = self.read_enum(mem, &c, index);
        // A class whose fields are not set up yet may still turn out to be an enum.
        if e.is_some() || self.cache.classes.lock().unwrap().contains_key(&k) {
            self.cache.enums.lock().unwrap().insert(k, e.clone());
        }
        e
    }

    fn read_enum(&self, mem: &dyn Memory, c: &ClassInfo, index: usize) -> Option<EnumValues> {
        if self.info(mem, c.parent)?.name.name != "Enum" {
            return None;
        }
        let first = c.fields.iter().find(|f| !f.is_static)?;
        let (kind, _) = self.type_kind(mem, first.ty)?;
        let d = mem.bytes(
            self.typedefs + index as u64 * self.typedef_len + self.layout.typedef_field_start,
            4,
        )?;
        let start = u32_at(&d, 0) as u64;
        let (data, _) = self.section(mem, self.layout.default_data_section)?;
        let lookup = self.defaults(mem)?;
        let values = c
            .fields
            .iter()
            .enumerate()
            .filter(|(_, f)| f.literal)
            .filter_map(|(i, f)| {
                let at = *lookup.get(&((start + i as u64) as u32))?;
                let blob = mem
                    .bytes(data + at as u64, 9)
                    .or_else(|| mem.bytes(data + at as u64, 1))?;
                Some((f.name.clone(), constant(kind, &blob)?))
            })
            .collect();
        Some((kind, values))
    }
}

/// IL2CPP's compressed unsigned integer: 1, 2 or 4 bytes by the first byte's top bits,
/// or 0xf0 then 4 raw bytes; 0xfe and 0xff stand for u32::MAX - 1 and u32::MAX.
fn compressed(b: &[u8]) -> Option<u32> {
    let x = *b.first()? as u32;
    Some(match x {
        _ if x & 0x80 == 0 => x,
        _ if x & 0xc0 == 0x80 => ((x & 0x3f) << 8) | *b.get(1)? as u32,
        _ if x & 0xe0 == 0xc0 => {
            ((x & 0x1f) << 24)
                | (*b.get(1)? as u32) << 16
                | (*b.get(2)? as u32) << 8
                | *b.get(3)? as u32
        }
        0xf0 => u32::from_le_bytes(b.get(1..5)?.try_into().ok()?),
        0xfe => u32::MAX - 1,
        0xff => u32::MAX,
        _ => return None,
    })
}

/// A constant of element type `kind` from its metadata blob.
fn constant(kind: u8, b: &[u8]) -> Option<i64> {
    let raw = |n: usize| -> Option<u64> {
        let mut w = [0u8; 8];
        w[..n].copy_from_slice(b.get(..n)?);
        Some(u64::from_le_bytes(w))
    };
    Some(match kind {
        et::BOOLEAN | et::U1 => raw(1)? as i64,
        et::I1 => raw(1)? as u8 as i8 as i64,
        et::CHAR | et::U2 => raw(2)? as i64,
        et::I2 => raw(2)? as u16 as i16 as i64,
        et::U4 => compressed(b)? as i64,
        // Zig-zag: the low bit is the sign.
        et::I4 => {
            let u = compressed(b)?;
            if u == u32::MAX {
                i32::MIN as i64
            } else if u & 1 != 0 {
                -((u >> 1) as i64) - 1
            } else {
                (u >> 1) as i64
            }
        }
        et::I8 | et::U8 => raw(8)? as i64,
        _ => return None,
    })
}

/// Builds the structures `Il2cpp` reads, for tests: a metadata file, a class table and
/// classes, laid out as version 39 has them.
#[cfg(test)]
pub mod fake {
    use super::*;
    use crate::memory::FakeMemory;

    pub const META: u64 = 0x10_0000;
    pub const GA: u64 = 0x40_0000;
    pub const HEAP: u64 = 0x80_0000;
    pub const TYPEDEF_LEN: u64 = 82;

    /// Names: (namespace, name) per type definition.
    pub fn metadata(names: &[(&str, &str)]) -> Vec<u8> {
        metadata_with(names, &[], &[])
    }

    /// Also each listed type definition's first field (`fieldStart`) and field default
    /// values (field definition index, data).
    pub fn metadata_with(
        names: &[(&str, &str)],
        field_starts: &[(usize, u32)],
        defaults: &[(u32, &[u8])],
    ) -> Vec<u8> {
        metadata_full(names, field_starts, defaults, &[], &[])
    }

    /// A method definition (`METHOD_LEN` bytes: 2-byte type definition and generic
    /// container indexes, 4-byte type indexes, as in v39).
    pub struct MetaMethod<'a> {
        pub name: &'a str,
        /// Type indexes (`byvalTypeIndex` of a type definition).
        pub returns: u32,
        pub is_static: bool,
        pub params: &'a [u32],
    }

    pub const METHOD_LEN: usize = 32;
    pub const PARAM_LEN: usize = 12;

    /// Also each listed type definition's `byvalTypeIndex` (the others have none), and
    /// methods per type definition (`methodStart`, the method count, the definitions,
    /// tokens `0x06000001` on in the order given, and their parameters).
    pub fn metadata_full(
        names: &[(&str, &str)],
        field_starts: &[(usize, u32)],
        defaults: &[(u32, &[u8])],
        byvals: &[(usize, u32)],
        methods: &[(usize, &[MetaMethod])],
    ) -> Vec<u8> {
        let header = 8 + 12 * 31;
        let mut strings = vec![0u8];
        let mut defs = Vec::new();
        for (ns, n) in names {
            let mut d = vec![0u8; TYPEDEF_LEN as usize];
            d[0..4].copy_from_slice(&(strings.len() as u32).to_le_bytes());
            strings.extend_from_slice(n.as_bytes());
            strings.push(0);
            d[4..8].copy_from_slice(&(strings.len() as u32).to_le_bytes());
            strings.extend_from_slice(ns.as_bytes());
            strings.push(0);
            d[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
            defs.extend(d);
        }
        for &(i, byval) in byvals {
            let at = i * TYPEDEF_LEN as usize + 8;
            defs[at..at + 4].copy_from_slice(&byval.to_le_bytes());
        }
        let (mut mdefs, mut pdefs) = (Vec::new(), Vec::new());
        for &(i, ms) in methods {
            let at = i * TYPEDEF_LEN as usize + V39.typedef_field_start as usize;
            let start = (mdefs.len() / METHOD_LEN) as u32;
            defs[at + 4..at + 8].copy_from_slice(&start.to_le_bytes());
            defs[at + 32..at + 34].copy_from_slice(&(ms.len() as u16).to_le_bytes());
            for m in ms {
                let mut d = vec![0u8; METHOD_LEN];
                let row = (mdefs.len() / METHOD_LEN) as u32 + 1;
                d[0..4].copy_from_slice(&(strings.len() as u32).to_le_bytes());
                strings.extend_from_slice(m.name.as_bytes());
                strings.push(0);
                d[4..6].copy_from_slice(&(i as u16).to_le_bytes());
                d[6..10].copy_from_slice(&m.returns.to_le_bytes());
                let first = if m.params.is_empty() {
                    u32::MAX
                } else {
                    (pdefs.len() / PARAM_LEN) as u32
                };
                d[14..18].copy_from_slice(&first.to_le_bytes());
                d[18..20].copy_from_slice(&u16::MAX.to_le_bytes());
                d[20..24].copy_from_slice(&(0x0600_0000 | row).to_le_bytes());
                if m.is_static {
                    d[24..26].copy_from_slice(&METHOD_ATTRIBUTE_STATIC.to_le_bytes());
                }
                d[30..32].copy_from_slice(&(m.params.len() as u16).to_le_bytes());
                for &t in m.params {
                    pdefs.extend(0u32.to_le_bytes());
                    pdefs.extend(0x0800_0000u32.to_le_bytes());
                    pdefs.extend(t.to_le_bytes());
                }
                mdefs.extend(d);
            }
        }
        let mut b = vec![0u8; header];
        b[0..4].copy_from_slice(&MAGIC.to_le_bytes());
        b[4..8].copy_from_slice(&39u32.to_le_bytes());
        let mut put = |i: usize, off: usize, size: usize, count: usize| {
            let at = 8 + 12 * i;
            b[at..at + 4].copy_from_slice(&(off as u32).to_le_bytes());
            b[at + 4..at + 8].copy_from_slice(&(size as u32).to_le_bytes());
            b[at + 8..at + 12].copy_from_slice(&(count as u32).to_le_bytes());
        };
        for &(i, start) in field_starts {
            let at = i * TYPEDEF_LEN as usize + V39.typedef_field_start as usize;
            defs[at..at + 4].copy_from_slice(&start.to_le_bytes());
        }
        let mut table = Vec::new();
        let mut data = Vec::new();
        for (field, blob) in defaults {
            table.extend(field.to_le_bytes());
            table.extend(0u32.to_le_bytes());
            table.extend((data.len() as u32).to_le_bytes());
            data.extend_from_slice(blob);
        }
        // Room after the data, as in a real file.
        data.extend([0u8; 16]);
        let defs_at = header + strings.len();
        let table_at = defs_at + defs.len();
        let data_at = table_at + table.len();
        let mdefs_at = data_at + data.len();
        let pdefs_at = mdefs_at + mdefs.len();
        put(2, header, strings.len(), names.len());
        put(19, defs_at, defs.len(), names.len());
        put(7, table_at, table.len(), defaults.len());
        put(8, data_at, data.len(), data.len());
        put(5, mdefs_at, mdefs.len(), mdefs.len() / METHOD_LEN);
        put(10, pdefs_at, pdefs.len(), pdefs.len() / PARAM_LEN);
        b.extend(strings);
        b.extend(defs);
        b.extend(table);
        b.extend(data);
        b.extend(mdefs);
        b.extend(pdefs);
        b
    }

    /// A PE header page with one writable `.data` section at `rva`.
    pub fn pe(rva: u32, size: u32) -> Vec<u8> {
        let mut h = vec![0u8; 4096];
        h[0..2].copy_from_slice(b"MZ");
        h[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        h[0x80..0x84].copy_from_slice(b"PE\0\0");
        h[0x84..0x86].copy_from_slice(&0x8664u16.to_le_bytes());
        h[0x86..0x88].copy_from_slice(&1u16.to_le_bytes());
        h[0x94..0x96].copy_from_slice(&0xf0u16.to_le_bytes());
        let s = 0x80 + 24 + 0xf0;
        h[s..s + 5].copy_from_slice(b".data");
        h[s + 8..s + 12].copy_from_slice(&size.to_le_bytes());
        h[s + 12..s + 16].copy_from_slice(&rva.to_le_bytes());
        h[s + 36..s + 40].copy_from_slice(&0xc000_0040u32.to_le_bytes());
        h
    }

    fn put(b: &mut [u8], at: u64, v: u64) {
        b[at as usize..at as usize + 8].copy_from_slice(&v.to_le_bytes());
    }

    /// `GameAssembly` holding `data` (0x1000 bytes) as its writable data at 0x1000: a
    /// `.dll` with a `.data` section, or (`native`) a `.so` whose writable segment has its
    /// first 0x18 bytes in the file (where the games put a decoy) and the rest in `.bss`,
    /// anonymous memory (the class table pointer, at 0x18). Its range is `GA..GA + 0x2000`
    /// either way.
    pub fn game_assembly(mem: FakeMemory, data: Vec<u8>, native: bool) -> (FakeMemory, Module) {
        assert_eq!(data.len(), 0x1000);
        let name = if native {
            "GameAssembly.so"
        } else {
            "GameAssembly.dll"
        };
        let path = format!("/g/{name}");
        let mem = if native {
            let mut image =
                crate::modules::elf(&[(5, 0, 0x1000, 0x1000), (6, 0x1000, 0x18, 0x1000)]);
            image.extend(&data[..0x18]);
            mem.with_file(GA, image, &path)
                .with_region(GA + 0x1018, data[0x18..].to_vec())
        } else {
            let mut image = pe(0x1000, 0x1000);
            image.extend(data);
            mem.with_file(GA, image, &path)
        };
        let ga = Module {
            name: name.into(),
            path,
            start: GA,
            end: GA + 0x2000,
            image: true,
        };
        (mem, ga)
    }

    /// Two classes: Game.Player (loaded, a field, a static field, a method) and
    /// Game.Unused (not loaded), plus a decoy array of non-classes in the data section.
    pub fn game() -> (FakeMemory, Vec<Region>, Module) {
        game_on(false)
    }

    /// `game`, as a Windows build or (`native`) a native Linux one.
    pub fn game_on(native: bool) -> (FakeMemory, Vec<Region>, Module) {
        let names = [("Game", "Player"), ("Game", "Unused"), ("", "Int32")];
        let meta = metadata(&names);
        let header = 8 + 12 * 31;
        // Strings start right after the header; offsets of the names in it.
        let s = |t: &str| {
            let strings = &meta[header..];
            let pos = strings
                .windows(t.len() + 1)
                .position(|w| &w[..t.len()] == t.as_bytes() && w[t.len()] == 0)
                .unwrap();
            META + header as u64 + pos as u64
        };
        let typedefs = META
            + u32::from_le_bytes(meta[8 + 12 * 19..8 + 12 * 19 + 4].try_into().unwrap()) as u64;

        let mut heap = vec![0u8; 0x4000];
        let table = HEAP;
        // Past the 64 entries probed at the table.
        let player = HEAP + 0x200;
        let int32 = HEAP + 0x300;
        let fields = HEAP + 0x500;
        let methods = HEAP + 0x600;
        let method = HEAP + 0x700;
        let statics = HEAP + 0x800;
        let ty_int = HEAP + 0x900;
        let ty_player = HEAP + 0x910;
        let decoy = HEAP + 0x1000;
        let rel = |a: u64| a - HEAP;
        put(&mut heap, rel(table), player);
        put(&mut heap, rel(table) + 16, int32);
        for (k, n, ns) in [(player, "Player", "Game"), (int32, "Int32", "")] {
            put(&mut heap, rel(k) + V39.name, s(n));
            put(&mut heap, rel(k) + V39.namespace, s(ns));
            put(&mut heap, rel(k) + V39.this, k);
        }
        put(&mut heap, rel(player) + V39.parent, int32);
        put(&mut heap, rel(player) + V39.fields, fields);
        put(&mut heap, rel(player) + V39.methods, methods);
        put(&mut heap, rel(player) + V39.static_fields, statics);
        heap[rel(player) as usize + V39.field_count as usize] = 3;
        heap[rel(player) as usize + V39.method_count as usize] = 1;
        // int, attrs 0; Player (class), attrs static
        put(&mut heap, rel(ty_int) + 8, 0x08 << 16);
        put(&mut heap, rel(ty_player), typedefs);
        put(
            &mut heap,
            rel(ty_player) + 8,
            (0x12 << 16) | FIELD_ATTRIBUTE_STATIC as u64,
        );
        // Field names live outside the metadata too.
        heap[0x2000..0x2003].copy_from_slice(b"hp\0");
        heap[0x2010..0x2019].copy_from_slice(b"Instance\0");
        let mut field = |i: u64, name: u64, ty: u64, off: u32| {
            let f = rel(fields) + i * FIELD_LEN as u64;
            put(&mut heap, f, name);
            put(&mut heap, f + 8, ty);
            put(&mut heap, f + 16, player);
            heap[f as usize + 24..f as usize + 28].copy_from_slice(&off.to_le_bytes());
        };
        field(0, HEAP + 0x2000, ty_int, 0x50);
        field(1, HEAP + 0x2010, ty_player, 0x8);
        // A third slot that belongs to another class: the list ends before it.
        put(&mut heap, rel(methods), method);
        put(&mut heap, rel(method), 0x40_1800);
        put(&mut heap, rel(method) + V39.m_name, s("Int32"));
        put(&mut heap, rel(method) + V39.m_klass, player);
        put(&mut heap, rel(method) + V39.m_return, ty_int);
        heap[rel(method) as usize + V39.m_flags as usize] = METHOD_ATTRIBUTE_STATIC as u8;
        heap[rel(method) as usize + V39.m_argc as usize] = 2;
        // Decoy: an array of small numbers.
        for i in 0..8 {
            put(&mut heap, rel(decoy) + 8 * i, 0x1000 + i);
        }

        let mut data = vec![0u8; 0x1000];
        put(&mut data, 0x10, decoy);
        put(&mut data, 0x18, table);
        let (mem, ga) = game_assembly(
            FakeMemory::new().with_file(
                META,
                meta,
                "/g/Game_Data/il2cpp_data/Metadata/global-metadata.dat",
            ),
            data,
            native,
        );
        let mem = mem.with_region(HEAP, heap);
        let regions = mem.regions().unwrap();
        (mem, regions, ga)
    }
}

#[cfg(test)]
pub mod fake_dict {
    //! A game with one `Dictionary<Kind, uint>`, keyed by an enum, and a copy of it.
    use super::fake::*;
    use super::*;
    use crate::memory::FakeMemory;

    /// The field holding the dictionary, and the copy.
    pub const SLOT: u64 = HEAP + 0x1800;
    pub const DICT: u64 = HEAP + 0x1000;
    pub const COPY: u64 = HEAP + 0x1400;
    /// The holder object, its copy, an object of the subclass Boss, and a decoy.
    pub const HOLDER: u64 = HEAP + 0x1900;
    pub const HOLDER_COPY: u64 = HEAP + 0x4200;
    pub const BOSS: u64 = HEAP + 0x4800;
    pub const DECOY: u64 = HEAP + 0x4900;

    fn put(b: &mut [u8], at: u64, v: u64) {
        b[at as usize..at as usize + 8].copy_from_slice(&v.to_le_bytes());
    }
    fn put32(b: &mut [u8], at: u64, v: u32) {
        b[at as usize..at as usize + 4].copy_from_slice(&v.to_le_bytes());
    }

    pub fn game() -> (FakeMemory, Module) {
        game_on(false)
    }

    /// `game`, as a Windows build or (`native`) a native Linux one.
    pub fn game_on(native: bool) -> (FakeMemory, Module) {
        let names = [
            ("System.Collections.Generic", "Dictionary`2"),
            ("", "Entry"),
            ("Game", "Kind"),
            ("System", "Enum"),
            ("Game", "Holder"),
            ("Game", "Vec"),
            ("System.Collections.Generic", "List`1"),
            ("Game", "Holder[]"),
            ("Game", "Vec[]"),
            ("Game", "Boss"),
        ];
        // Kind: value__ (field 100), A = 0, B = 5, C = 7.
        let meta = metadata_with(
            &names,
            &[(2, 100)],
            &[(101, &[0]), (102, &[5]), (103, &[7])],
        );
        let header = 8 + 12 * 31;
        let s = |t: &str| {
            let strings = &meta[header..];
            let pos = strings
                .windows(t.len() + 1)
                .position(|w| &w[..t.len()] == t.as_bytes() && w[t.len()] == 0)
                .unwrap();
            META + header as u64 + pos as u64
        };
        let typedefs = META
            + u32::from_le_bytes(meta[8 + 12 * 19..8 + 12 * 19 + 4].try_into().unwrap()) as u64;

        let mut h = vec![0u8; 0x5000];
        let rel = |a: u64| a - HEAP;
        let (dict, entry, kind, enm, arr) = (
            HEAP + 0x200,
            HEAP + 0x400,
            HEAP + 0x600,
            HEAP + 0x800,
            HEAP + 0xa00,
        );
        let (holder, vec, list_k, holders, vecs) = (
            HEAP + 0x2400,
            HEAP + 0x2600,
            HEAP + 0x2800,
            HEAP + 0x2a00,
            HEAP + 0x2c00,
        );
        let boss = HEAP + 0x2e00;
        for (i, k) in [
            dict, entry, kind, enm, holder, vec, list_k, holders, vecs, boss,
        ]
        .into_iter()
        .enumerate()
        {
            put(&mut h, 8 * i as u64, k);
            let (ns, n) = names[i];
            put(&mut h, rel(k) + V39.name, s(n));
            put(&mut h, rel(k) + V39.namespace, s(ns));
            put(&mut h, rel(k) + V39.this, k);
        }
        put(&mut h, rel(kind) + V39.parent, enm);
        put(&mut h, rel(arr) + V39.element_class, entry);
        put32(&mut h, rel(arr) + V39.element_size, 16);
        put(&mut h, rel(holders) + V39.element_class, holder);
        // IL2CPP makes an array class's name at run time, on the heap.
        h[0x3f00..0x3f09].copy_from_slice(b"Holder[]\0");
        put(&mut h, rel(holders) + V39.name, HEAP + 0x3f00);
        h[0x3f20..0x3f28].copy_from_slice(b"Entry[]\0");
        put(&mut h, rel(arr) + V39.name, HEAP + 0x3f20);
        put(&mut h, rel(arr) + V39.this, arr);
        h[0x3f30..0x3f36].copy_from_slice(b"Vec[]\0");
        put(&mut h, rel(vecs) + V39.name, HEAP + 0x3f30);
        put32(&mut h, rel(holders) + V39.element_size, 8);
        put(&mut h, rel(vecs) + V39.element_class, vec);
        put32(&mut h, rel(vecs) + V39.element_size, 8);
        // Holder's own type, which an element of Holder[] has.
        put32(&mut h, rel(holder) + V39.byval_arg + 8, 0x12 << 16);
        put(&mut h, rel(holder) + V39.static_fields, HEAP + 0x1c00);
        put32(&mut h, rel(holder) + V39.static_size, 8);
        put32(&mut h, rel(holder) + V39.instance_size, 0x38);
        put32(&mut h, rel(list_k) + V39.instance_size, 0x20);
        put32(&mut h, rel(dict) + V39.instance_size, 0x38);
        // An array's header: its class, monitor, bounds and length.
        for k in [arr, holders, vecs] {
            put32(&mut h, rel(k) + V39.instance_size, 0x20);
        }
        // Boss derives from Holder, with no fields of its own.
        put(&mut h, rel(boss) + V39.parent, holder);
        put32(&mut h, rel(boss) + V39.instance_size, 0x38);

        // Types: int, uint, byte, a reference, Kind, and Kind's constants.
        let ty = |i: u64| HEAP + 0xc00 + 16 * i;
        let tys: [(u64, u32); 8] = [
            (0, 0x08 << 16),
            (0, 0x09 << 16),
            (0, 0x05 << 16),
            (0, 0x12 << 16),
            (typedefs + 2 * TYPEDEF_LEN, 0x11 << 16),
            (
                typedefs + 2 * TYPEDEF_LEN,
                (0x11 << 16) | (FIELD_ATTRIBUTE_STATIC | FIELD_ATTRIBUTE_LITERAL) as u32,
            ),
            (0, (0x12 << 16) | FIELD_ATTRIBUTE_STATIC as u32),
            (typedefs + 5 * TYPEDEF_LEN, 0x11 << 16),
        ];
        for (i, (data, bits)) in tys.into_iter().enumerate() {
            put(&mut h, rel(ty(i as u64)), data);
            put32(&mut h, rel(ty(i as u64)) + 8, bits);
        }
        let (t_int, t_uint, t_byte, t_ref, t_kind, t_const, t_static, t_vec) =
            (ty(0), ty(1), ty(2), ty(3), ty(4), ty(5), ty(6), ty(7));
        // Vec's own type, which an element of Vec[] has.
        put(&mut h, rel(vec) + V39.byval_arg, typedefs + 5 * TYPEDEF_LEN);
        put32(&mut h, rel(vec) + V39.byval_arg + 8, 0x11 << 16);

        // Field names, then each class's fields.
        let mut text = 0x3000u64;
        let mut name = |h: &mut Vec<u8>, n: &str| {
            let at = text;
            h[at as usize..at as usize + n.len()].copy_from_slice(n.as_bytes());
            text += n.len() as u64 + 1;
            HEAP + at
        };
        let mut list = 0x2000u64;
        let mut fields = |h: &mut Vec<u8>, k: u64, fs: &[(&str, u64, u32)]| {
            put(h, rel(k) + V39.fields, HEAP + list);
            h[(rel(k) + V39.field_count) as usize] = fs.len() as u8;
            for (n, t, off) in fs {
                let nm = name(h, n);
                put(h, list, nm);
                put(h, list + 8, *t);
                put(h, list + 16, k);
                put32(h, list + 24, *off);
                list += FIELD_LEN as u64;
            }
        };
        fields(
            &mut h,
            dict,
            &[
                ("_buckets", t_ref, 0x10),
                ("_entries", t_ref, 0x18),
                ("_count", t_int, 0x20),
                ("_freeList", t_int, 0x24),
                ("_freeCount", t_int, 0x28),
                ("_version", t_int, 0x2c),
                ("_comparer", t_ref, 0x30),
            ],
        );
        fields(
            &mut h,
            entry,
            &[
                ("hashCode", t_int, 0x10),
                ("next", t_int, 0x14),
                ("key", t_kind, 0x18),
                ("value", t_uint, 0x1c),
            ],
        );
        fields(
            &mut h,
            kind,
            &[
                ("value__", t_byte, 0x10),
                ("A", t_const, 0),
                ("B", t_const, 0),
                ("C", t_const, 0),
            ],
        );

        fields(
            &mut h,
            holder,
            &[
                ("Instance", t_static, 0),
                ("bag", t_ref, 0x10),
                ("arr", t_ref, 0x18),
                ("<Pos>k__BackingField", t_vec, 0x20),
                ("list", t_ref, 0x28),
                ("vecs", t_ref, 0x30),
            ],
        );
        fields(&mut h, vec, &[("x", t_int, 0x10), ("y", t_int, 0x14)]);
        fields(
            &mut h,
            list_k,
            &[
                ("_items", t_ref, 0x10),
                ("_size", t_int, 0x18),
                ("_version", t_int, 0x1c),
            ],
        );
        // The holder: static Instance, bag = the dictionary, arr = [itself],
        // Pos = {3, 4}, list = [itself].
        let (obj, arr_obj, list_obj) = (HEAP + 0x1900, HEAP + 0x1a00, HEAP + 0x1b00);
        put(&mut h, 0x1c00, obj);
        put(&mut h, rel(obj), holder);
        put(&mut h, rel(obj) + 0x10, DICT);
        put(&mut h, rel(obj) + 0x18, arr_obj);
        put32(&mut h, rel(obj) + 0x20, 3);
        put32(&mut h, rel(obj) + 0x24, 4);
        put(&mut h, rel(obj) + 0x28, list_obj);
        put(&mut h, rel(arr_obj), holders);
        put(&mut h, rel(arr_obj) + 0x18, 1);
        put(&mut h, rel(arr_obj) + 0x20, obj);
        put(&mut h, rel(list_obj), list_k);
        put(&mut h, rel(list_obj) + 0x10, arr_obj);
        put32(&mut h, rel(list_obj) + 0x18, 1);
        // A Boss with Pos = {7, 8}; and a word holding Holder's class that is not an
        // object (its bag would point at unmapped memory).
        put(&mut h, rel(BOSS), boss);
        put32(&mut h, rel(BOSS) + 0x20, 7);
        put32(&mut h, rel(BOSS) + 0x24, 8);
        put(&mut h, rel(DECOY), holder);
        put(&mut h, rel(DECOY) + 0x10, 0x1234);
        // vecs: a List<Vec> of {1, 2}, {5, 6}, room for 4; and a copy of the holder (as
        // a game keeps one per frame) with its own copy of the list, whose `_version`
        // differs (copies do not share a list's edit count).
        let copy = HEAP + 0x4200;
        for (o, l, a) in [
            (obj, HEAP + 0x4000, HEAP + 0x4100),
            (copy, HEAP + 0x4300, HEAP + 0x4400),
        ] {
            if o == copy {
                let b = h[rel(obj) as usize..rel(obj) as usize + 0x38].to_vec();
                h[rel(copy) as usize..rel(copy) as usize + 0x38].copy_from_slice(&b);
            }
            put(&mut h, rel(o) + 0x30, l);
            put(&mut h, rel(l), list_k);
            put(&mut h, rel(l) + 0x10, a);
            put32(&mut h, rel(l) + 0x18, 2);
            put32(&mut h, rel(l) + 0x1c, if o == copy { 9 } else { 1 });
            put(&mut h, rel(a), vecs);
            put(&mut h, rel(a) + 0x18, 4);
            for (i, (x, y)) in [(1u32, 2u32), (5, 6)].into_iter().enumerate() {
                put32(&mut h, rel(a) + 0x20 + 8 * i as u64, x);
                put32(&mut h, rel(a) + 0x24 + 8 * i as u64, y);
            }
        }

        // Two copies: A = 10 and C = 3; 7 slots, 7 buckets; both keys hash to bucket 0.
        for (obj, entries, buckets) in [
            (DICT, HEAP + 0x1100, HEAP + 0x1200),
            (COPY, HEAP + 0x1500, HEAP + 0x1600),
        ] {
            put(&mut h, rel(obj), dict);
            put(&mut h, rel(obj) + 0x10, buckets);
            put(&mut h, rel(obj) + 0x18, entries);
            put32(&mut h, rel(obj) + 0x20, 2);
            put32(&mut h, rel(obj) + 0x24, u32::MAX);
            put32(&mut h, rel(obj) + 0x2c, 9);
            put(&mut h, rel(entries), arr);
            put(&mut h, rel(entries) + 0x18, 7);
            // An object's references lead to objects; the fake has no int[], any class does.
            put(&mut h, rel(buckets), arr);
            put(&mut h, rel(buckets) + 0x18, 7);
            let e = rel(entries) + 0x20;
            for (i, (key, value, next)) in [(0u8, 10u32, -1i32), (7, 3, 0)].into_iter().enumerate()
            {
                let at = e + 16 * i as u64;
                put32(&mut h, at, key as u32);
                put32(&mut h, at + 4, next as u32);
                h[at as usize + 8] = key;
                put32(&mut h, at + 12, value);
            }
            put32(&mut h, rel(buckets) + 0x20, 2);
        }
        put(&mut h, rel(SLOT), DICT);

        let mut data = vec![0u8; 0x1000];
        put(&mut data, 0x18, HEAP);
        let (mem, ga) = game_assembly(
            FakeMemory::new().with_file(
                META,
                meta,
                "/g/Game_Data/il2cpp_data/Metadata/global-metadata.dat",
            ),
            data,
            native,
        );
        let mem = mem.with_region(HEAP, h);
        (mem, ga)
    }

    #[test]
    fn free_entry_shadows_live_key() {
        use crate::memory::Memory;
        let (mem, ga) = game();
        let il = Il2cpp::detect(&mem, &mem.regions().unwrap(), &ga).unwrap();
        // .NET Core: a removed C stays in slot 0 (its key kept, since Kind holds no
        // references) on the free list (next <= -2), A sits in slot 1 and C was added
        // again in slot 2.
        let e = HEAP + 0x1100 + 0x20;
        mem.write_at(e, &7u32.to_le_bytes()).unwrap();
        mem.write_at(e + 4, &(-2i32).to_le_bytes()).unwrap();
        mem.write_at(e + 8, &[7]).unwrap();
        mem.write_at(e + 12, &99u32.to_le_bytes()).unwrap();
        // slot 1: live A = 10
        mem.write_at(e + 16, &0u32.to_le_bytes()).unwrap();
        mem.write_at(e + 20, &(-1i32).to_le_bytes()).unwrap();
        mem.write_at(e + 24, &[0]).unwrap();
        mem.write_at(e + 28, &10u32.to_le_bytes()).unwrap();
        // slot 2: live C = 3
        mem.write_at(e + 32, &7u32.to_le_bytes()).unwrap();
        mem.write_at(e + 36, &(-1i32).to_le_bytes()).unwrap();
        mem.write_at(e + 40, &[7]).unwrap();
        mem.write_at(e + 44, &3u32.to_le_bytes()).unwrap();
        mem.write_at(DICT + 0x20, &3u32.to_le_bytes()).unwrap();
        mem.write_at(DICT + 0x28, &1u32.to_le_bytes()).unwrap();
        let d = il.dict(&mem, DICT).unwrap();
        let i = d.find_key(&mem, "C").unwrap();
        assert_eq!(
            i, 2,
            "the live entry, not the free slot holding a stale key"
        );
        assert_eq!(d.live_count(), 2);
        assert_eq!(d.key_set(&d.entries(&mem).unwrap()).len(), 2);
    }

    #[test]
    fn a_list_counts_no_more_than_its_array_holds() {
        use crate::memory::Memory;
        let (mem, ga) = game();
        let il = Il2cpp::detect(&mem, &mem.regions().unwrap(), &ga).unwrap();
        let list = HEAP + 0x4000;
        assert_eq!(il.list_parts(&mem, list).map(|p| p.count), Some(2));
        mem.write_at(list + 0x18, &5u32.to_le_bytes()).unwrap();
        assert!(il.list_parts(&mem, list).is_none(), "room for 4");
    }

    #[test]
    fn large_tables_are_read_up_to_their_own_limit() {
        use crate::memory::Memory;
        let (mem, ga) = game();
        let il = Il2cpp::detect(&mem, &mem.regions().unwrap(), &ga).unwrap();
        let n = super::dict::MAX_ENTRIES as u64 + 1;
        mem.write_at(HEAP + 0x1100 + 0x18, &n.to_le_bytes())
            .unwrap();
        let e = il.dict(&mem, DICT).unwrap_err();
        assert!(e.contains("more than"), "{e}");
        assert_eq!(
            il.dict_up_to(&mem, DICT, 1 << 20).unwrap().st.capacity,
            n as usize
        );
    }

    #[test]
    fn reads_a_dictionary_keyed_by_an_enum() {
        let (mem, ga) = game();
        let il = Il2cpp::detect(&mem, &mem.regions().unwrap(), &ga).unwrap();
        let d = il.dict(&mem, DICT).unwrap();
        assert_eq!(d.name, "Dictionary<Kind, uint>");
        assert_eq!((d.st.count, d.st.capacity, d.entry_size), (2, 7, 16));
        let k = &d.key.parts[0];
        assert_eq!(
            k.choices,
            vec![("A".into(), 0), ("B".into(), 5), ("C".into(), 7)]
        );
        let e = d.entries(&mem).unwrap();
        assert_eq!(d.key.text(&e[1].key), "C");
        assert_eq!(d.value.text(&e[1].value), "3");
        assert!(il.dict(&mem, SLOT).is_err(), "not a dictionary");
    }

    #[test]
    fn walks_named_paths() {
        use crate::location::{Base, Location};
        let (mem, ga) = game();
        let il = Il2cpp::detect(&mem, &mem.regions().unwrap(), &ga).unwrap();
        let class = |c: &str| match c {
            "Game.Holder" | "Holder" => Some(4),
            _ => None,
        };
        let walk = |p: &str| {
            let Base::Named(p) = Location::parse(p, &[]).unwrap().base else {
                panic!("{p} is not a named path")
            };
            il.walk(&mem, &p, class).map(|s| s.addr)
        };
        let obj = HEAP + 0x1900;
        assert_eq!(walk("Holder::Instance"), Some(HEAP + 0x1c00));
        assert_eq!(walk("Game.Holder::Instance.bag"), Some(obj + 0x10));
        // Entry 1 (C) of the dictionary: its value.
        assert_eq!(
            walk("Holder::Instance.bag[C]"),
            Some(HEAP + 0x1100 + 0x20 + 16 + 12)
        );
        assert_eq!(
            walk("Holder::Instance.bag[7]"),
            walk("Holder::Instance.bag[C]")
        );
        assert_eq!(
            walk("Holder::Instance.arr[0].bag[A]"),
            Some(HEAP + 0x1100 + 0x20 + 12)
        );
        assert_eq!(walk("Holder::Instance.Pos.y"), Some(obj + 0x24));
        assert_eq!(walk("Holder::Instance.list[0].Pos.x"), Some(obj + 0x20));
        assert_eq!(
            walk("Holder::Instance.list[1]"),
            None,
            "past the list's size"
        );
        assert_eq!(walk("Holder::Instance.bag[B]"), None, "no such key");
        assert_eq!(walk("Holder::Instance.nope"), None);
        assert_eq!(walk("Nope::Instance"), None);
    }

    #[test]
    fn walks_say_where_they_stop_and_what_holds_the_slot() {
        use crate::location::{Base, Location};
        struct R;
        impl Roots for R {
            fn class_index(&self, name: &str) -> Result<usize, String> {
                (name == "Holder")
                    .then_some(4)
                    .ok_or_else(|| format!("no class {name}"))
            }
            fn asset(&self, key: &str) -> Result<Slot, String> {
                Err(format!("no asset {key}"))
            }
        }
        let (mem, ga) = game();
        let il = Il2cpp::detect(&mem, &mem.regions().unwrap(), &ga).unwrap();
        let walk = |p: &str| {
            let Base::Named(p) = Location::parse(p, &[]).unwrap().base else {
                panic!("{p} is not a named path")
            };
            il.resolve_path(&mem, &p, &R)
        };
        let w = walk("Holder::Instance.Pos.y").unwrap();
        assert_eq!(w.slot.addr, HOLDER + 0x24);
        assert_eq!(w.holder, Some(HOLDER), "a struct field stays in its object");
        assert_eq!(walk("Holder::Instance").unwrap().holder, None, "a static");
        let w = walk("Holder::Instance.bag[C]").unwrap();
        assert_eq!(w.holder, Some(HEAP + 0x1100), "in the entries array");
        assert_eq!(
            walk("Holder::Instance.bag[B].x").unwrap_err(),
            WalkError::Step(1)
        );
        assert!(matches!(walk("Nope::Instance"), Err(WalkError::Root(_))));
        assert_eq!(
            walk("@hero.x").unwrap_err(),
            WalkError::Root("no asset hero".into())
        );
    }

    #[test]
    fn walks_named_paths_in_a_native_build() {
        use crate::location::{Base, Location};
        let (mem, ga) = game_on(true);
        let il = Il2cpp::detect(&mem, &mem.regions().unwrap(), &ga).unwrap();
        let Base::Named(p) = Location::parse("Holder::Instance.bag[C]", &[])
            .unwrap()
            .base
        else {
            panic!("not a named path")
        };
        assert_eq!(
            il.walk(&mem, &p, |c| (c == "Holder").then_some(4))
                .map(|s| s.addr),
            Some(HEAP + 0x1100 + 0x20 + 16 + 12)
        );
    }

    #[test]
    fn walks_from_objects_and_assets() {
        use crate::location::{Base, Location};
        let (mem, ga) = game();
        let il = Il2cpp::detect(&mem, &mem.regions().unwrap(), &ga).unwrap();
        // Asset 5's object is held where Holder::Instance is: the slot an engine gives.
        let held = il
            .walk(&mem, &path("Holder::Instance"), |_| Some(4))
            .unwrap();
        let asset = |k: &str| (k == "5").then_some(held);
        let walk = |p: &str| {
            il.walk_with(&mem, &path(p), |_| Some(4), &asset)
                .map(|s| s.addr)
        };
        fn path(p: &str) -> crate::location::NamePath {
            let Base::Named(p) = Location::parse(p, &[]).unwrap().base else {
                panic!("{p} is not a named path")
            };
            p
        }
        assert_eq!(walk("@0x801900"), Some(HOLDER));
        assert_eq!(walk("@0x801900.Pos.y"), Some(HOLDER + 0x24));
        assert_eq!(walk("@0x804800.Pos.x"), Some(BOSS + 0x20), "a subclass");
        assert_eq!(walk("@0x801b00[0].Pos.x"), Some(HOLDER + 0x20), "a list");
        assert_eq!(walk("@0x801904"), None, "not an object");
        assert_eq!(walk("@0x1234.Pos"), None, "unmapped");
        assert_eq!(walk("@5.Pos.x"), Some(HOLDER + 0x20));
        assert_eq!(walk("@6.Pos.x"), None);
        // The game reloads the asset: its slot points at another object.
        mem.write_at(held.addr, &HOLDER_COPY.to_le_bytes()).unwrap();
        assert_eq!(walk("@5.Pos.x"), Some(HOLDER_COPY + 0x20));
    }

    #[test]
    fn tells_objects_from_other_words() {
        let (mem, ga) = game();
        let il = Il2cpp::detect(&mem, &mem.regions().unwrap(), &ga).unwrap();
        let (holder, boss) = (
            il.class_ptr(&mem, 4).unwrap(),
            il.class_ptr(&mem, 9).unwrap(),
        );
        assert!(il.is_instance(&mem, HOLDER, holder));
        assert!(il.is_instance(&mem, HOLDER_COPY, holder));
        assert!(il.is_instance(&mem, BOSS, boss));
        assert!(
            !il.is_instance(&mem, DECOY, holder),
            "a field points nowhere"
        );
        assert!(
            !il.is_instance(&mem, HEAP + 8 * 4, holder),
            "the class table"
        );
        assert!(
            !il.is_instance(&mem, holder + V39.this, holder),
            "the class itself"
        );
        assert!(!il.is_instance(&mem, BOSS, holder), "another class");
    }
}

#[cfg(test)]
mod tests {
    use super::fake::*;
    use super::*;

    #[test]
    fn index_widths_from_entry_sizes() {
        // v39: 82-byte type definitions, 32-byte methods, 12-byte parameters.
        let d = Defs::new(82, (0, 32 * 10, 10), (0, 12 * 4, 4)).unwrap();
        assert_eq!(
            (d.ty, d.typedef, d.container, d.field_start()),
            (4, 2, 2, 26)
        );
        // A smaller game: 2-byte type indexes, 1-byte containers.
        let d = Defs::new(75, (0, 29, 1), (0, 10, 1)).unwrap();
        assert_eq!((d.ty, d.typedef, d.container), (2, 2, 1));
        assert!(Defs::new(82, (0, 0, 0), (0, 12, 1)).is_none(), "no methods");
        assert!(
            Defs::new(83, (0, 32, 1), (0, 12, 1)).is_none(),
            "3-byte container"
        );
        assert_eq!(index_at(&[0xff, 0xff, 1], 0, 2), None);
        assert_eq!(index_at(&[0x34, 0x12, 0xff], 0, 2), Some(0x1234));
        assert_eq!(index_at(&[0xff, 0xff, 0xff, 0x7f], 0, 4), Some(0x7fff_ffff));
    }
    use crate::memory::FakeMemory;

    #[test]
    fn finds_the_table_past_a_decoy() {
        let (mem, regions, ga) = game();
        let il = Il2cpp::detect(&mem, &regions, &ga).unwrap();
        assert_eq!((il.version, il.count, il.table), (39, 3, HEAP));
        assert_eq!(il.entries(&mem)[1], 0);
        // Not IL2CPP: no metadata mapped.
        let plain = FakeMemory::new().with_region(HEAP, vec![0; 0x1000]);
        assert!(Il2cpp::detect(&plain, &plain.regions().unwrap(), &ga).is_err());
    }

    #[test]
    fn finds_the_table_in_a_native_build() {
        let (mem, regions, ga) = game_on(true);
        assert_eq!(ga.name, "GameAssembly.so");
        let il = Il2cpp::detect(&mem, &regions, &ga).unwrap();
        assert_eq!((il.count, il.table, il.format), (3, HEAP, Format::Elf));
        assert_eq!(first_arg(il.format), "rdi");
        let c = il.class(&mem, 0).unwrap();
        assert_eq!(c.name.full(), "Game.Player");
        assert_eq!(
            (c.fields[0].name.as_str(), c.fields[0].offset),
            ("hp", 0x50)
        );
        assert_eq!(c.fields[1].address, Some(HEAP + 0x808));
        assert_eq!(c.methods[0].address, 0x40_1800);
        // The table pointer sits in .bss, past the file's mapping.
        let mods = crate::modules::Modules::load(&mem, "Game.x86_64").unwrap();
        let so = mods.game_assembly().unwrap();
        assert_eq!((so.start, so.end), (GA, GA + 0x2000));
        assert_eq!(
            mods.static_name(0x40_1800).as_deref(),
            Some("GameAssembly.so+0x1800")
        );

        let (mem, regions, dll) = game_on(false);
        let il = Il2cpp::detect(&mem, &regions, &dll).unwrap();
        assert_eq!((il.table, first_arg(il.format)), (HEAP, "rcx"));
    }

    #[test]
    fn keeps_classes_only_once_set_up() {
        let (mem, regions, ga) = game();
        let il = Il2cpp::detect(&mem, &regions, &ga).unwrap();
        let k = il.class_ptr(&mem, 0).unwrap();
        let fields = read_ptr(&mem, k + V39.fields).unwrap();
        // The class is in the table, its fields not set up yet.
        mem.write_at(k + V39.fields, &0u64.to_le_bytes()).unwrap();
        assert!(il.field_of(&mem, k, "hp").is_none());
        mem.write_at(k + V39.fields, &fields.to_le_bytes()).unwrap();
        assert_eq!(il.field_of(&mem, k, "hp").map(|f| f.offset), Some(0x50));
        // Set up: kept, misses too.
        assert!(il.field_of(&mem, k, "nope").is_none());
        mem.write_at(k + V39.fields, &0u64.to_le_bytes()).unwrap();
        assert_eq!(il.field_of(&mem, k, "hp").map(|f| f.offset), Some(0x50));
        assert_eq!(il.info(&mem, k).unwrap().name.full(), "Game.Player");
    }

    #[test]
    fn needs_a_writable_segment() {
        let (mem, regions, ga) = game_on(true);
        // The data segment loses PF_W: there is no writable data to search.
        let phdr = GA + 0x40 + 56 + 4;
        mem.write_at(phdr, &4u32.to_le_bytes()).unwrap();
        let e = Il2cpp::detect(&mem, &regions, &ga).unwrap_err();
        assert_eq!(e, "the class table was not found in GameAssembly.so's data");
        mem.write_at(GA, b"\0\0\0\0").unwrap();
        let e = Il2cpp::detect(&mem, &regions, &ga).unwrap_err();
        assert_eq!(e, "GameAssembly.so is not a 64-bit PE or ELF image");
    }

    #[test]
    fn reads_classes() {
        let (mem, regions, _) = game();
        let meta = metadata_region(&regions).unwrap();
        let typedefs = {
            let b = mem.bytes(meta.0 + 8 + 12 * 19, 4).unwrap();
            meta.0 + u32_at(&b, 0) as u64
        };
        let strings = {
            let b = mem.bytes(meta.0 + 8 + 12 * 2, 4).unwrap();
            meta.0 + u32_at(&b, 0) as u64
        };
        let il = Il2cpp {
            version: 39,
            layout: &V39,
            meta,
            strings,
            typedefs,
            typedef_len: TYPEDEF_LEN,
            count: 3,
            table: HEAP,
            format: Format::Pe,
            defs: None,
            cache: Default::default(),
        };
        assert_eq!(il.name(&mem, 1).unwrap().full(), "Game.Unused");
        assert!(il.class(&mem, 1).is_none(), "not loaded");
        let c = il.class(&mem, 0).unwrap();
        assert_eq!(c.name.full(), "Game.Player");
        let parent = il.info(&mem, c.parent.unwrap()).unwrap();
        assert_eq!(parent.name.full(), "Int32");
        assert_eq!(c.fields.len(), 2);
        let hp = &c.fields[0];
        assert_eq!(
            (
                hp.name.as_str(),
                hp.type_name.as_str(),
                hp.value_type,
                hp.offset,
                hp.is_static
            ),
            ("hp", "int", Some(ValueType::Int32), 0x50, false)
        );
        let inst = &c.fields[1];
        assert_eq!(
            (inst.type_name.as_str(), inst.is_static, inst.address),
            ("Player", true, Some(HEAP + 0x808))
        );
        let m = &c.methods[0];
        assert_eq!(
            (m.address, m.is_static, m.returns.as_str(), m.params),
            (0x40_1800, true, "int", 2)
        );
    }
}

#[cfg(test)]
pub mod fake_quantum;

#[cfg(test)]
pub mod fake_random;

#[cfg(test)]
pub mod fake_loc {
    //! A game using Unity's Localization package: string tables sharing one key table.
    use super::fake::*;
    use super::*;
    use crate::memory::FakeMemory;

    pub const NAMES: [(&str, &str); 7] = [
        ("UnityEngine.Localization.Tables", "StringTable"),
        ("UnityEngine.Localization.Tables", "SharedTableData"),
        ("", "SharedTableEntry"),
        ("", "StringTableEntry"),
        ("UnityEngine.Localization", "LocaleIdentifier"),
        ("System.Collections.Generic", "List`1"),
        ("System", "String"),
    ];

    /// A class's table index by full or bare name, as `engines::Game::class`.
    pub fn class(n: &str) -> Option<usize> {
        NAMES
            .iter()
            .position(|(ns, name)| *name == n || format!("{ns}.{name}") == n)
    }

    /// A bump allocator over a fake heap at `HEAP`.
    pub struct Heap {
        pub h: Vec<u8>,
        pub next: u64,
    }

    impl Heap {
        pub fn alloc(&mut self, len: u64) -> u64 {
            let at = self.next;
            self.next += len.next_multiple_of(16);
            assert!(self.next - HEAP <= self.h.len() as u64);
            at
        }
        pub fn put(&mut self, at: u64, v: u64) {
            let i = (at - HEAP) as usize;
            self.h[i..i + 8].copy_from_slice(&v.to_le_bytes());
        }
        pub fn put32(&mut self, at: u64, v: u32) {
            let i = (at - HEAP) as usize;
            self.h[i..i + 4].copy_from_slice(&v.to_le_bytes());
        }
        pub fn cstr(&mut self, s: &str) -> u64 {
            let at = self.alloc(s.len() as u64 + 1);
            let i = (at - HEAP) as usize;
            self.h[i..i + s.len()].copy_from_slice(s.as_bytes());
            at
        }
        pub fn string(&mut self, k: u64, s: &str) -> u64 {
            let u: Vec<u16> = s.encode_utf16().collect();
            let at = self.alloc(0x14 + 2 * u.len() as u64);
            self.put(at, k);
            self.put32(at + 0x10, u.len() as u32);
            for (i, c) in u.iter().enumerate() {
                let p = (at - HEAP) as usize + 0x14 + 2 * i;
                self.h[p..p + 2].copy_from_slice(&c.to_le_bytes());
            }
            at
        }
        /// A `List<T>` of references, with its array (one spare slot).
        fn list(&mut self, list_k: u64, array_k: u64, items: &[u64]) -> u64 {
            let a = self.alloc(0x20 + 8 * (items.len() as u64 + 1));
            self.put(a, array_k);
            self.put(a + 0x18, items.len() as u64 + 1);
            for (i, &e) in items.iter().enumerate() {
                self.put(a + 0x20 + 8 * i as u64, e);
            }
            let l = self.alloc(0x20);
            self.put(l, list_k);
            self.put(l + 0x10, a);
            self.put32(l + 0x18, items.len() as u32);
            l
        }
    }

    /// The keys every table shares, by id; then one string table per `(locale, [(id,
    /// text)])`. Returns the memory, GameAssembly.dll and the tables, in that order.
    pub fn game(
        keys: &[(i64, &str)],
        tables: &[(&str, &[(i64, &str)])],
    ) -> (FakeMemory, Module, Vec<u64>) {
        let meta = metadata(&NAMES);
        let header = 8 + 12 * 31;
        let s = |t: &str| {
            let strings = &meta[header..];
            let pos = strings
                .windows(t.len() + 1)
                .position(|w| &w[..t.len()] == t.as_bytes() && w[t.len()] == 0)
                .unwrap();
            META + header as u64 + pos as u64
        };
        let mut h = Heap {
            h: vec![0u8; 0x10000],
            // Past the 64 entries probed at the class table.
            next: HEAP + 0x200,
        };
        let ks: Vec<u64> = (0..NAMES.len())
            .map(|_| h.alloc(V39.class_len as u64))
            .collect();
        for (i, &k) in ks.iter().enumerate() {
            h.put(HEAP + 8 * i as u64, k);
            h.put(k + V39.name, s(NAMES[i].1));
            h.put(k + V39.namespace, s(NAMES[i].0));
            h.put(k + V39.this, k);
        }
        let [
            table_k,
            shared_k,
            key_k,
            entry_k,
            locale_k,
            list_k,
            string_k,
        ] = ks[..].try_into().unwrap();
        let ty = h.alloc(16);
        let fields = |h: &mut Heap, k: u64, fs: &[(&str, u32)]| {
            let at = h.alloc((fs.len() * FIELD_LEN) as u64);
            h.put(k + V39.fields, at);
            h.h[(k + V39.field_count - HEAP) as usize] = fs.len() as u8;
            for (i, (n, off)) in fs.iter().enumerate() {
                let f = at + (i * FIELD_LEN) as u64;
                let n = h.cstr(n);
                h.put(f, n);
                h.put(f + 8, ty);
                h.put(f + 16, k);
                h.put32(f + 24, *off);
            }
        };
        fields(
            &mut h,
            table_k,
            &[
                ("m_SharedData", 0x10),
                ("m_LocaleId", 0x18),
                ("m_TableData", 0x20),
            ],
        );
        fields(&mut h, shared_k, &[("m_Entries", 0x10)]);
        fields(&mut h, key_k, &[("m_Id", 0x10), ("m_Key", 0x18)]);
        fields(&mut h, entry_k, &[("m_Id", 0x10), ("m_Localized", 0x18)]);
        fields(&mut h, locale_k, &[("m_Code", 0x10)]);
        fields(&mut h, list_k, &[("_items", 0x10), ("_size", 0x18)]);
        // An array class of references; its name is made at run time.
        let array_k = h.alloc(V39.class_len as u64);
        let arr_name = h.cstr("Object[]");
        h.put(array_k + V39.name, arr_name);
        h.put(array_k + V39.this, array_k);
        h.put(array_k + V39.element_class, entry_k);
        h.put32(array_k + V39.element_size, 8);

        let pair = |h: &mut Heap, k: u64, id: i64, text: &str| {
            let t = h.string(string_k, text);
            let e = h.alloc(0x20);
            h.put(e, k);
            h.put(e + 0x10, id as u64);
            h.put(e + 0x18, t);
            e
        };
        let items: Vec<u64> = keys
            .iter()
            .map(|&(id, k)| pair(&mut h, key_k, id, k))
            .collect();
        let entries = h.list(list_k, array_k, &items);
        let shared = h.alloc(0x18);
        h.put(shared, shared_k);
        h.put(shared + 0x10, entries);
        let mut out = Vec::new();
        for (code, texts) in tables {
            let items: Vec<u64> = texts
                .iter()
                .map(|&(id, t)| pair(&mut h, entry_k, id, t))
                .collect();
            let data = h.list(list_k, array_k, &items);
            let code = h.string(string_k, code);
            let t = h.alloc(0x28);
            h.put(t, table_k);
            h.put(t + 0x10, shared);
            h.put(t + 0x18, code);
            h.put(t + 0x20, data);
            out.push(t);
        }

        let mut data = vec![0u8; 0x1000];
        data[0x18..0x20].copy_from_slice(&HEAP.to_le_bytes());
        let (mem, ga) = game_assembly(
            FakeMemory::new().with_file(
                META,
                meta,
                "/g/Game_Data/il2cpp_data/Metadata/global-metadata.dat",
            ),
            data,
            false,
        );
        let mem = mem.with_region(HEAP, h.h);
        (mem, ga, out)
    }
}
