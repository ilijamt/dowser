//! Cheat Engine tables (.CT): reading their address entries, and writing an address list
//! as one. Auto Assembler scripts are kept as text: nothing here (or anywhere in dowser)
//! assembles or runs them.

use roxmltree::{Document, Node, ParsingOptions};
use serde::{Deserialize, Serialize};

use crate::location::{Base, Location};
use crate::value::{MAX_PATTERN, ValueType, has_0x, parse_hex, split_sign};

/// Largest table read.
pub const MAX_SIZE: usize = 16 << 20;
const MAX_NODES: u32 = 1_000_000;
/// Deepest nesting of groups followed.
const MAX_DEPTH: usize = 32;
/// Most entries and scripts an address list takes from tables.
pub const MAX_ENTRIES: usize = 10_000;
pub const MAX_SCRIPTS: usize = 256;
/// The address list's group names are at most this many characters.
const GROUP_CHARS: usize = 32;
/// Cheat Engine's String length when a table leaves it out.
const CE_STRING_LENGTH: usize = 10;
const SCRIPT_TYPE: &str = "Auto Assembler Script";

/// An Auto Assembler script from a table: kept, shown and exported as text, never run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Script {
    pub name: String,
    pub script: String,
}

#[derive(Debug, PartialEq)]
pub struct Entry {
    pub label: String,
    pub group: String,
    pub loc: Location,
    pub ty: ValueType,
    /// Bytes: the type's size, or a string's or byte array's length.
    pub size: usize,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Skipped {
    pub name: String,
    pub reason: String,
}

/// What an import or export did with a table's or list's contents.
#[derive(Debug, Default, Serialize)]
pub struct Report {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub imported: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exported: Option<usize>,
    /// Scripts kept as text (import) or written back (export).
    pub scripts: usize,
    pub skipped: Vec<Skipped>,
    /// Bases that name a symbol rather than a module: kept, but they never resolve.
    pub unresolved: Vec<String>,
    pub notes: Vec<String>,
}

impl Report {
    pub fn skip(&mut self, name: &str, reason: impl Into<String>) {
        self.skipped.push(Skipped {
            name: name.into(),
            reason: reason.into(),
        });
    }
}

#[derive(Debug, Default)]
pub struct Table {
    pub entries: Vec<Entry>,
    pub scripts: Vec<Script>,
    pub report: Report,
}

/// Reads a table. DTDs are refused, so no entity is ever expanded beyond XML's own five.
pub fn parse(bytes: &[u8]) -> Result<Table, String> {
    if bytes.len() > MAX_SIZE {
        return Err(format!("the table is larger than {} MB", MAX_SIZE >> 20));
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "the table is not UTF-8 text")?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let opt = ParsingOptions {
        allow_dtd: false,
        nodes_limit: MAX_NODES,
        ..ParsingOptions::default()
    };
    let doc = Document::parse_with_options(text, opt)
        .map_err(|e| format!("not a Cheat Engine table: {e}"))?;
    let root = doc.root_element();
    if !root.has_tag_name("CheatTable") {
        return Err("not a Cheat Engine table: it has no <CheatTable>".into());
    }
    let mut t = Table::default();
    if child(root, "LuaScript").is_some_and(|n| !all_text(n).trim().is_empty()) {
        t.report
            .notes
            .push("The table's Lua script was ignored: dowser does not run Lua.".into());
    }
    let mut over = (0, 0);
    if let Some(list) = child(root, "CheatEntries") {
        walk(list, &mut Vec::new(), &mut t, &mut over);
    }
    if over.0 > 0 {
        t.report.notes.push(format!(
            "{} entries past the limit of {MAX_ENTRIES} were left out.",
            over.0
        ));
    }
    if over.1 > 0 {
        t.report.notes.push(format!(
            "{} scripts past the limit of {MAX_SCRIPTS} were left out.",
            over.1
        ));
    }
    Ok(t)
}

fn child<'a, 'i>(n: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    n.children().find(|c| c.has_tag_name(name))
}

/// The text inside `n`, CDATA included.
fn all_text(n: Node) -> String {
    n.descendants()
        .filter(|d| d.is_text())
        .filter_map(|d| d.text())
        .collect()
}

fn child_text(n: Node, name: &str) -> Option<String> {
    child(n, name).map(|c| all_text(c).trim().to_string())
}

/// Control characters (a newline in a description) as spaces.
fn clean(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_string()
}

/// Cheat Engine writes descriptions in double quotes.
fn description(e: Node) -> String {
    let d = child_text(e, "Description").unwrap_or_default();
    let d = d
        .strip_prefix('"')
        .and_then(|x| x.strip_suffix('"'))
        .unwrap_or(&d);
    clean(d)
}

/// The group of entries under `path`: "Parent / Child", or the innermost name when that
/// is too long for a group name.
fn group_name(path: &[String]) -> String {
    let named: Vec<&str> = path
        .iter()
        .map(String::as_str)
        .filter(|p| !p.is_empty())
        .collect();
    let all = named.join(" / ");
    if all.chars().count() <= GROUP_CHARS {
        return all;
    }
    let inner = named.last().copied().unwrap_or("");
    inner
        .chars()
        .take(GROUP_CHARS)
        .collect::<String>()
        .trim()
        .into()
}

fn walk(list: Node, path: &mut Vec<String>, t: &mut Table, over: &mut (usize, usize)) {
    for e in list.children().filter(|n| n.has_tag_name("CheatEntry")) {
        let name = description(e);
        let shown = if name.is_empty() {
            "(no description)".to_string()
        } else {
            name.clone()
        };
        let kids = child(e, "CheatEntries");
        let header = child_text(e, "GroupHeader").as_deref() == Some("1");
        let vt = child_text(e, "VariableType").unwrap_or_default();
        let address = child_text(e, "Address").unwrap_or_default();
        if vt == SCRIPT_TYPE || child(e, "AssemblerScript").is_some() {
            if t.scripts.len() < MAX_SCRIPTS {
                t.scripts.push(Script {
                    name: shown.clone(),
                    script: child(e, "AssemblerScript")
                        .map(all_text)
                        .unwrap_or_default(),
                });
            } else {
                over.1 += 1;
            }
        } else if !header && !(address.is_empty() && kids.is_some()) {
            if t.entries.len() < MAX_ENTRIES {
                entry(e, &shown, &group_name(path), &address, t);
            } else {
                over.0 += 1;
            }
        }
        if let Some(k) = kids {
            if path.len() >= MAX_DEPTH {
                t.report.skip(
                    &shown,
                    format!("its entries are nested over {MAX_DEPTH} levels deep"),
                );
                continue;
            }
            path.push(name);
            walk(k, path, t, over);
            path.pop();
        }
    }
}

fn entry(e: Node, name: &str, group: &str, address: &str, t: &mut Table) {
    let (ty, size) = match value_type(e) {
        Ok(x) => x,
        Err(r) => return t.report.skip(name, r),
    };
    let (base, symbol) = match parse_address(address) {
        Ok(x) => x,
        Err(r) => return t.report.skip(name, r),
    };
    let mut offsets = Vec::new();
    if let Some(list) = child(e, "Offsets") {
        for o in list.children().filter(|n| n.has_tag_name("Offset")) {
            let s = all_text(o);
            match parse_offset(&s) {
                Some(v) => offsets.push(v),
                None => {
                    return t.report.skip(
                        name,
                        format!(
                            "the offset {:?} is an expression dowser does not read",
                            s.trim()
                        ),
                    );
                }
            }
        }
    }
    // A table lists the offset applied last first; dowser applies its offsets in order.
    offsets.reverse();
    if symbol {
        t.report.unresolved.push(name.into());
    }
    t.entries.push(Entry {
        label: name.into(),
        group: group.into(),
        loc: Location { base, offsets },
        ty,
        size,
    });
}

fn value_type(e: Node) -> Result<(ValueType, usize), String> {
    let vt = child_text(e, "VariableType").unwrap_or_default();
    let signed = child_text(e, "ShowAsSigned").map(|s| s == "1");
    // Without ShowAsSigned, dowser's labels: Byte unsigned, the wider integers signed.
    let int = |s: ValueType, u: ValueType, default_signed: bool| {
        if signed.unwrap_or(default_signed) {
            s
        } else {
            u
        }
    };
    let ty = match vt.as_str() {
        "Byte" => int(ValueType::Int8, ValueType::Uint8, false),
        "2 Bytes" => int(ValueType::Int16, ValueType::Uint16, true),
        "" | "4 Bytes" => int(ValueType::Int32, ValueType::Uint32, true),
        "8 Bytes" => int(ValueType::Int64, ValueType::Uint64, true),
        "Float" => ValueType::Float32,
        "Double" => ValueType::Float64,
        "String" => {
            let chars = length(e, "Length")?.unwrap_or(CE_STRING_LENGTH);
            let (ty, size) = if child_text(e, "Unicode").as_deref() == Some("1") {
                (ValueType::Utf16, chars.saturating_mul(2))
            } else {
                (ValueType::Utf8, chars)
            };
            return checked(ty, size);
        }
        "Array of byte" => {
            let n = length(e, "ByteLength")?.ok_or("an array of byte without ByteLength")?;
            return checked(ValueType::Bytes, n);
        }
        "Binary" => return Err("Binary (bit field) entries are not supported".into()),
        "Custom" => {
            let c = child_text(e, "CustomType").unwrap_or_default();
            return Err(format!("the custom type {c:?} is not supported"));
        }
        other => return Err(format!("the type {other:?} is not supported")),
    };
    Ok((ty, ty.size()))
}

fn length(e: Node, field: &str) -> Result<Option<usize>, String> {
    child_text(e, field)
        .map(|s| {
            s.parse()
                .map_err(|_| format!("{field} {s:?} is not a number"))
        })
        .transpose()
}

fn checked(ty: ValueType, size: usize) -> Result<(ValueType, usize), String> {
    if (1..=MAX_PATTERN).contains(&size) {
        Ok((ty, size))
    } else {
        Err(format!("its length is not 1 to {MAX_PATTERN} bytes"))
    }
}

/// A table's address: hex (absolute), `"module"+hex`, `module+hex`, or a symbol. The
/// flag is set for a symbol, a name without a dot that is not a module.
fn parse_address(a: &str) -> Result<(Base, bool), String> {
    let expr = || format!("the address {a:?} is an expression dowser does not read");
    if a.is_empty() {
        return Err("it has no address".into());
    }
    let hex = if has_0x(a) { &a[2..] } else { a };
    if !hex.is_empty() && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return parse_hex(a)
            .map(|v| (Base::Abs(v), false))
            .map_err(|_| expr());
    }
    let (name, rest) = if let Some(q) = a.strip_prefix('"') {
        let end = q.find('"').ok_or_else(expr)?;
        (&q[..end], q[end + 1..].trim())
    } else {
        match a.split_once('+') {
            Some((n, _)) => (n.trim(), a[n.len()..].trim()),
            None => (a, ""),
        }
    };
    let offset = match rest.strip_prefix('+') {
        _ if rest.is_empty() => 0,
        Some(o) if !o.trim().is_empty() && o.trim().chars().all(|c| c.is_ascii_hexdigit()) => {
            parse_hex(o).map_err(|_| expr())?
        }
        _ => return Err(expr()),
    };
    if name.is_empty()
        || name
            .chars()
            .any(|c| "[]()*,+\"".contains(c) || c.is_control())
    {
        return Err(expr());
    }
    let symbol = !name.contains('.');
    Ok((
        Base::Module {
            name: name.into(),
            offset,
        },
        symbol,
    ))
}

