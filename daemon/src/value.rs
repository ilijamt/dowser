//! Value types, parsing and formatting, and the comparisons the scanner uses.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ValueType {
    Int8,
    Uint8,
    Int16,
    Uint16,
    Int32,
    Uint32,
    Int64,
    Uint64,
    Float32,
    Float64,
    /// Array of bytes, typed as hex with `??` wildcards: `12 ?? ab`.
    Bytes,
    /// Text, matched as its UTF-8 bytes.
    Utf8,
    /// Text, matched as its UTF-16LE code units (Windows' wide strings).
    Utf16,
    /// Every type in `scan::ALL_TYPES` at once; results carry their own type.
    All,
}

impl ValueType {
    /// Size of a numeric value; 1 (the scan step) for the variable-length types.
    pub fn size(self) -> usize {
        match self {
            Self::Int8 | Self::Uint8 | Self::Bytes | Self::Utf8 => 1,
            Self::Int16 | Self::Uint16 | Self::Utf16 => 2,
            Self::Int32 | Self::Uint32 | Self::Float32 => 4,
            // All: the largest, so an aligned range start suits every type.
            Self::Int64 | Self::Uint64 | Self::Float64 | Self::All => 8,
        }
    }

    /// Bytes arrays and strings: the length comes from the value, not the type.
    pub fn variable(self) -> bool {
        matches!(self, Self::Bytes | Self::Utf8 | Self::Utf16)
    }
}

/// A byte pattern; `mask` is 0xff where the byte must match and 0 for a wildcard.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pattern {
    pub bytes: Vec<u8>,
    pub mask: Vec<u8>,
    /// Case-insensitive for ASCII letters, in code units of this many bytes (0: off).
    pub fold: usize,
}

/// ASCII lower case of a 1- or 2-byte little-endian code unit; others unchanged.
fn lower(unit: &[u8]) -> u16 {
    let u = match unit {
        [a] => *a as u16,
        [a, b] => u16::from_le_bytes([*a, *b]),
        _ => unreachable!(),
    };
    if (b'A' as u16..=b'Z' as u16).contains(&u) {
        u + 32
    } else {
        u
    }
}

impl Pattern {
    pub fn matches(&self, b: &[u8]) -> bool {
        if b.len() < self.bytes.len() {
            return false;
        }
        if self.fold > 0 {
            // Text patterns have no wildcards.
            let n = self.fold;
            return self
                .bytes
                .chunks(n)
                .zip(b.chunks(n))
                .all(|(p, x)| lower(p) == lower(x));
        }
        self.bytes
            .iter()
            .zip(&self.mask)
            .zip(b)
            .all(|((p, m), x)| x & m == *p)
    }

    /// Makes a UTF-8 or UTF-16 pattern ignore ASCII case. Non-ASCII letters still match
    /// only as typed.
    pub fn ignore_case(mut self, ty: ValueType) -> Self {
        self.fold = match ty {
            ValueType::Utf8 => 1,
            ValueType::Utf16 => 2,
            _ => 0,
        };
        self
    }

    /// Start and end of the longest run without wildcards.
    pub fn longest_literal(&self) -> (usize, usize) {
        let (mut best, mut start) = ((0, 0), 0);
        for (i, &m) in self.mask.iter().chain([&0]).enumerate() {
            if m == 0 {
                if i - start > best.1 - best.0 {
                    best = (start, i);
                }
                start = i + 1;
            }
        }
        best
    }
}

/// Parses a value of a variable-length type into the bytes it searches for.
pub fn parse_pattern(ty: ValueType, s: &str) -> Result<Pattern, String> {
    let bytes = match ty {
        ValueType::Bytes => {
            let mut p = Pattern::default();
            for tok in hex_tokens(s)? {
                match tok {
                    Some(b) => {
                        p.bytes.push(b);
                        p.mask.push(0xff);
                    }
                    None => {
                        p.bytes.push(0);
                        p.mask.push(0);
                    }
                }
            }
            if p.mask.iter().all(|&m| m == 0) {
                return Err("a byte array needs at least one byte that is not a wildcard".into());
            }
            return Ok(p);
        }
        ValueType::Utf8 => s.as_bytes().to_vec(),
        ValueType::Utf16 => s.encode_utf16().flat_map(u16::to_le_bytes).collect(),
        _ => return Err("not a byte array or string type".into()),
    };
    if bytes.is_empty() {
        return Err("the text is empty".into());
    }
    let mask = vec![0xff; bytes.len()];
    Ok(Pattern {
        bytes,
        mask,
        fold: 0,
    })
}

