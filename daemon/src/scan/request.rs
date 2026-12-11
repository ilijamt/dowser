//! What a scan asks for: ops, requests, and their validation.

use serde::{Deserialize, Serialize};

use super::{Results, ScanSet, step};
use crate::maps::RegionFilter;
use crate::value::{Num, Pattern, Rounding, ValueType, parse_hex, parse_pattern, strip_0x};
use crate::with_type;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    Eq,
    Ne,
    Gt,
    Lt,
    Range,
    Any,
    Changed,
    Unchanged,
    Increased,
    Decreased,
    IncreasedBy,
    DecreasedBy,
}

impl Op {
    /// Compares with the previous scan, so it cannot be a first scan.
    pub fn relative(self) -> bool {
        matches!(
            self,
            Op::Changed
                | Op::Unchanged
                | Op::Increased
                | Op::Decreased
                | Op::IncreasedBy
                | Op::DecreasedBy
        )
    }

    pub(super) fn needs_value(self) -> bool {
        matches!(
            self,
            Op::Eq | Op::Ne | Op::Gt | Op::Lt | Op::Range | Op::IncreasedBy | Op::DecreasedBy
        )
    }
}

#[derive(Clone, Debug, Deserialize, utoipa::ToSchema)]
pub struct Request {
    #[serde(rename = "type")]
    pub ty: ValueType,
    pub op: Op,
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub value2: String,
    #[serde(default = "yes")]
    pub aligned: bool,
    /// Stop the target (SIGSTOP) for the duration of the scan.
    #[serde(default)]
    pub pause: bool,
    /// How a typed float matches; ignored for integers.
    #[serde(default)]
    pub rounding: Rounding,
    /// Strings: false matches ASCII letters in either case.
    #[serde(default = "yes", rename = "caseSensitive")]
    pub case_sensitive: bool,
    /// Inverts a value search (Cheat Engine's "Not").
    #[serde(default)]
    pub not: bool,
    /// Relative searches compare with the first scan instead of the previous one.
    #[serde(default, rename = "compareFirst")]
    pub compare_first: bool,
    /// Relative searches compare with this saved scan instead of the previous one.
    #[serde(default, rename = "compareTo")]
    pub compare_to: Option<String>,
    /// First scan only: which regions to read.
    #[serde(default)]
    pub regions: RegionFilter,
    /// First scan only: keep addresses that are a multiple of this (hex).
    #[serde(default)]
    pub alignment: Option<String>,
    /// First scan only: keep addresses that end in these hex digits.
    #[serde(default, rename = "lastDigits")]
    pub last_digits: Option<String>,
    /// First scan only: limit to addresses in [start, end), hex.
    #[serde(default)]
    pub start: Option<String>,
    #[serde(default)]
    pub end: Option<String>,
}

pub(super) fn yes() -> bool {
    true
}

/// What the API gives for fields left out: an exact int32 search, aligned and case
/// sensitive.
impl Default for Request {
    fn default() -> Self {
        Self {
            ty: ValueType::Int32,
            op: Op::Eq,
            value: String::new(),
            value2: String::new(),
            aligned: true,
            pause: false,
            rounding: Rounding::default(),
            case_sensitive: true,
            not: false,
            compare_first: false,
            compare_to: None,
            regions: RegionFilter::default(),
            alignment: None,
            last_digits: None,
            start: None,
            end: None,
        }
    }
}

impl Request {
    /// Whether a next scan with `other` filters as this one does (pausing aside).
    pub(super) fn same_search(&self, other: &Request) -> bool {
        self.ty == other.ty
            && self.op == other.op
            && self.value == other.value
            && self.value2 == other.value2
            && self.rounding == other.rounding
            && self.case_sensitive == other.case_sensitive
            && self.not == other.not
            && self.compare_first == other.compare_first
            && self.compare_to == other.compare_to
    }

    pub(super) fn pattern(&self) -> Result<Pattern, String> {
        let p = parse_pattern(self.ty, &self.value)?;
        Ok(if self.case_sensitive {
            p
        } else {
            p.ignore_case(self.ty)
        })
    }

    /// Bytes per value; for byte arrays and strings, the length of the typed value.
    pub(super) fn size(&self) -> Result<usize, String> {
        if self.ty.variable() {
            Ok(self.pattern()?.bytes.len())
        } else {
            Ok(self.ty.size())
        }
    }

    /// Cheat Engine's alignment / last-digits option as `addr % m == r`.
    pub(super) fn address_rule(&self) -> Result<Option<(u64, u64)>, String> {
        fn opt(s: &Option<String>) -> Option<&str> {
            s.as_deref().map(str::trim).filter(|v| !v.is_empty())
        }
        let rule = match (opt(&self.alignment), opt(&self.last_digits)) {
            (Some(_), Some(_)) => return Err("use either alignment or last digits".into()),
            (Some(a), None) => match parse_hex(a)? {
                0 => return Err("the alignment must be at least 1".into()),
                m => (m, 0),
            },
            (None, Some(d)) => {
                let digits = strip_0x(d);
                if digits.is_empty()
                    || digits.len() > 8
                    || !digits.bytes().all(|b| b.is_ascii_hexdigit())
                {
                    return Err("last digits: give 1 to 8 hex digits".into());
                }
                let r = parse_hex(digits)?;
                if !r.is_multiple_of(step(self.ty, self.aligned) as u64) {
                    return Err(
                        "with Aligned on, the last digits must be a multiple of the type size"
                            .into(),
                    );
                }
                (16u64.pow(digits.len() as u32), r)
            }
            (None, None) => return Ok(None),
        };
        Ok(Some(rule))
    }

