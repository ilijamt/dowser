//! Auto Assembler script parser: text to a syntax tree, without addresses or encodings.
//!
//! Notes on the dialect:
//! - Numbers are hex by default (`0x` optional); `#` makes them decimal.
//! - A bare word made only of hex digits is a number, not a symbol (as in Cheat Engine).
//! - A name containing a `.` (and not starting with `$`) is a module: `Game.exe+10`.
//! - `define` is plain text substitution on whole identifiers in later lines. Defines made in
//!   `[ENABLE]` stay visible in `[DISABLE]`, as in Cheat Engine.
//! - `ident(...)` that is not a known directive is kept as an instruction, except the Cheat
//!   Engine directives dowser does not run, which are errors.

use crate::value::{self, ValueType};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
pub struct Script {
    pub enable: Section,
    pub disable: Option<Section>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Section {
    pub nodes: Vec<Node>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    Alloc {
        name: String,
        size: Expr,
        near: Option<Expr>,
        line: u32,
    },
    Dealloc {
        name: String,
        line: u32,
    },
    Label {
        name: String,
        line: u32,
    },
    RegisterSymbol {
        name: String,
        line: u32,
    },
    UnregisterSymbol {
        name: String,
        line: u32,
    },
    AobScan {
        name: String,
        pattern: Vec<u8>,
        mask: Vec<u8>,
        line: u32,
    },
    AobScanModule {
        name: String,
        module: String,
        pattern: Vec<u8>,
        mask: Vec<u8>,
        line: u32,
    },
    Assert {
        address: Expr,
        pattern: Vec<u8>,
        mask: Vec<u8>,
        line: u32,
    },
    Data {
        size: DataSize,
        values: Vec<DataValue>,
        line: u32,
    },
    /// `expr:` sets the current write address.
    Address {
        expr: Expr,
        line: u32,
    },
    /// Assembled in step 03.
    Instruction {
        text: String,
        line: u32,
    },
    /// `nop N`: N one-byte NOPs.
    Nop {
        count: u32,
        line: u32,
    },
    /// `readmem(address, size)`: `size` bytes of the game at `address`, copied as data.
    ReadMem {
        address: Expr,
        size: Expr,
        line: u32,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Number(u64),
    ModuleOffset {
        module: String,
        offset: u64,
    },
    /// A symbol, label, alloc name or `$var`, plus or minus a number.
    Symbol {
        name: String,
        offset: i64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataSize {
    Byte,
    Word,
    Dword,
    Qword,
}

impl DataSize {
    fn bits(self) -> u32 {
        match self {
            Self::Byte => 8,
            Self::Word => 16,
            Self::Dword => 32,
            Self::Qword => 64,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum DataValue {
    Int(i64),
    Float(f64),
    /// A quoted string in `db`, as its bytes.
    Bytes(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub line: u32,
    pub message: String,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for ParseError {}

/// Cheat Engine directives dowser does not support.
const UNSUPPORTED: &[&str] = &[
    "loadlibrary",
    "createthread",
    "fullaccess",
    "loadbinary",
    "include",
    "luacall",
    "struct",
    "globalalloc",
    "createthreadandwait",
    "reassemble",
    "disablepinfo",
    "enablepinfo",
];

pub fn parse(text: &str) -> Result<Script, ParseError> {
    let lines = strip_comments(text)?;
    let mut enable: Option<Section> = None;
    let mut disable: Option<Section> = None;
    let mut current: Option<bool> = None; // true: enable
    let mut defines: HashMap<String, String> = HashMap::new();
    let mut section = Section::default();

    let finish = |current: Option<bool>,
                  section: Section,
                  enable: &mut Option<Section>,
                  disable: &mut Option<Section>| match current {
        Some(true) => *enable = Some(section),
        Some(false) => *disable = Some(section),
        None => {}
    };

    for (i, raw) in lines.iter().enumerate() {
        let line = i as u32 + 1;
        let t = raw.trim();
        if t.is_empty() {
            continue;
        }
        let marker = if t.eq_ignore_ascii_case("[enable]") {
            Some(true)
        } else if t.eq_ignore_ascii_case("[disable]") {
            Some(false)
        } else {
            None
        };
        if let Some(is_enable) = marker {
            let seen = if is_enable {
                enable.is_some() || current == Some(true)
            } else {
                disable.is_some() || current == Some(false)
            };
            if seen {
                return Err(err(
                    line,
                    format!(
                        "duplicate {}",
                        if is_enable { "[ENABLE]" } else { "[DISABLE]" }
                    ),
                ));
            }
            finish(
                current,
                std::mem::take(&mut section),
                &mut enable,
                &mut disable,
            );
            current = Some(is_enable);
            continue;
        }
        if current.is_none() {
            return Err(err(line, "text before the first [ENABLE] or [DISABLE]"));
        }
        let substituted = substitute(t, &defines);
        if let Some(n) = parse_line(&substituted, line, &mut defines)? {
            section.nodes.push(n);
        }
    }
    finish(current, section, &mut enable, &mut disable);
    let enable = enable.ok_or_else(|| err(1, "the script has no [ENABLE] section"))?;
    Ok(Script { enable, disable })
}

fn err(line: u32, message: impl Into<String>) -> ParseError {
    ParseError {
        line,
        message: message.into(),
    }
}

/// Removes `//` and `{ }` comments, keeping every newline so line numbers stay right.
fn strip_comments(text: &str) -> Result<Vec<String>, ParseError> {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut line = 1u32;
    let mut block_start = None;
    let mut in_quote = false;
    while let Some(c) = chars.next() {
        if block_start.is_some() {
            match c {
                '}' => block_start = None,
                '\n' => {
                    line += 1;
                    out.push('\n');
                }
                _ => {}
            }
            continue;
        }
        match c {
            '\n' => {
                line += 1;
                in_quote = false;
                out.push(c);
            }
            '"' => {
                in_quote = !in_quote;
                out.push(c);
            }
            '/' if !in_quote && chars.peek() == Some(&'/') => {
                while let Some(&n) = chars.peek() {
                    if n == '\n' {
                        break;
                    }
                    chars.next();
                }
            }
            // `{$lua}`, `{$asm}`, `{$c}`, ...: Cheat Engine's block directives, no comments.
            '{' if !in_quote && chars.peek() == Some(&'$') => {
                let name: String = chars
                    .by_ref()
                    .take_while(|&c| c != '}' && c != '\n')
                    .collect();
                let name = name.trim();
                // `{$strict}` asks for what dowser always does (unknown names are errors);
                // `{$asm}` ends a Lua block, already refused, or is a no-op.
                if name.eq_ignore_ascii_case("$strict") || name.eq_ignore_ascii_case("$asm") {
                    continue;
                }
                return Err(if name.eq_ignore_ascii_case("$lua") {
                    err(
                        line,
                        "Lua blocks ({$lua}) are not supported: dowser does not run Lua",
                    )
                } else {
                    err(line, format!("{{{name}}} is not supported"))
                });
            }
            '{' if !in_quote => block_start = Some(line),
            _ => out.push(c),
        }
    }
    if let Some(l) = block_start {
        return Err(err(l, "comment { is never closed"));
    }
    Ok(out
        .split('\n')
        .map(|l| l.trim_end_matches('\r').to_string())
        .collect())
}

fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn substitute(line: &str, defines: &HashMap<String, String>) -> String {
    if defines.is_empty() {
        return line.to_string();
    }
    let mut out = String::with_capacity(line.len());
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String| {
        if !word.is_empty() {
            match defines.get(word.as_str()) {
                Some(v) => out.push_str(v),
                None => out.push_str(word),
            }
            word.clear();
        }
    };
    for c in line.chars() {
        if is_ident_char(c) {
            word.push(c);
        } else {
            flush(&mut word, &mut out);
            out.push(c);
        }
    }
    flush(&mut word, &mut out);
    out
}

fn is_ident(s: &str) -> bool {
    let mut it = s.chars();
    matches!(it.next(), Some(c) if c.is_ascii_alphabetic() || c == '_') && it.all(is_ident_char)
}

fn check_name(s: &str, what: &str, line: u32) -> Result<String, ParseError> {
    let s = s.trim();
    if is_ident(s) {
        Ok(s.to_string())
    } else {
        Err(err(line, format!("{s:?} is not a valid {what} name")))
    }
}

/// Splits on commas outside double quotes.
fn split_args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote = false;
    for c in s.chars() {
        match c {
            '"' => {
                quote = !quote;
                cur.push(c);
            }
            ',' if !quote => out.push(std::mem::take(&mut cur).trim().to_string()),
            _ => cur.push(c),
        }
    }
    out.push(cur.trim().to_string());
    out
}

fn parse_line(
    t: &str,
    line: u32,
    defines: &mut HashMap<String, String>,
) -> Result<Option<Node>, ParseError> {
    if let Some(open) = t.find('(')
        && t.ends_with(')')
    {
        let name = t[..open].trim();
        if is_ident(name) {
            let lname = name.to_ascii_lowercase();
            let inner = &t[open + 1..t.len() - 1];
            if lname == "define" {
                let args = split_args(inner);
                if args.len() < 2 {
                    return Err(err(line, "define needs a name and a value"));
                }
                let n = check_name(&args[0], "define", line)?;
                let value = inner[inner.find(',').unwrap_or(0) + 1..].trim().to_string();
                defines.insert(n, value);
                return Ok(None);
            }
            if let Some(node) = parse_directive(&lname, inner, line)? {
                return Ok(Some(node));
            }
            if UNSUPPORTED.contains(&lname.as_str()) {
                return Err(err(line, format!("{name} is not supported")));
            }
        }
    }

    let mut words = t.splitn(2, [' ', '\t']);
    let head = words.next().unwrap_or("");
    let rest = words.next().unwrap_or("").trim();
    let size = match head.to_ascii_lowercase().as_str() {
        "db" => Some(DataSize::Byte),
        "dw" => Some(DataSize::Word),
        "dd" => Some(DataSize::Dword),
        "dq" => Some(DataSize::Qword),
        _ => None,
    };
    if let Some(size) = size {
        let values = parse_data(size, rest, line)?;
        return Ok(Some(Node::Data { size, values, line }));
    }

    if let Some(expr) = t.strip_suffix(':') {
        let expr = parse_expr(expr).map_err(|m| err(line, m))?;
        return Ok(Some(Node::Address { expr, line }));
    }

    if head.eq_ignore_ascii_case("nop") && !rest.is_empty() {
        let count = parse_u64(rest)
            .ok()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| err(line, format!("nop takes a count, not {rest:?}")))?;
        // No more than an allocation could hold, so a typo cannot build gigabytes.
        if count as u64 > crate::resolve::MAX_ALLOC {
            return Err(err(
                line,
                format!("nop: at most {:#x} bytes", crate::resolve::MAX_ALLOC),
            ));
        }
        return Ok(Some(Node::Nop { count, line }));
    }

    Ok(Some(Node::Instruction {
        text: t.to_string(),
        line,
    }))
}

fn parse_directive(name: &str, inner: &str, line: u32) -> Result<Option<Node>, ParseError> {
    let args = split_args(inner);
    let need = |n: usize, usage: &str| {
        if args.len() == n {
            Ok(())
        } else {
            Err(err(line, format!("usage: {usage}")))
        }
    };
    let expr = |s: &str| parse_expr(s).map_err(|m| err(line, m));
    Ok(Some(match name {
        "alloc" => {
            if args.len() != 2 && args.len() != 3 {
                return Err(err(line, "usage: alloc(name, size[, near])"));
            }
            Node::Alloc {
                name: check_name(&args[0], "alloc", line)?,
                size: expr(&args[1])?,
                near: match args.get(2) {
                    Some(a) => Some(expr(a)?),
                    None => None,
                },
                line,
            }
        }
        "dealloc" => {
            need(1, "dealloc(name)")?;
            Node::Dealloc {
                name: check_name(&args[0], "alloc", line)?,
                line,
            }
        }
        "label" => {
            need(1, "label(name)")?;
            Node::Label {
                name: check_name(&args[0], "label", line)?,
                line,
            }
        }
        "registersymbol" => {
            need(1, "registersymbol(name)")?;
            Node::RegisterSymbol {
                name: check_name(&args[0], "symbol", line)?,
                line,
            }
        }
        "unregistersymbol" => {
            need(1, "unregistersymbol(name)")?;
            Node::UnregisterSymbol {
                name: check_name(&args[0], "symbol", line)?,
                line,
            }
        }
        "aobscan" => {
            need(2, "aobscan(name, bytes)")?;
            let (pattern, mask) = pattern(&args[1], line)?;
            Node::AobScan {
                name: check_name(&args[0], "aobscan", line)?,
                pattern,
                mask,
                line,
            }
        }
        "aobscanmodule" => {
            need(3, "aobscanmodule(name, module, bytes)")?;
            let (pattern, mask) = pattern(&args[2], line)?;
            let module = args[1].trim_matches('"').trim().to_string();
            if module.is_empty() {
                return Err(err(line, "aobscanmodule needs a module name"));
            }
            Node::AobScanModule {
                name: check_name(&args[0], "aobscan", line)?,
                module,
                pattern,
                mask,
                line,
            }
        }
        "readmem" => {
            need(2, "readmem(address, size)")?;
            Node::ReadMem {
                address: expr(&args[0])?,
                size: expr(&args[1])?,
                line,
            }
        }
        "assert" => {
            need(2, "assert(address, bytes)")?;
            let (pattern, mask) = pattern(&args[1], line)?;
            Node::Assert {
                address: expr(&args[0])?,
                pattern,
                mask,
                line,
            }
        }
        _ => return Ok(None),
    }))
}

fn pattern(s: &str, line: u32) -> Result<(Vec<u8>, Vec<u8>), ParseError> {
    value::parse_pattern(ValueType::Bytes, s)
        .map(|p| (p.bytes, p.mask))
        .map_err(|m| err(line, m))
}

/// Hex by default, `0x` optional, `#` for decimal.
fn parse_u64(s: &str) -> Result<u64, String> {
    let s = s.trim();
    let bad = || format!("{s:?} is not a number");
    if let Some(d) = s.strip_prefix('#') {
        return d.parse::<u64>().map_err(|_| bad());
    }
    // Cheat Engine's `$1000` is hex too; only before a digit, since `$name` is a variable.
    let h = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .or_else(|| {
            s.strip_prefix('$')
                .filter(|r| r.starts_with(|c: char| c.is_ascii_digit()))
        })
        .unwrap_or(s);
    if h.is_empty() || !h.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(bad());
    }
    u64::from_str_radix(h, 16).map_err(|_| format!("{s:?} is too large"))
}

fn parse_expr(s: &str) -> Result<Expr, String> {
    let s = s.trim();
    if s.is_empty() {
        return Err("an address is empty".into());
    }
    let mut quote = false;
    let mut split = None;
    for (i, c) in s.char_indices() {
        match c {
            '"' => quote = !quote,
            '+' | '-' if !quote => split = Some(i),
            _ => {}
        }
    }
    let (base, neg, off) = match split {
        Some(0) => return Err(format!("{s:?}: an address cannot start with a sign")),
        Some(i) => (
            s[..i].trim(),
            s.as_bytes()[i] == b'-',
            parse_u64(&s[i + 1..])?,
        ),
        None => (s, false, 0),
    };
    let module = |name: &str| -> Result<Expr, String> {
        if neg {
            return Err(format!("{s:?}: a module offset cannot be negative"));
        }
        if name.is_empty() {
            return Err("module name is empty".into());
        }
        Ok(Expr::ModuleOffset {
            module: name.to_string(),
            offset: off,
        })
    };
    if let Some(q) = base.strip_prefix('"') {
        let name = q
            .strip_suffix('"')
            .ok_or_else(|| format!("{s:?}: missing closing quote"))?;
        return module(name);
    }
    if let Ok(b) = parse_u64(base) {
        return Ok(Expr::Number(if neg {
            b.wrapping_sub(off)
        } else {
            b.wrapping_add(off)
        }));
    }
    let valid = !base.is_empty()
        && base
            .chars()
            .all(|c| is_ident_char(c) || c == '.' || c == '$')
        && !base.starts_with(|c: char| c.is_ascii_digit() || c == '.');
    if !valid {
        return Err(format!("{base:?} is not a valid address"));
    }
    if base.contains('.') && !base.starts_with('$') {
        return module(base);
    }
    let v = i64::try_from(off).map_err(|_| format!("offset {off:#x} is too large"))?;
    Ok(Expr::Symbol {
        name: base.to_string(),
        offset: if neg { -v } else { v },
    })
}

fn parse_data(size: DataSize, s: &str, line: u32) -> Result<Vec<DataValue>, ParseError> {
    // Tokens split on commas and whitespace outside quotes; a `(float)` cast may stand apart.
    let mut tokens: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut quote = false;
    for c in s.chars() {
        match c {
            '"' => {
                quote = !quote;
                cur.push(c);
            }
            c if (c == ',' || c.is_whitespace()) && !quote => {
                if !cur.is_empty() {
                    tokens.push(std::mem::take(&mut cur));
                }
            }
            _ => cur.push(c),
        }
    }
    if quote {
        return Err(err(line, "string is missing its closing quote"));
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    let mut out = Vec::new();
    let mut it = tokens.into_iter();
    while let Some(tok) = it.next() {
        let low = tok.to_ascii_lowercase();
        if low == "(float)" || low == "(double)" {
            let num = it
                .next()
                .ok_or_else(|| err(line, format!("{tok} needs a number")))?;
            out.push(float_value(&low, &num, size, line)?);
        } else if low.starts_with("(float)") || low.starts_with("(double)") {
            let close = tok.find(')').unwrap_or(0);
            out.push(float_value(&low[..=close], &tok[close + 1..], size, line)?);
        } else if let Some(q) = tok.strip_prefix('"') {
            if size != DataSize::Byte {
                return Err(err(line, "strings are only allowed in db"));
            }
            let text = q
                .strip_suffix('"')
                .ok_or_else(|| err(line, "string is missing its closing quote"))?;
            out.push(DataValue::Bytes(text.as_bytes().to_vec()));
        } else {
            out.push(DataValue::Int(int_value(&tok, size, line)?));
        }
    }
    if out.is_empty() {
        return Err(err(line, "a data line needs at least one value"));
    }
    Ok(out)
}

fn float_value(cast: &str, num: &str, size: DataSize, line: u32) -> Result<DataValue, ParseError> {
    let (want, dir) = if cast == "(float)" {
        (DataSize::Dword, "dd")
    } else {
        (DataSize::Qword, "dq")
    };
    if size != want {
        return Err(err(line, format!("{cast} is only allowed in {dir}")));
    }
    num.trim()
        .parse::<f64>()
        .map(DataValue::Float)
        .map_err(|_| err(line, format!("{num:?} is not a decimal number")))
}

fn int_value(tok: &str, size: DataSize, line: u32) -> Result<i64, ParseError> {
    let (neg, body) = match tok.strip_prefix('-') {
        Some(b) => (true, b),
        None => (false, tok),
    };
    let mag = parse_u64(body).map_err(|m| err(line, m))?;
    let bits = size.bits();
    let fits = if neg {
        mag <= 1u64 << (bits - 1)
    } else {
        bits == 64 || mag < 1u64 << bits
    };
    if !fits {
        return Err(err(line, format!("{tok} does not fit in {bits} bits")));
    }
    Ok(if neg {
        (mag as i64).wrapping_neg()
    } else {
        mag as i64
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(text: &str) -> Script {
        parse(text).unwrap_or_else(|e| panic!("{e}"))
    }
    fn fail(text: &str) -> ParseError {
        parse(text).unwrap_err()
    }
    fn nodes(body: &str) -> Vec<Node> {
        ok(&format!("[ENABLE]\n{body}")).enable.nodes
    }
    fn sym(n: &str, o: i64) -> Expr {
        Expr::Symbol {
            name: n.into(),
            offset: o,
        }
    }

    #[test]
    fn code_cave_template() {
        let s = ok("[ENABLE]
alloc(newmem, 2048, Game.exe)
label(returnhere)
label(originalcode)
label(exit)

newmem:
originalcode:
mov [rax+10],rbx
exit:
jmp returnhere

Game.exe+1234:
jmp newmem
nop 2
returnhere:

[DISABLE]
Game.exe+1234:
mov [rax+10],rbx
nop 2
dealloc(newmem)
");
        let e = &s.enable.nodes;
        assert_eq!(e.len(), 13);
        assert_eq!(
            e[0],
            Node::Alloc {
                name: "newmem".into(),
                size: Expr::Number(0x2048),
                near: Some(Expr::ModuleOffset {
                    module: "Game.exe".into(),
                    offset: 0
                }),
                line: 2
            }
        );
        assert_eq!(
            e[4],
            Node::Address {
                expr: sym("newmem", 0),
                line: 7
            }
        );
        assert_eq!(
            e[6],
            Node::Instruction {
                text: "mov [rax+10],rbx".into(),
                line: 9
            }
        );
        assert_eq!(
            e[9],
            Node::Address {
                expr: Expr::ModuleOffset {
                    module: "Game.exe".into(),
                    offset: 0x1234
                },
                line: 13
            }
        );
        assert_eq!(e[11], Node::Nop { count: 2, line: 15 });
        let d = s.disable.unwrap().nodes;
        assert_eq!(d.len(), 4);
        assert_eq!(
            d[3],
            Node::Dealloc {
                name: "newmem".into(),
                line: 22
            }
        );
    }

    #[test]
    fn directives() {
        let n = nodes(
            "alloc(a, #100)\nregistersymbol(a)\nunregistersymbol(a)\nlabel(l)\nDEALLOC(a)\n\
             aobscan(x, 89 ?? C3)\naobscanmodule(y, \"g.exe\", 90 90)\nassert(g.exe+10, 48 8B)",
        );
        assert_eq!(
            n[0],
            Node::Alloc {
                name: "a".into(),
                size: Expr::Number(100),
                near: None,
                line: 2
            }
        );
        assert!(matches!(&n[1], Node::RegisterSymbol { name, .. } if name == "a"));
        assert!(matches!(&n[2], Node::UnregisterSymbol { .. }));
        assert!(matches!(&n[3], Node::Label { .. }));
        assert!(matches!(&n[4], Node::Dealloc { .. }));
        assert_eq!(
            n[5],
            Node::AobScan {
                name: "x".into(),
                pattern: vec![0x89, 0, 0xC3],
                mask: vec![0xff, 0, 0xff],
                line: 7
            }
        );
        assert!(matches!(&n[6], Node::AobScanModule { module, pattern, .. }
            if module == "g.exe" && pattern == &[0x90, 0x90]));
        assert!(
            matches!(&n[7], Node::Assert { address: Expr::ModuleOffset { offset: 0x10, .. }, mask, .. }
            if mask == &[0xff, 0xff])
        );
    }

    #[test]
    fn comments() {
        let n = nodes(
            "// whole line\nlabel(a) // tail\n{ block\nlabel(hidden)\n}\nlabel(b) { inline } \nlabel(c)",
        );
        let lines: Vec<_> = n
            .iter()
            .map(|n| match n {
                Node::Label { name, line } => (name.as_str(), *line),
                _ => panic!(),
            })
            .collect();
        assert_eq!(lines, [("a", 3), ("b", 7), ("c", 8)]);
        assert_eq!(fail("[ENABLE]\n{ open\n").line, 2);
    }

    #[test]
    fn defines_substitute_and_cross_sections() {
        let s = ok(
            "[ENABLE]\ndefine(off, 1A)\ndefine(mod, Game.exe)\nmod+off:\nmov eax,off\nlabel(offset)\n[DISABLE]\nmod+off:\n",
        );
        assert_eq!(
            s.enable.nodes[0],
            Node::Address {
                expr: Expr::ModuleOffset {
                    module: "Game.exe".into(),
                    offset: 0x1a
                },
                line: 4
            }
        );
        assert!(
            matches!(&s.enable.nodes[1], Node::Instruction { text, .. } if text == "mov eax,1A")
        );
        assert!(matches!(&s.enable.nodes[2], Node::Label { name, .. } if name == "offset"));
        assert!(matches!(
            &s.disable.unwrap().nodes[0],
            Node::Address {
                expr: Expr::ModuleOffset { offset: 0x1a, .. },
                ..
            }
        ));
        let n = nodes("mov eax,x\ndefine(x, 5)\nmov eax,x");
        assert!(matches!(&n[0], Node::Instruction { text, .. } if text == "mov eax,x"));
        assert!(matches!(&n[1], Node::Instruction { text, .. } if text == "mov eax,5"));
    }

    #[test]
    fn data_lines() {
        let n = nodes(
            "db 90 90,CC #10 \"hi\"\ndw 1234\ndd (float)1.5 #5 -1\ndq (double) 2.5\ndq FFFFFFFFFFFFFFFF",
        );
        assert_eq!(
            n[0],
            Node::Data {
                size: DataSize::Byte,
                values: vec![
                    DataValue::Int(0x90),
                    DataValue::Int(0x90),
                    DataValue::Int(0xCC),
                    DataValue::Int(10),
                    DataValue::Bytes(b"hi".to_vec())
                ],
                line: 2
            }
        );
        assert!(
            matches!(&n[1], Node::Data { size: DataSize::Word, values, .. } if values == &[DataValue::Int(0x1234)])
        );
        assert!(
            matches!(&n[2], Node::Data { size: DataSize::Dword, values, .. }
            if values == &[DataValue::Float(1.5), DataValue::Int(5), DataValue::Int(-1)])
        );
        assert!(
            matches!(&n[3], Node::Data { size: DataSize::Qword, values, .. } if values == &[DataValue::Float(2.5)])
        );
        assert!(matches!(&n[4], Node::Data { values, .. } if values == &[DataValue::Int(-1)]));
    }

    #[test]
    fn data_errors() {
        assert_eq!(fail("[ENABLE]\ndb 100").line, 2);
        assert!(fail("[ENABLE]\ndw 12345").message.contains("16 bits"));
        assert!(fail("[ENABLE]\ndq (float)1.5").message.contains("dd"));
        assert!(fail("[ENABLE]\ndb").message.contains("at least one"));
        assert!(fail("[ENABLE]\ndd zz").message.contains("not a number"));
    }

    #[test]
    fn address_forms() {
        let n = nodes(
            "401000:\n0x401000+10:\n\"my game.exe\"+20:\nGame.dll+#16:\nsyms:\nnewmem+8:\nnewmem-4:\n$var+10:\nlbl:",
        );
        let e: Vec<_> = n
            .iter()
            .map(|n| match n {
                Node::Address { expr, .. } => expr.clone(),
                _ => panic!("{n:?}"),
            })
            .collect();
        assert_eq!(e[0], Expr::Number(0x401000));
        assert_eq!(e[1], Expr::Number(0x401010));
        assert_eq!(
            e[2],
            Expr::ModuleOffset {
                module: "my game.exe".into(),
                offset: 0x20
            }
        );
        assert_eq!(
            e[3],
            Expr::ModuleOffset {
                module: "Game.dll".into(),
                offset: 16
            }
        );
        assert_eq!(e[4], sym("syms", 0));
        assert_eq!(e[5], sym("newmem", 8));
        assert_eq!(e[6], sym("newmem", -4));
        assert_eq!(e[7], sym("$var", 0x10));
        assert_eq!(e[8], sym("lbl", 0));
    }

    #[test]
    fn address_errors() {
        assert_eq!(fail("[ENABLE]\n\nGame.exe-4:").line, 3);
        assert!(fail("[ENABLE]\n+4:").message.contains("sign"));
        assert!(fail("[ENABLE]\na b:").message.contains("not a valid"));
    }

    #[test]
    fn nop_and_instructions() {
        let n = nodes("nop\nnop 10\nNOP #3\nmov eax,[rbx+8]\ncall newmem");
        assert!(matches!(&n[0], Node::Instruction { text, .. } if text == "nop"));
        assert_eq!(n[1], Node::Nop { count: 16, line: 3 });
        assert_eq!(n[2], Node::Nop { count: 3, line: 4 });
        assert!(matches!(&n[3], Node::Instruction { .. }));
        assert!(fail("[ENABLE]\nnop zz").message.contains("count"));
        assert_eq!(
            nodes("nop 10000")[0],
            Node::Nop {
                count: 0x10000,
                line: 2
            }
        );
        let e = fail("[ENABLE]\nnop 10001");
        assert_eq!(e.line, 2);
        assert!(e.message.contains("at most 0x10000"), "{}", e.message);
    }

    #[test]
    fn sections() {
        let s = ok("[enable]\nlabel(a)\n[Disable]\n");
        assert!(s.disable.unwrap().nodes.is_empty());
        assert!(ok("[ENABLE]\n").disable.is_none());
        let e = fail("label(a)\n[ENABLE]\n");
        assert_eq!(
            e.to_string(),
            "line 1: text before the first [ENABLE] or [DISABLE]"
        );
        assert!(
            fail("[DISABLE]\nlabel(a)\n")
                .message
                .contains("no [ENABLE]")
        );
        assert!(fail("").message.contains("no [ENABLE]"));
        assert!(fail("[ENABLE]\n[ENABLE]").message.contains("duplicate"));
        let s = ok("[DISABLE]\nlabel(d)\n[ENABLE]\nlabel(e)");
        assert_eq!(s.enable.nodes.len(), 1);
    }

    #[test]
    fn directive_errors() {
        assert_eq!(fail("[ENABLE]\nlabel(a)\nalloc(x)").line, 3);
        assert!(
            fail("[ENABLE]\nlabel(1a b)")
                .message
                .contains("valid label")
        );
        assert!(fail("[ENABLE]\naobscan(x, 89 zz)").message.contains("hex"));
        assert!(
            fail("[ENABLE]\naobscan(x, ?? ??)")
                .message
                .contains("wildcard")
        );
        assert_eq!(fail("[ENABLE]\nassert(10, zz)").line, 2);
        assert!(
            fail("[ENABLE]\nloadlibrary(x.dll)")
                .message
                .contains("not supported")
        );
        assert!(fail("[ENABLE]\ndefine(a)").message.contains("define"));
        let lua = fail("[ENABLE]\n{$lua}\nprint(1)\n{$asm}\n");
        assert_eq!(lua.line, 2);
        assert!(
            lua.message.contains("Lua blocks ({$lua})"),
            "{}",
            lua.message
        );
        ok("[ENABLE]\n{$STRICT}\n{$asm}\nnop\n");
        let c = fail("[ENABLE]\n{$c}\n");
        assert_eq!(c.message, "{$c} is not supported");
        // CE's `$1000` is a number; `$name` stays a variable.
        let s = ok("[ENABLE]\nalloc(m, $1000)\n");
        assert!(matches!(
            &s.enable.nodes[0],
            Node::Alloc {
                size: Expr::Number(0x1000),
                ..
            }
        ));
        assert!(matches!(
            parse_expr("$ab+4"),
            Ok(Expr::Symbol { ref name, offset: 4 }) if name == "$ab"
        ));
        assert!(matches!(&nodes("foo(bar)")[0], Node::Instruction { .. }));
    }

    #[test]
    fn readmem() {
        let n = nodes(
            "define(INJECT,Game.exe+1234)\nnewmem:\nreadmem(INJECT, 5)\nreadmem($hub+8, #16)",
        );
        assert_eq!(
            n[1],
            Node::ReadMem {
                address: Expr::ModuleOffset {
                    module: "Game.exe".into(),
                    offset: 0x1234
                },
                size: Expr::Number(5),
                line: 4,
            }
        );
        assert!(matches!(
            &n[2],
            Node::ReadMem { address, size: Expr::Number(16), .. } if *address == sym("$hub", 8)
        ));
        for bad in ["readmem(INJECT)", "readmem(a, 5, 6)", "readmem(, 5)"] {
            let e = fail(&format!("[ENABLE]\n{bad}"));
            assert_eq!(e.line, 2, "{bad}: {e}");
        }
        assert!(
            fail("[ENABLE]\nreadmem(a)")
                .message
                .contains("readmem(address, size)")
        );
    }
}
