//! The structure dissector's guesses: bytes at an address split into fields in address
//! order, each with a likely type, around the fields a user structure fixes.

use std::fmt::Write as _;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::value::{ValueType, fmt_addr, format_bytes};

/// Most bytes one structure covers.
pub const MAX_LEN: usize = 4096;
/// Most bytes of a text or byte-array field.
pub const MAX_TEXT: usize = 256;

/// A field's type: one of dowser's value types (not `all`), or a pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldType {
    Pointer,
    Value(ValueType),
}

/// Written as its name (`pointer`, `int32`, ...), so the derived schema would not fit.
impl utoipa::PartialSchema for FieldType {
    fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
        let names = std::iter::once("pointer").chain(VALUE_TYPES.iter().map(|(_, n)| *n));
        utoipa::openapi::ObjectBuilder::new()
            .schema_type(utoipa::openapi::schema::Type::String)
            .enum_values(Some(names))
            .description(Some(
                "A field's type: one of dowser's value types (not `all`), or a pointer.",
            ))
            .into()
    }
}

impl utoipa::ToSchema for FieldType {}

const VALUE_TYPES: [(ValueType, &str); 14] = [
    (ValueType::Int8, "int8"),
    (ValueType::Uint8, "uint8"),
    (ValueType::Int16, "int16"),
    (ValueType::Uint16, "uint16"),
    (ValueType::Int32, "int32"),
    (ValueType::Uint32, "uint32"),
    (ValueType::Int64, "int64"),
    (ValueType::Uint64, "uint64"),
    (ValueType::Float32, "float32"),
    (ValueType::Float64, "float64"),
    (ValueType::Fixed, "fixed"),
    (ValueType::Bytes, "bytes"),
    (ValueType::Utf8, "utf8"),
    (ValueType::Utf16, "utf16"),
];

/// The number types offered as other readings of a field, largest first.
const NUMBER_TYPES: [ValueType; 11] = [
    ValueType::Int64,
    ValueType::Uint64,
    ValueType::Float64,
    ValueType::Fixed,
    ValueType::Int32,
    ValueType::Uint32,
    ValueType::Float32,
    ValueType::Int16,
    ValueType::Uint16,
    ValueType::Int8,
    ValueType::Uint8,
];

impl FieldType {
    pub fn name(self) -> &'static str {
        match self {
            Self::Pointer => "pointer",
            Self::Value(t) => VALUE_TYPES
                .iter()
                .find(|(v, _)| *v == t)
                .map_or("bytes", |(_, n)| n),
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        if s == "pointer" {
            return Some(Self::Pointer);
        }
        VALUE_TYPES
            .iter()
            .find(|(_, n)| *n == s)
            .map(|(t, _)| Self::Value(*t))
    }

    /// Bytes, strings: the length is the field's own.
    pub fn variable(self) -> bool {
        matches!(self, Self::Value(t) if t.variable())
    }

    /// The size of a fixed-size type; `ptr` for a pointer.
    pub fn size(self, ptr: usize) -> usize {
        match self {
            Self::Pointer => ptr,
            Self::Value(t) => t.size(),
        }
    }
}

impl Serialize for FieldType {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.name())
    }
}

impl<'de> Deserialize<'de> for FieldType {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Self::parse(&s)
            .ok_or_else(|| serde::de::Error::custom(format!("{s:?} is not a field type")))
    }
}

/// A field a user structure fixes: where it starts, its size and type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub offset: usize,
    pub size: usize,
    pub ty: FieldType,
}

/// One field of a dissection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    pub offset: usize,
    pub size: usize,
    pub ty: FieldType,
    /// The index of the user's field it is, or None for a guess.
    pub defined: Option<usize>,
}

fn word(b: &[Option<u8>], at: usize, n: usize) -> Option<u64> {
    let mut w = [0u8; 8];
    for (x, y) in w[..n].iter_mut().zip(b.get(at..at + n)?) {
        *x = (*y)?;
    }
    Some(u64::from_le_bytes(w))
}

/// A normal float of a magnitude a game value has.
fn float_like(bits: u32) -> bool {
    let x = f32::from_bits(bits);
    x.is_normal() && (1e-4..=1e9).contains(&x.abs())
}