fn parse_offset(s: &str) -> Option<i64> {
    let (neg, t) = split_sign(s.trim());
    let t = t.trim();
    if t.is_empty()
        || !(if has_0x(t) { &t[2..] } else { t })
            .chars()
            .all(|c| c.is_ascii_hexdigit())
    {
        return None;
    }
    let v = i64::try_from(parse_hex(t).ok()?).ok()?;
    Some(if neg { -v } else { v })
}

/// An entry to write: its base is absolute or `module+offset`.
pub struct Out<'a> {
    pub label: &'a str,
    pub group: &'a str,
    pub loc: &'a Location,
    pub ty: ValueType,
    pub size: usize,
}

/// Cheat Engine's name for a type, whether it is shown signed, and the length fields.
fn ce_type(ty: ValueType, size: usize) -> Option<(&'static str, Option<bool>, String)> {
    let int = |name, signed| Some((name, Some(signed), String::new()));
    match ty {
        ValueType::Int8 => int("Byte", true),
        ValueType::Uint8 => int("Byte", false),
        ValueType::Int16 => int("2 Bytes", true),
        ValueType::Uint16 => int("2 Bytes", false),
        ValueType::Int32 => int("4 Bytes", true),
        ValueType::Uint32 => int("4 Bytes", false),
        ValueType::Int64 | ValueType::Fixed => int("8 Bytes", true),
        ValueType::Uint64 => int("8 Bytes", false),
        ValueType::Float32 => Some(("Float", None, String::new())),
        ValueType::Float64 => Some(("Double", None, String::new())),
        ValueType::Utf8 => Some((
            "String",
            None,
            format!("<Length>{size}</Length><Unicode>0</Unicode>"),
        )),
        ValueType::Utf16 => Some((
            "String",
            None,
            format!("<Length>{}</Length><Unicode>1</Unicode>", size / 2),
        )),
        ValueType::Bytes => Some((
            "Array of byte",
            None,
            format!("<ByteLength>{size}</ByteLength>"),
        )),
        ValueType::All => None,
    }
}

