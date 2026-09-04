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
}

impl ValueType {
    pub fn size(self) -> usize {
        match self {
            Self::Int8 | Self::Uint8 => 1,
            Self::Int16 | Self::Uint16 => 2,
            Self::Int32 | Self::Uint32 | Self::Float32 => 4,
            Self::Int64 | Self::Uint64 | Self::Float64 => 8,
        }
    }
}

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
        }
    };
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
    /// `|self - v| <= t` for floats, `self == v` for integers (t is 0).
    fn near(self, v: Self, t: Self) -> bool;
    fn above(self, v: Self, t: Self) -> bool;
    fn below(self, v: Self, t: Self) -> bool;
    fn within(self, lo: Self, hi: Self, t: Self) -> bool;
    /// The value and its tolerance.
    fn parse(s: &str) -> Result<(Self, Self), String>;
    fn format(self) -> String;
}

/// Parses decimal or `0x` hex with an optional sign.
fn parse_int(s: &str) -> Result<i128, String> {
    let t = s.trim();
    let (neg, digits) = match t.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    let parsed = match digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
    {
        Some(hex) => i128::from_str_radix(hex, 16),
        None => digits.parse::<i128>(),
    };
    let v = parsed.map_err(|_| format!("{t:?} is not an integer"))?;
    Ok(if neg { -v } else { v })
}

macro_rules! int_num {
    ($($t:ty),*) => {$(
        impl Num for $t {
            const SIZE: usize = std::mem::size_of::<$t>();
            #[inline(always)]
            fn load(b: &[u8]) -> Self {
                <$t>::from_le_bytes(b[..Self::SIZE].try_into().unwrap())
            }
            fn store(self, out: &mut [u8]) {
                out[..Self::SIZE].copy_from_slice(&self.to_le_bytes());
            }
            #[inline(always)]
            fn same(self, o: Self) -> bool { self == o }
            #[inline(always)]
            fn sub(self, o: Self) -> Self { self.wrapping_sub(o) }
            #[inline(always)]
            fn near(self, v: Self, _t: Self) -> bool { self == v }
            #[inline(always)]
            fn above(self, v: Self, _t: Self) -> bool { self > v }
            #[inline(always)]
            fn below(self, v: Self, _t: Self) -> bool { self < v }
            #[inline(always)]
            fn within(self, lo: Self, hi: Self, _t: Self) -> bool { lo <= self && self <= hi }
            fn parse(s: &str) -> Result<(Self, Self), String> {
                let v = parse_int(s)?;
                let v = <$t>::try_from(v).map_err(|_| {
                    format!("{v} is out of range for {} ({}..={})", stringify!($t), <$t>::MIN, <$t>::MAX)
                })?;
                Ok((v, 0))
            }
            fn format(self) -> String { self.to_string() }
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
            const SIZE: usize = std::mem::size_of::<$t>();
            #[inline(always)]
            fn load(b: &[u8]) -> Self {
                <$t>::from_le_bytes(b[..Self::SIZE].try_into().unwrap())
            }
            fn store(self, out: &mut [u8]) {
                out[..Self::SIZE].copy_from_slice(&self.to_le_bytes());
            }
            #[inline(always)]
            fn same(self, o: Self) -> bool { self.to_bits() == o.to_bits() }
            #[inline(always)]
            fn sub(self, o: Self) -> Self { self - o }
            #[inline(always)]
            fn near(self, v: Self, t: Self) -> bool { (self - v).abs() <= t }
            #[inline(always)]
            fn above(self, v: Self, t: Self) -> bool { self > v + t }
            #[inline(always)]
            fn below(self, v: Self, t: Self) -> bool { self < v - t }
            #[inline(always)]
            fn within(self, lo: Self, hi: Self, t: Self) -> bool { lo - t <= self && self <= hi + t }
            fn parse(s: &str) -> Result<(Self, Self), String> {
                let t = s.trim();
                let v: $t = t.parse().map_err(|_| format!("{t:?} is not a number"))?;
                if !v.is_finite() {
                    return Err(format!("{t:?} is out of range for {}", stringify!($t)));
                }
                let tol = 0.5 * (10.0 as $t).powi(-decimals(t));
                Ok((v, tol))
            }
            fn format(self) -> String { self.to_string() }
        }
    )*};
}
float_num!(f32, f64);

/// Parses `s` as `ty` and returns its little-endian bytes.
pub fn parse_bytes(ty: ValueType, s: &str) -> Result<Vec<u8>, String> {
    with_type!(ty, T => {
        let (v, _) = T::parse(s)?;
        let mut out = vec![0; T::SIZE];
        v.store(&mut out);
        Ok(out)
    })
}

/// Formats the first `ty.size()` bytes of `b`.
pub fn format_bytes(ty: ValueType, b: &[u8]) -> String {
    with_type!(ty, T => T::load(b).format())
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
        assert!(100.4f64.near(100.0, 0.5) && !100.6f64.near(100.0, 0.5));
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