/// A normal double of a game value's magnitude, with few significant digits (a random
/// word read as a double has many).
fn double_like(bits: u64) -> bool {
    let x = f64::from_bits(bits);
    if !(x.is_normal() && (1e-4..=1e9).contains(&x.abs())) {
        return false;
    }
    let s = format!("{:e}", x.abs());
    let mantissa = s.split('e').next().unwrap_or("");
    mantissa.chars().filter(char::is_ascii_digit).count() <= 6
}

/// Q48.16 with a fraction in sixteenths and a magnitude of 1 to 65536: what a fixed-point
/// game value looks like. A float with a short mantissa followed by a zero word looks
/// the same, so a low half that reads as a float is left to the float test.
fn fixed_like(raw: i64) -> bool {
    raw % 4096 == 0 && (1 << 16..=1 << 32).contains(&raw.unsigned_abs()) && !float_like(raw as u32)
}

fn printable(c: u8) -> bool {
    (0x20..0x7f).contains(&c)
}

/// Text at `at`: ASCII (4 printable bytes then a NUL, or 8 printable) or UTF-16 (4
/// printable units); its type and its size, the NUL included, rounded up to 4 and
/// within `avail`.
pub fn text_at(b: &[Option<u8>], at: usize, avail: usize) -> Option<(ValueType, usize)> {
    let end = (at + avail.min(MAX_TEXT)).min(b.len());
    let fit = |n: usize| n.next_multiple_of(4).min(avail).min(MAX_TEXT);
    let ascii = (at..end)
        .take_while(|&i| b[i].is_some_and(printable))
        .count();
    let nul = |i: usize| i < end && b[i] == Some(0);
    if ascii >= 8 || (ascii >= 4 && nul(at + ascii)) {
        return Some((ValueType::Utf8, fit(ascii + usize::from(nul(at + ascii)))));
    }
    let units = (at..end.saturating_sub(1))
        .step_by(2)
        .take_while(|&i| b[i].is_some_and(printable) && b[i + 1] == Some(0))
        .count();
    if units >= 4 {
        let i = at + units * 2;
        let term = nul(i) && nul(i + 1);
        return Some((ValueType::Utf16, fit(units * 2 + if term { 2 } else { 0 })));
    }
    None
}

/// The likeliest field at `at`, ending by `limit`. `ptr` is the pointer size; `is_ptr`
/// tells whether a value points into readable memory.
fn guess(
    b: &[Option<u8>],
    at: usize,
    limit: usize,
    ptr: usize,
    is_ptr: &dyn Fn(u64) -> bool,
) -> Field {
    let avail = limit - at;
    let field = |size, ty| Field {
        offset: at,
        size,
        ty: FieldType::Value(ty),
        defined: None,
    };
    if b[at].is_none() {
        let n = b[at..limit].iter().take_while(|x| x.is_none()).count();
        return field(n, ValueType::Bytes);
    }
    let w8 = (at.is_multiple_of(8) && avail >= 8)
        .then(|| word(b, at, 8))
        .flatten();
    // Before pointers: Wine maps memory low enough that a fixed 100 (0x640000) lands in
    // it, while pointers to a page start below 4 GB are rare.
    if w8.is_some_and(|w| fixed_like(w as i64)) {
        return field(8, ValueType::Fixed);
    }
    if at.is_multiple_of(ptr)
        && avail >= ptr
        && let Some(v) = word(b, at, ptr)
        && is_ptr(v)
    {
        return Field {
            offset: at,
            size: ptr,
            ty: FieldType::Pointer,
            defined: None,
        };
    }
    if at.is_multiple_of(4)
        && let Some((ty, n)) = text_at(b, at, avail)
    {
        return field(n, ty);
    }
    if w8.is_some_and(double_like) {
        return field(8, ValueType::Float64);
    }
    if at.is_multiple_of(4)
        && avail >= 4
        && let Some(w) = word(b, at, 4)
    {
        let ty = if float_like(w as u32) {
            ValueType::Float32
        } else {
            ValueType::Int32
        };
        return field(4, ty);
    }
    if at.is_multiple_of(2) && avail >= 2 && word(b, at, 2).is_some() {
        return field(2, ValueType::Int16);
    }
    field(1, ValueType::Uint8)
}