/// Hex bytes separated by spaces, or written together (`12ab`); `??` or `*` is a wildcard.
fn hex_tokens(s: &str) -> Result<Vec<Option<u8>>, String> {
    let mut out = Vec::new();
    for word in s.split_whitespace() {
        let word = word.strip_prefix("0x").unwrap_or(word);
        if word == "*" || word == "?" {
            out.push(None);
            continue;
        }
        if word.len() % 2 != 0 {
            return Err(format!("{word:?}: give each byte as two hex digits"));
        }
        for pair in word.as_bytes().chunks(2) {
            let pair = std::str::from_utf8(pair).unwrap_or("");
            if pair == "??" {
                out.push(None);
            } else {
                let b = u8::from_str_radix(pair, 16)
                    .map_err(|_| format!("{pair:?} is not a hex byte"))?;
                out.push(Some(b));
            }
        }
    }
    if out.is_empty() {
        return Err("a byte array needs at least one byte".into());
    }
    if out.len() > MAX_PATTERN {
        return Err(format!("at most {MAX_PATTERN} bytes"));
    }
    Ok(out)
}

/// Longest byte array or string a scan accepts.
pub const MAX_PATTERN: usize = 4096;

/// Runs `$body` with `$T` bound to the Rust type for a `ValueType`.
#[macro_export]
macro_rules! with_type {
    ($ty:expr, $T:ident => $body:expr) => {
        match $ty {
            $crate::value::ValueType::Int8 => {
                type $T = i8;
                $body
            }
            $crate::value::ValueType::Uint8 => {
                type $T = u8;
                $body
            }
            $crate::value::ValueType::Int16 => {
                type $T = i16;
                $body
            }
            $crate::value::ValueType::Uint16 => {
                type $T = u16;
                $body
            }
            $crate::value::ValueType::Int32 => {
                type $T = i32;
                $body
            }
            $crate::value::ValueType::Uint32 => {
                type $T = u32;
                $body
            }
            $crate::value::ValueType::Int64 => {
                type $T = i64;
                $body
            }
            $crate::value::ValueType::Uint64 => {
                type $T = u64;
                $body
            }
            $crate::value::ValueType::Float32 => {
                type $T = f32;
                $body
            }
            $crate::value::ValueType::Float64 => {
                type $T = f64;
                $body
            }
            $crate::value::ValueType::Bytes
            | $crate::value::ValueType::Utf8
            | $crate::value::ValueType::Utf16
            | $crate::value::ValueType::All => {
                unreachable!("not a numeric type")
            }
        }
    };
}

/// How a typed float matches (Cheat Engine's rounding options). With `1.5`:
/// rounded 1.45..=1.55, extreme 1.4..1.6, truncated 1.5..1.6.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Rounding {
    #[default]
    Rounded,
    Extreme,
    Truncated,
}

pub trait Num: Copy + PartialOrd + Send + Sync + 'static {
    const SIZE: usize;
    /// Little-endian value from the first `SIZE` bytes of `b`.
    fn load(b: &[u8]) -> Self;
    fn store(self, out: &mut [u8]);
    /// Bitwise equality, so NaN and -0 compare predictably.
    fn same(self, o: Self) -> bool;
    /// Wrapping subtraction for integers, plain for floats.
    fn sub(self, o: Self) -> Self;
    /// The inclusive range of values that count as `v` typed with tolerance `t`:
    /// `(v, v)` for integers.
    fn band(v: Self, t: Self, r: Rounding) -> (Self, Self);
    /// The value and its tolerance.
    fn parse(s: &str) -> Result<(Self, Self), String>;
    fn format(self) -> String;
}