    /// The address range of a first scan; the start is rounded up to the step.
    pub(super) fn range(&self) -> Result<(u64, u64), String> {
        let opt = |s: &Option<String>| match s.as_deref().map(str::trim) {
            None | Some("") => Ok(None),
            Some(v) => parse_hex(v).map(Some),
        };
        let start = opt(&self.start)?.unwrap_or(0);
        let end = opt(&self.end)?.unwrap_or(u64::MAX);
        if start >= end {
            return Err("the start address must be below the stop address".into());
        }
        Ok((
            start.next_multiple_of(step(self.ty, self.aligned) as u64),
            end,
        ))
    }
}

pub(super) struct Query<T> {
    pub(super) op: Op,
    pub(super) not: bool,
    /// Inclusive bounds a value has to fall in to count as the typed value (or range).
    pub(super) lo: T,
    pub(super) hi: T,
}

pub(super) fn prepare<T: Num>(req: &Request) -> Result<Query<T>, String> {
    let zero = T::load(&[0; 8]);
    if req.not && req.op == Op::Any {
        return Err("\"not\" cannot be combined with an unknown-value scan".into());
    }
    let mut q = Query {
        op: req.op,
        not: req.not,
        lo: zero,
        hi: zero,
    };
    if req.op.needs_value() {
        if req.value.trim().is_empty() {
            return Err("a value is required for this search".into());
        }
        let (v, t) = T::parse(&req.value)?;
        (q.lo, q.hi) = T::band(v, t, req.rounding);
    }
    if req.op == Op::Range {
        if req.value2.trim().is_empty() {
            return Err("a second value is required for a range".into());
        }
        let (v2, t2) = T::parse(&req.value2)?;
        let (lo2, hi2) = T::band(v2, t2, req.rounding);
        // Either order is accepted.
        if lo2 < q.lo {
            q.lo = lo2;
        }
        if hi2 > q.hi {
            q.hi = hi2;
        }
    }
    Ok(q)
}

/// Checks a request against the current results before a scan starts.
pub fn check(req: &Request, prev: Option<&ScanSet>) -> Result<(), String> {
    if req.ty.variable() {
        check_bytes(req, prev.and_then(|s| s.parts.first()))?;
    } else if req.ty == ValueType::All {
        if req.op == Op::Any {
            return Err("an unknown-value scan needs a single type".into());
        }
        if req.op.needs_value() && scan_types(req).is_empty() {
            // Report why, using the most permissive type.
            prepare::<f64>(req)?;
            return Err("the value fits none of the types".into());
        }
    } else {
        with_type!(req.ty, T => prepare::<T>(req).map(|_| ()))?;
    }
    req.range()?;
    req.address_rule()?;
    match prev {
        None if req.op.relative() => {
            Err("this search compares with a previous scan; run a first scan".into())
        }
        None => Ok(()),
        Some(_) if req.op == Op::Any => {
            Err("an unknown-value scan is only possible as a first scan; reset first".into())
        }
        Some(r) if r.ty != req.ty => {
            Err("the type is fixed after the first scan; reset to change it".into())
        }
        Some(r) if r.aligned != req.aligned => {
            Err("alignment is fixed after the first scan; reset to change it".into())
        }
        Some(_) => Ok(()),
    }
}

pub(super) fn check_bytes(req: &Request, prev: Option<&Results>) -> Result<(), String> {
    if !matches!(req.op, Op::Eq | Op::Ne | Op::Changed | Op::Unchanged) {
        return Err(
            "byte arrays and strings support exact value, not equal, changed and unchanged".into(),
        );
    }
    if matches!(req.op, Op::Eq | Op::Ne) {
        let size = req.size()?;
        if let Some(r) = prev.filter(|r| r.ty == req.ty && r.size != size) {
            return Err(format!(
                "the length is fixed after the first scan ({} bytes, this value has {size}); reset to change it",
                r.size
            ));
        }
    }
    Ok(())
}

/// What "All" scans: Cheat Engine's Byte, 2, 4 and 8 Bytes, Float and Double.
pub const ALL_TYPES: [ValueType; 6] = [
    ValueType::Uint8,
    ValueType::Int16,
    ValueType::Int32,
    ValueType::Int64,
    ValueType::Float32,
    ValueType::Float64,
];

/// The concrete types a request scans: for "All", those the value parses as.
pub(super) fn scan_types(req: &Request) -> Vec<ValueType> {
    if req.ty != ValueType::All {
        return vec![req.ty];
    }
    ALL_TYPES
        .into_iter()
        .filter(|&t| with_type!(t, T => prepare::<T>(req).is_ok()))
        .collect()
}