/// Splits `b` (the bytes at the structure's start, None where unreadable) into fields:
/// `defs` (sorted, not overlapping) where they are, guesses between them.
pub fn layout(
    b: &[Option<u8>],
    ptr: usize,
    defs: &[Span],
    is_ptr: &dyn Fn(u64) -> bool,
) -> Vec<Field> {
    let len = b.len();
    let mut out = Vec::new();
    let mut at = 0;
    let mut d = 0;
    while at < len {
        // A field that starts before `at` overlaps a guess; never with checked definitions.
        while d < defs.len() && defs[d].offset < at {
            d += 1;
        }
        if let Some(s) = defs.get(d).filter(|s| s.offset == at) {
            let size = s.size.clamp(1, len - at);
            out.push(Field {
                offset: at,
                size,
                ty: s.ty,
                defined: Some(d),
            });
            at += size;
            d += 1;
            continue;
        }
        let limit = defs.get(d).map_or(len, |s| s.offset.min(len));
        let f = guess(b, at, limit, ptr, is_ptr);
        at += f.size;
        out.push(f);
    }
    out
}

/// A field's value as text, read as `ty`; None when its bytes are unreadable or too few.
pub fn text(b: &[Option<u8>], f: &Field, ty: FieldType, ptr: usize) -> Option<String> {
    let span = b.get(f.offset..f.offset + f.size)?;
    match ty {
        FieldType::Pointer => word(span, 0, ptr).map(fmt_addr),
        FieldType::Value(ValueType::Bytes) => {
            if span.iter().all(Option::is_none) {
                return None;
            }
            let mut s = String::with_capacity(span.len() * 3);
            for (i, x) in span.iter().enumerate() {
                if i > 0 {
                    s.push(' ');
                }
                match x {
                    Some(x) => {
                        let _ = write!(s, "{x:02X}");
                    }
                    None => s.push_str("??"),
                }
            }
            Some(s)
        }
        FieldType::Value(t @ (ValueType::Utf8 | ValueType::Utf16)) => {
            let unit = t.size();
            let n = span.iter().take_while(|x| x.is_some()).count() / unit * unit;
            let bytes: Vec<u8> = span[..n].iter().map(|x| x.unwrap_or(0)).collect();
            // Up to the first NUL (unit).
            let end = bytes
                .chunks(unit)
                .position(|c| c.iter().all(|&x| x == 0))
                .map_or(n, |i| i * unit);
            (n > 0).then(|| format_bytes(t, &bytes[..end]))
        }
        FieldType::Value(t) => {
            let n = t.size();
            let bytes = span
                .get(..n)?
                .iter()
                .copied()
                .collect::<Option<Vec<u8>>>()?;
            // An int read as a float is tiny: hundreds of digits written out in full.
            let x = match t {
                ValueType::Float32 => f32::from_le_bytes(bytes[..4].try_into().ok()?) as f64,
                ValueType::Float64 => f64::from_le_bytes(bytes[..8].try_into().ok()?),
                _ => 0.0,
            };
            if x != 0.0 && x.is_finite() && !(1e-6..1e15).contains(&x.abs()) {
                return Some(if t == ValueType::Float32 {
                    format!("{:e}", x as f32)
                } else {
                    format!("{x:e}")
                });
            }
            Some(format_bytes(t, &bytes))
        }
    }
}