/// Parses decimal or `0x` hex with an optional sign.
fn parse_int(s: &str) -> Result<i128, String> {
    let t = s.trim();
    let (neg, digits) = split_sign(t);
    let hex = strip_0x(digits);
    // from_str_radix and parse accept a sign of their own: "--5", "0x-10".
    let parsed = if hex.starts_with(['+', '-']) {
        Err(())
    } else if hex.len() < digits.len() {
        i128::from_str_radix(hex, 16).map_err(drop)
    } else {
        digits.parse::<i128>().map_err(drop)
    };
    let v = parsed.map_err(|_| format!("{t:?} is not an integer"))?;
    Ok(if neg { -v } else { v })
}

/// The `Num` items that only move bytes and format, the same for every type.
macro_rules! num_bytes {
    ($t:ty) => {
        const SIZE: usize = std::mem::size_of::<$t>();
        #[inline(always)]
        fn load(b: &[u8]) -> Self {
            <$t>::from_le_bytes(b[..Self::SIZE].try_into().unwrap())
        }
        fn store(self, out: &mut [u8]) {
            out[..Self::SIZE].copy_from_slice(&self.to_le_bytes());
        }
        fn format(self) -> String {
            self.to_string()
        }
    };
}

macro_rules! int_num {
    ($($t:ty),*) => {$(
        impl Num for $t {
            num_bytes!($t);
            #[inline(always)]
            fn same(self, o: Self) -> bool { self == o }
            #[inline(always)]
            fn sub(self, o: Self) -> Self { self.wrapping_sub(o) }
            fn band(v: Self, _t: Self, _r: Rounding) -> (Self, Self) { (v, v) }
            fn parse(s: &str) -> Result<(Self, Self), String> {
                let v = parse_int(s)?;
                let v = <$t>::try_from(v).map_err(|_| {
                    format!("{v} is out of range for {} ({}..={})", stringify!($t), <$t>::MIN, <$t>::MAX)
                })?;
                Ok((v, 0))
            }
        }
    )*};
}
int_num!(i8, u8, i16, u16, i32, u32, i64, u64);

/// Digits after the decimal point the user typed, adjusted for an exponent: `1.5` → 1,
/// `100` → 0, `1.25e-3` → 5. Never negative.
fn decimals(s: &str) -> i32 {
    let s = s.trim();
    let (mantissa, exp) = match s.find(['e', 'E']) {
        Some(i) => (&s[..i], s[i + 1..].parse::<i32>().unwrap_or(0)),
        None => (s, 0),
    };
    let frac = mantissa.split_once('.').map_or(0, |(_, f)| f.len() as i32);
    (frac - exp).max(0)
}

macro_rules! float_num {
    ($($t:ty),*) => {$(
        impl Num for $t {
            num_bytes!($t);
            #[inline(always)]
            fn same(self, o: Self) -> bool { self.to_bits() == o.to_bits() }
            #[inline(always)]
            fn sub(self, o: Self) -> Self { self - o }
            fn band(v: Self, t: Self, r: Rounding) -> (Self, Self) {
                // t is half a unit of the last typed digit; `unit` is a whole one.
                // next_up/next_down turn the open ends into inclusive bounds.
                let unit = 2.0 * t;
                match r {
                    Rounding::Rounded => (v - t, v + t),
                    Rounding::Extreme => ((v - unit).next_up(), (v + unit).next_down()),
                    // Truncation goes towards zero: 1.5 covers [1.5, 1.6), -1.5 (-1.6, -1.5].
                    Rounding::Truncated if v < 0.0 => ((v - unit).next_up(), v),
                    Rounding::Truncated => (v, (v + unit).next_down()),
                }
            }
            fn parse(s: &str) -> Result<(Self, Self), String> {
                let t = s.trim();
                let v: $t = t.parse().map_err(|_| format!("{t:?} is not a number"))?;
                if !v.is_finite() {
                    return Err(format!("{t:?} is out of range for {}", stringify!($t)));
                }
                let tol = 0.5 * (10.0 as $t).powi(-decimals(t));
                Ok((v, tol))
            }
        }
    )*};
}
float_num!(f32, f64);