/// Whether `write` can put the type in a table.
pub fn writable(ty: ValueType) -> bool {
    ce_type(ty, 1).is_some()
}

/// Text for an XML element: the five special characters escaped, characters XML 1.0
/// cannot hold dropped.
fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\t' | '\n' | '\r' => o.push(c),
            c if c.is_control() => {}
            c => o.push(c),
        }
    }
    o
}

fn hex_signed(v: i64) -> String {
    if v < 0 {
        format!("-{:X}", v.unsigned_abs())
    } else {
        format!("{v:X}")
    }
}

struct Writer {
    out: String,
    id: u32,
}

impl Writer {
    fn open(&mut self, depth: usize, label: &str) {
        let pad = "  ".repeat(depth);
        self.out.push_str(&format!(
            "{pad}<CheatEntry>\n{pad}  <ID>{}</ID>\n{pad}  <Description>\"{}\"</Description>\n",
            self.id,
            esc(label)
        ));
        self.id += 1;
    }

    fn line(&mut self, depth: usize, s: &str) {
        self.out.push_str(&"  ".repeat(depth));
        self.out.push_str(s);
        self.out.push('\n');
    }

    fn entry(&mut self, depth: usize, e: &Out) {
        let Some((vt, signed, extra)) = ce_type(e.ty, e.size) else {
            return;
        };
        self.open(depth, e.label);
        let d = depth + 1;
        if let Some(s) = signed {
            self.line(d, &format!("<ShowAsSigned>{}</ShowAsSigned>", u8::from(s)));
        }
        self.line(d, &format!("<VariableType>{vt}</VariableType>"));
        if !extra.is_empty() {
            self.line(d, &extra);
        }
        let addr = match &e.loc.base {
            Base::Module { name, offset } => format!("\"{}\"+{offset:X}", esc(name)),
            Base::Abs(a) => format!("{a:X}"),
            // The engine replaces these with their address first.
            Base::Var { .. } | Base::Named(_) => String::new(),
        };
        self.line(d, &format!("<Address>{addr}</Address>"));
        if !e.loc.offsets.is_empty() {
            self.line(d, "<Offsets>");
            // The offset applied last goes first in a table.
            for &o in e.loc.offsets.iter().rev() {
                self.line(d + 1, &format!("<Offset>{}</Offset>", hex_signed(o)));
            }
            self.line(d, "</Offsets>");
        }
        self.line(depth, "</CheatEntry>");
    }