/// The other readings of a field's bytes: every number type that fits in it (read at its
/// start), a pointer when one fits, and text when its bytes look like text.
pub fn candidates(b: &[Option<u8>], f: &Field, ptr: usize) -> Vec<(FieldType, String)> {
    let mut out = Vec::new();
    let mut push = |ty: FieldType, size: usize| {
        let g = Field {
            size: size.min(f.size),
            ..f.clone()
        };
        if let Some(t) = text(b, &g, ty, ptr) {
            out.push((ty, t));
        }
    };
    if f.size >= ptr {
        push(FieldType::Pointer, ptr);
    }
    for t in NUMBER_TYPES {
        if t.size() <= f.size {
            push(FieldType::Value(t), t.size());
        }
    }
    let avail = b.len() - f.offset;
    if let Some((t, n)) = text_at(b, f.offset, avail) {
        push(FieldType::Value(t), n.max(f.size));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(raw: &[u8]) -> Vec<Option<u8>> {
        raw.iter().map(|&x| Some(x)).collect()
    }

    fn put(b: &mut [u8], at: usize, v: &[u8]) {
        b[at..at + v.len()].copy_from_slice(v);
    }

    /// Readable memory: a module at 0x140000000, a heap at 0x2000_0000.
    fn is_ptr(v: u64) -> bool {
        (0x1_4000_0000..0x1_4100_0000).contains(&v) || (0x2000_0000..0x2100_0000).contains(&v)
    }

    fn types(fields: &[Field]) -> Vec<(usize, &'static str)> {
        fields.iter().map(|f| (f.offset, f.ty.name())).collect()
    }

    #[test]
    fn guesses_a_record() {
        let mut r = vec![0u8; 0x48];
        put(&mut r, 0x00, &0x1_4000_1234u64.to_le_bytes()); // into the module
        put(&mut r, 0x08, &0x2000_0040u64.to_le_bytes()); // into the heap
        put(&mut r, 0x10, &100.5f32.to_le_bytes());
        put(&mut r, 0x14, &7i32.to_le_bytes());
        put(&mut r, 0x18, &(100i64 << 16).to_le_bytes()); // fixed 100
        put(&mut r, 0x20, &1234.5f64.to_le_bytes());
        put(&mut r, 0x28, b"Hero\0");
        // UTF-16 "Lady" + NUL
        put(&mut r, 0x30, &[b'L', 0, b'a', 0, b'd', 0, b'y', 0, 0, 0]);
        // 0x3c..0x40 zero, 0x40 a pointer that leads nowhere
        put(&mut r, 0x40, &0x7777_0000_0000u64.to_le_bytes());
        let b = bytes(&r);
        let f = layout(&b, 8, &[], &is_ptr);
        assert_eq!(
            types(&f),
            [
                (0x00, "pointer"),
                (0x08, "pointer"),
                (0x10, "float32"),
                (0x14, "int32"),
                (0x18, "fixed"),
                (0x20, "float64"),
                (0x28, "utf8"),
                (0x30, "utf16"),
                (0x3c, "int32"),
                (0x40, "int32"),
                (0x44, "int32"),
            ]
        );
        assert_eq!(f[6].size, 8, "Hero and its NUL, rounded to 4");
        assert_eq!(f[7].size, 12);
        let t = |i: usize| text(&b, &f[i], f[i].ty, 8).unwrap();
        assert_eq!(t(0), "0x140001234");
        assert_eq!(t(2), "100.5");
        assert_eq!(t(4), "100");
        assert_eq!(t(5), "1234.5");
        assert_eq!(t(6), "Hero");
        assert_eq!(t(7), "Lady");
        assert_eq!(t(8), "0");
    }

    #[test]
    fn zeros_and_holes() {
        let mut b = bytes(&[0u8; 16]);
        for x in &mut b[8..] {
            *x = None;
        }
        let f = layout(&b, 8, &[], &is_ptr);
        assert_eq!(types(&f), [(0, "int32"), (4, "int32"), (8, "bytes")]);
        assert_eq!(f[2].size, 8);
        assert_eq!(text(&b, &f[0], f[0].ty, 8).as_deref(), Some("0"));
        assert_eq!(text(&b, &f[2], f[2].ty, 8), None);
        assert_eq!(text(&b, &f[2], FieldType::Value(ValueType::Int32), 8), None);
    }

    #[test]
    fn floats_ints_and_not_quite() {
        // A small int is a denormal float; -1 is NaN; 1.0f is a float.
        let mut r = vec![0u8; 12];
        put(&mut r, 0, &250i32.to_le_bytes());
        put(&mut r, 4, &(-1i32).to_le_bytes());
        put(&mut r, 8, &1f32.to_le_bytes());
        let f = layout(&bytes(&r), 8, &[], &is_ptr);
        assert_eq!(types(&f), [(0, "int32"), (4, "int32"), (8, "float32")]);
        // A double of many digits is not taken for one.
        assert!(!double_like(std::f64::consts::PI.to_bits()));
        assert!(double_like(0.25f64.to_bits()));
        assert!(!fixed_like(65536 + 1));
        assert!(fixed_like(-(3 << 16)));
        assert!(!fixed_like(4096), "below 1");
        // A tiny float reads in exponent form, not as hundreds of zeros.
        let b = bytes(&r);
        assert_eq!(
            text(&b, &f[0], FieldType::Value(ValueType::Float32), 8).as_deref(),
            Some("3.5e-43")
        );
        // Fixed 100 wins over a pointer into memory mapped that low.
        let w = bytes(&(100i64 << 16).to_le_bytes());
        let f = layout(&w, 8, &[], &|_| true);
        assert_eq!(types(&f), [(0, "fixed")]);
        assert!(
            !fixed_like(100.5f32.to_bits() as i64),
            "a float and a zero word"
        );
    }

    #[test]
    fn defined_fields_and_guesses_between() {
        let mut r = vec![0u8; 0x20];
        put(&mut r, 0x00, &0x2000_0040u64.to_le_bytes());
        put(&mut r, 0x0a, &500i16.to_le_bytes());
        put(&mut r, 0x10, &2.5f32.to_le_bytes());
        let b = bytes(&r);
        let defs = [
            Span {
                offset: 0x0a,
                size: 2,
                ty: FieldType::Value(ValueType::Int16),
            },
            Span {
                offset: 0x10,
                size: 8,
                ty: FieldType::Value(ValueType::Int64),
            },
        ];
        let f = layout(&b, 8, &defs, &is_ptr);
        assert_eq!(
            types(&f),
            [
                (0x00, "pointer"),
                (0x08, "int16"),
                (0x0a, "int16"),
                (0x0c, "int32"),
                (0x10, "int64"),
                (0x18, "int32"),
                (0x1c, "int32"),
            ]
        );
        assert_eq!(f[2].defined, Some(0));
        assert_eq!(f[4].defined, Some(1));
        assert_eq!(f[1].defined, None);
        assert_eq!(text(&b, &f[2], f[2].ty, 8).as_deref(), Some("500"));
    }

    #[test]
    fn four_byte_pointers() {
        let mut r = vec![0u8; 8];
        put(&mut r, 0, &0x2000_0010u32.to_le_bytes());
        put(&mut r, 4, &3i32.to_le_bytes());
        let b = bytes(&r);
        let f = layout(&b, 4, &[], &is_ptr);
        assert_eq!(types(&f), [(0, "pointer"), (4, "int32")]);
        assert_eq!(text(&b, &f[0], f[0].ty, 4).as_deref(), Some("0x20000010"));
    }

    #[test]
    fn other_readings() {
        let mut r = vec![0u8; 8];
        put(&mut r, 0, &(100i64 << 16).to_le_bytes());
        let b = bytes(&r);
        let f = layout(&b, 8, &[], &is_ptr);
        let c = candidates(&b, &f[0], 8);
        let get = |n: &str| {
            c.iter()
                .find(|(t, _)| t.name() == n)
                .map(|(_, s)| s.as_str())
        };
        assert_eq!(get("fixed"), Some("100"));
        assert_eq!(get("int64"), Some("6553600"));
        assert_eq!(get("int32"), Some("6553600"));
        assert_eq!(get("pointer"), Some("0x640000"));
        assert_eq!(get("utf8"), None);
        let t = bytes(b"Name\0\0\0\0");
        let f = layout(&t, 8, &[], &is_ptr);
        let c = candidates(&t, &f[0], 8);
        assert!(c.iter().any(|(t, s)| t.name() == "utf8" && s == "Name"));
    }

    #[test]
    fn type_names_round_trip() {
        for n in ["pointer", "int8", "fixed", "utf16", "bytes"] {
            assert_eq!(FieldType::parse(n).unwrap().name(), n);
        }
        assert_eq!(FieldType::parse("all"), None);
        assert_eq!(FieldType::parse("Int32"), None);
    }
}