/// `s` without a leading `0x` or `0X`.
pub fn strip_0x(s: &str) -> &str {
    s.strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s)
}

/// Whether `s` starts with `0x` or `0X`.
pub fn has_0x(s: &str) -> bool {
    strip_0x(s).len() < s.len()
}

/// An optional leading `-` or `+`: whether it was `-`, and the rest.
pub fn split_sign(s: &str) -> (bool, &str) {
    match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    }
}

/// A hex number with an optional `0x` prefix.
pub fn parse_hex(s: &str) -> Result<u64, String> {
    let t = s.trim();
    u64::from_str_radix(strip_0x(t), 16).map_err(|_| format!("{t:?} is not a hex address"))
}

/// An address as the API takes it: hex with a required `0x`, so a decimal number is
/// never misread.
pub fn parse_addr(s: &str) -> Result<u64, String> {
    let t = s.trim();
    let bad = || format!("{t:?} is not a hex address like 0x7f12ab");
    if !has_0x(t) {
        return Err(bad());
    }
    parse_hex(t).map_err(|_| bad())
}

pub fn fmt_addr(a: u64) -> String {
    format!("0x{a:x}")
}

/// A signed offset: `0x10`, `-0x8`.
pub fn fmt_offset(o: i64) -> String {
    if o < 0 {
        format!("-0x{:x}", o.unsigned_abs())
    } else {
        format!("0x{o:x}")
    }
}

/// Parses `s` as `ty` and returns the bytes to write (little-endian for numbers).
pub fn parse_bytes(ty: ValueType, s: &str) -> Result<Vec<u8>, String> {
    if ty == ValueType::All {
        return Err("give a concrete type, not all".into());
    }
    if ty.variable() {
        let p = parse_pattern(ty, s)?;
        if p.mask.contains(&0) {
            return Err("wildcards cannot be written".into());
        }
        return Ok(p.bytes);
    }
    with_type!(ty, T => {
        let (v, _) = T::parse(s)?;
        let mut out = vec![0; T::SIZE];
        v.store(&mut out);
        Ok(out)
    })
}