    fn script(&mut self, depth: usize, s: &Script) {
        self.open(depth, &s.name);
        self.line(
            depth + 1,
            &format!("<VariableType>{SCRIPT_TYPE}</VariableType>"),
        );
        self.out.push_str(&"  ".repeat(depth + 1));
        self.out.push_str(&format!(
            "<AssemblerScript>{}</AssemblerScript>\n",
            esc(&s.script)
        ));
        self.line(depth, "</CheatEntry>");
    }
}

/// A table Cheat Engine opens: entries in the list's order, each group once, as a group
/// header where its first entry is, then the scripts.
pub fn write(entries: &[Out], scripts: &[Script]) -> String {
    let mut w = Writer {
        out: String::from(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<CheatTable CheatEngineTableVersion=\"45\">\n  <CheatEntries>\n",
        ),
        id: 0,
    };
    let mut done: Vec<&str> = Vec::new();
    for e in entries {
        if e.group.is_empty() {
            w.entry(2, e);
        } else if !done.contains(&e.group) {
            done.push(e.group);
            w.open(2, e.group);
            w.line(3, "<GroupHeader>1</GroupHeader>");
            w.line(3, "<CheatEntries>");
            for g in entries.iter().filter(|x| x.group == e.group) {
                w.entry(4, g);
            }
            w.line(3, "</CheatEntries>");
            w.line(2, "</CheatEntry>");
        }
    }
    for s in scripts {
        w.script(2, s);
    }
    w.out.push_str("  </CheatEntries>\n</CheatTable>\n");
    w.out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = include_str!("ct/sample.CT");

    fn module(name: &str, offset: u64) -> Base {
        Base::Module {
            name: name.into(),
            offset,
        }
    }

    fn find<'a>(t: &'a Table, label: &str) -> &'a Entry {
        t.entries
            .iter()
            .find(|e| e.label == label)
            .unwrap_or_else(|| panic!("no entry {label}"))
    }

    #[test]
    fn reads_the_sample_table() {
        let t = parse(SAMPLE.as_bytes()).unwrap();
        let gold = find(&t, "Gold");
        assert_eq!(
            gold.loc,
            Location {
                base: module("Game.exe", 0x123456),
                offsets: vec![],
            }
        );
        assert_eq!(
            (gold.ty, gold.size, gold.group.as_str()),
            (ValueType::Uint32, 4, "")
        );

        // <Offset>10</Offset><Offset>20</Offset><Offset>30</Offset>: 0x30 is applied first.
        let hp = find(&t, "Health");
        assert_eq!(hp.loc.base, module("UnityPlayer.dll", 0x1a2b3c));
        assert_eq!(hp.loc.offsets, vec![0x30, 0x20, 0x10]);
        assert_eq!(
            (hp.ty, hp.group.as_str()),
            (ValueType::Float32, "Player / Stats")
        );

        let name = find(&t, "Name");
        assert_eq!((name.ty, name.size), (ValueType::Utf16, 32));
        assert_eq!(name.loc.base, Base::Abs(0x7ff6a0001000));
        assert_eq!(name.group, "Player");
        let tag = find(&t, "Tag");
        assert_eq!((tag.ty, tag.size), (ValueType::Utf8, 10));
        let aob = find(&t, "Signature");
        assert_eq!((aob.ty, aob.size), (ValueType::Bytes, 6));
        assert_eq!(aob.loc.offsets, vec![-8]);
        assert_eq!(find(&t, "Lives").ty, ValueType::Int8);
        assert_eq!(find(&t, "Score").ty, ValueType::Int64);

        // An entry with children is itself an entry, and names its children's group.
        let inv = find(&t, "Inventory");
        assert_eq!(inv.group, "Player");
        let slot = find(&t, "Slot 1");
        assert_eq!(slot.group, "Player / Inventory");

        // A symbol is kept and reported; it never resolves.
        let sym = find(&t, "Ammo");
        assert_eq!(sym.loc.base, module("playerBase", 0x10));
        assert_eq!(t.report.unresolved, vec!["Ammo".to_string()]);

        assert_eq!(t.scripts.len(), 1);
        assert_eq!(t.scripts[0].name, "Infinite health");
        assert!(t.scripts[0].script.contains("[ENABLE]"));
        assert!(t.scripts[0].script.contains("registersymbol(playerBase)"));

        let skipped: Vec<(&str, &str)> = t
            .report
            .skipped
            .iter()
            .map(|s| (s.name.as_str(), s.reason.as_str()))
            .collect();
        assert_eq!(
            skipped,
            vec![
                ("Flags", "Binary (bit field) entries are not supported"),
                ("Speed", "the custom type \"Fixed16\" is not supported"),
                (
                    "Computed",
                    "the address \"[Game.exe+100]+8\" is an expression dowser does not read"
                ),
            ]
        );
        assert!(t.report.notes[0].contains("Lua"));
        assert_eq!(t.entries.len(), 11);
    }

    #[test]
    fn addresses() {
        let ok = |a: &str| parse_address(a).unwrap();
        assert_eq!(ok("7FF6A0001000"), (Base::Abs(0x7ff6a0001000), false));
        assert_eq!(ok("0x10"), (Base::Abs(0x10), false));
        assert_eq!(
            ok("\"My Game.exe\"+1A"),
            (module("My Game.exe", 0x1a), false)
        );
        assert_eq!(ok("game-x64.exe+10"), (module("game-x64.exe", 0x10), false));
        assert_eq!(ok("libgame.so"), (module("libgame.so", 0), false));
        assert_eq!(ok("hp_ptr"), (module("hp_ptr", 0), true));
        for bad in [
            "",
            "[a.exe+1]",
            "a.exe+1+2",
            "a.exe+x",
            "\"a.exe",
            "a.exe*2",
        ] {
            assert!(parse_address(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn refuses_entities_and_oversize() {
        let xxe = r#"<?xml version="1.0"?>
<!DOCTYPE CheatTable [<!ENTITY x SYSTEM "file:///etc/passwd">]>
<CheatTable><CheatEntries><CheatEntry><Description>&x;</Description></CheatEntry></CheatEntries></CheatTable>"#;
        assert!(parse(xxe.as_bytes()).is_err());
        let bomb =
            r#"<!DOCTYPE a [<!ENTITY a "aaaaaaaaaa"><!ENTITY b "&a;&a;&a;&a;&a;">]><CheatTable/>"#;
        assert!(parse(bomb.as_bytes()).is_err());
        assert!(parse(&vec![b' '; MAX_SIZE + 1]).is_err());
        assert!(parse(b"<other/>").is_err());
        assert!(parse(b"not xml").is_err());
    }

    #[test]
    fn deep_nesting_stops() {
        let n = MAX_DEPTH + 5;
        let mut x = String::from("<CheatTable><CheatEntries>");
        for i in 0..n {
            x += &format!(
                "<CheatEntry><Description>\"g{i}\"</Description><GroupHeader>1</GroupHeader><CheatEntries>"
            );
        }
        x += "<CheatEntry><Description>\"deep\"</Description><VariableType>4 Bytes</VariableType><Address>10</Address></CheatEntry>";
        for _ in 0..n {
            x += "</CheatEntries></CheatEntry>";
        }
        x += "</CheatEntries></CheatTable>";
        let t = parse(x.as_bytes()).unwrap();
        assert!(t.entries.is_empty());
        assert_eq!(t.report.skipped.len(), 1);
    }

    #[test]
    fn long_group_names_use_the_innermost() {
        let p = |v: &[&str]| group_name(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(p(&["A", "", "B"]), "A / B");
        assert_eq!(p(&["A very long parent group name", "Child"]), "Child");
        assert_eq!(p(&[&"x".repeat(40)]).len(), 32);
    }

    #[test]
    fn round_trip() {
        let t = parse(SAMPLE.as_bytes()).unwrap();
        let out: Vec<Out> = t
            .entries
            .iter()
            .map(|e| Out {
                label: &e.label,
                group: &e.group,
                loc: &e.loc,
                ty: e.ty,
                size: e.size,
            })
            .collect();
        let text = write(&out, &t.scripts);
        let back = parse(text.as_bytes()).unwrap();
        assert_eq!(back.scripts, t.scripts);
        assert_eq!(back.entries.len(), t.entries.len());
        // Groups are written where their first entry is, so the order may change.
        fn sorted(v: &[Entry]) -> Vec<&Entry> {
            let mut v: Vec<&Entry> = v.iter().collect();
            v.sort_by(|a, b| a.label.cmp(&b.label));
            v
        }
        for (a, b) in sorted(&back.entries).into_iter().zip(sorted(&t.entries)) {
            assert_eq!(
                (&a.label, &a.loc, a.ty, a.size),
                (&b.label, &b.loc, b.ty, b.size)
            );
            assert_eq!(a.group, b.group, "{}", a.label);
        }
        assert!(text.contains("<Offset>10</Offset>\n"));
        let first = text.find("<Offset>10<").unwrap();
        assert!(first < text.find("<Offset>30<").unwrap());
    }

    #[test]
    fn escapes_text() {
        let loc = Location {
            base: module("a.exe", 1),
            offsets: vec![],
        };
        let e = Out {
            label: "a <b> & \"c\"\u{1}",
            group: "",
            loc: &loc,
            ty: ValueType::Int32,
            size: 4,
        };
        let s = Script {
            name: "s".into(),
            script: "]]> <x> & y".into(),
        };
        let back = parse(write(&[e], std::slice::from_ref(&s)).as_bytes()).unwrap();
        assert_eq!(back.entries[0].label, "a <b> & \"c\"");
        assert_eq!(back.scripts, vec![s]);
    }
}