/// Formats a value: the first `ty.size()` bytes of `b` for numbers, all of `b` otherwise.
pub fn format_bytes(ty: ValueType, b: &[u8]) -> String {
    match ty {
        ValueType::Bytes => b
            .iter()
            .map(|x| format!("{x:02X}"))
            .collect::<Vec<_>>()
            .join(" "),
        ValueType::Utf8 => String::from_utf8_lossy(b).into_owned(),
        ValueType::Utf16 => {
            let units = b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c));
            char::decode_utf16(units)
                .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
                .collect()
        }
        _ => with_type!(ty, T => T::load(b).format()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ints_parse_with_prefix_and_range() {
        assert_eq!(i32::parse("0x10"), Ok((16, 0)));
        assert_eq!(i32::parse(" -42 "), Ok((-42, 0)));
        assert_eq!(u8::parse("255"), Ok((255, 0)));
        assert!(u8::parse("256").unwrap_err().contains("out of range"));
        assert!(u32::parse("-1").unwrap_err().contains("out of range"));
        assert!(i32::parse("1.5").unwrap_err().contains("not an integer"));
        assert_eq!(u64::parse("0xffffffffffffffff"), Ok((u64::MAX, 0)));
        assert!(i32::parse("--5").unwrap_err().contains("not an integer"));
        assert!(i32::parse("0x-10").unwrap_err().contains("not an integer"));
        assert!(i32::parse("+-5").unwrap_err().contains("not an integer"));
    }

    #[test]
    fn float_tolerance_follows_typed_precision() {
        assert_eq!(f64::parse("1.5"), Ok((1.5, 0.05)));
        assert_eq!(f64::parse("100"), Ok((100.0, 0.5)));
        let (v, t) = f64::parse("1.25e-3").unwrap();
        assert_eq!(v, 0.00125);
        assert!((t - 0.000005).abs() < 1e-12);
        assert_eq!(f64::parse("1e5"), Ok((100000.0, 0.5)));
        assert!(f32::parse("1e40").is_err());
        assert!(f32::parse("nan").is_err());
        assert_eq!(f64::band(100.0, 0.5, Rounding::Rounded), (99.5, 100.5));
    }

    #[test]
    fn float_rounding_modes() {
        let has = |v: f32, r: Rounding, x: f32| {
            let (lo, hi) = f32::band(v, 0.05, r);
            lo <= x && x <= hi
        };
        assert!(has(1.5, Rounding::Rounded, 1.46) && !has(1.5, Rounding::Rounded, 1.56));
        assert!(has(1.5, Rounding::Extreme, 1.41) && has(1.5, Rounding::Extreme, 1.59));
        assert!(!has(1.5, Rounding::Extreme, 1.6) && !has(1.5, Rounding::Extreme, 1.4));
        assert!(has(1.5, Rounding::Truncated, 1.59) && !has(1.5, Rounding::Truncated, 1.49));
        assert!(!has(1.5, Rounding::Truncated, 1.6));
        assert!(has(-1.5, Rounding::Truncated, -1.59) && !has(-1.5, Rounding::Truncated, -1.49));
        assert_eq!(i32::band(7, 0, Rounding::Extreme), (7, 7));
    }

    #[test]
    fn byte_patterns_and_strings() {
        let p = parse_pattern(ValueType::Bytes, "12 ?? ab 0xCD").unwrap();
        assert_eq!(p.bytes, vec![0x12, 0, 0xab, 0xcd]);
        assert_eq!(p.mask, vec![0xff, 0, 0xff, 0xff]);
        assert_eq!(p.longest_literal(), (2, 4));
        assert!(p.matches(&[0x12, 0x99, 0xab, 0xcd, 0]) && !p.matches(&[0x12, 0, 0xab]));
        assert_eq!(
            parse_pattern(ValueType::Bytes, "12ab??").unwrap().bytes,
            vec![0x12, 0xab, 0]
        );
        assert!(parse_pattern(ValueType::Bytes, "?? *").is_err());
        assert!(parse_pattern(ValueType::Bytes, "123").is_err());
        assert!(parse_pattern(ValueType::Bytes, "zz").is_err());
        assert!(parse_pattern(ValueType::Utf8, "").is_err());
        assert_eq!(
            parse_bytes(ValueType::Utf16, "Hi").unwrap(),
            vec![b'H', 0, b'i', 0]
        );
        assert!(parse_bytes(ValueType::Bytes, "12 ??").is_err());
        assert_eq!(format_bytes(ValueType::Bytes, &[0x0a, 0xff]), "0A FF");
        let p = parse_pattern(ValueType::Utf16, "Hi!")
            .unwrap()
            .ignore_case(ValueType::Utf16);
        let w = |s: &str| {
            s.encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>()
        };
        assert!(p.matches(&w("hI!")) && !p.matches(&w("hI?")));
        // 0x4148 is not 'H' with a high byte: units compare whole.
        assert!(!p.matches(&[0x48, 0x41, b'i', 0, b'!', 0]));
        let p = parse_pattern(ValueType::Utf8, "abc")
            .unwrap()
            .ignore_case(ValueType::Utf8);
        assert!(p.matches(b"ABC") && !p.matches(b"ABD"));
        assert_eq!(format_bytes(ValueType::Utf16, &[b'H', 0, b'i', 0]), "Hi");
        assert_eq!(format_bytes(ValueType::Utf8, "héllo".as_bytes()), "héllo");
    }

    #[test]
    fn floats_compare_bitwise_and_format_shortest() {
        assert!(f32::NAN.same(f32::NAN));
        assert!(!0.0f32.same(-0.0));
        assert_eq!(0.1f32.format(), "0.1");
        assert_eq!(
            format_bytes(ValueType::Float32, &87.5f32.to_le_bytes()),
            "87.5"
        );
        assert_eq!(
            parse_bytes(ValueType::Int16, "-2").unwrap(),
            vec![0xfe, 0xff]
        );
    }

    #[test]
    fn wrapping_sub() {
        assert_eq!(2u8.sub(250), 8);
        assert_eq!(i8::MIN.sub(1), i8::MAX);
    }
}
