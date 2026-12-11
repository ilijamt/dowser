//! The knowledge base: per-game notes kept with the saved lists, the game version they
//! were written for, and (`repo`) a shared repository to download them from and upload
//! them to.
//!
//! A game's pack is its folder in the data folder: `notes.md`, `pack.json`, `watch/*.json`
//! and `pointers/*.txt`. Saved results (`scans/`) hold addresses of one run and are never
//! shared.

#[cfg(feature = "repo")]
pub mod repo;

use serde::{Deserialize, Serialize};

use crate::engine::saved::Kind;
use crate::files;
use crate::memory::Memory;
use crate::modules::{self, Modules};

/// Largest notes file: under the API's 64 KB body limit with room for JSON escapes.
pub const NOTES_MAX: usize = 48 << 10;
/// Largest file shared through the repository: a pointer list of about 20 000 paths.
pub const FILE_MAX: u64 = 1 << 20;
/// At most this many files in one upload or download.
pub const FILES_MAX: usize = 256;

pub const NOTES: &str = "notes.md";
pub const PACK: &str = "pack.json";

/// `pack.json`: which game and build a pack was written for.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pack {
    pub game: String,
    /// `fingerprint` of the game when the notes were last saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    /// Seconds since 1970.
    #[serde(default)]
    pub updated: u64,
    /// Where it was written: `platform` tags, as `linux proton`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
}

/// Tags a notes section may carry (`## Title [proton]`): the OS dowser runs on, and how
/// the game runs there.
pub const PLATFORM_TAGS: [&str; 5] = ["linux", "windows", "macos", "proton", "native"];

/// Where the game runs now: dowser's OS, and `proton` for a Windows game on another OS
/// (Proton or Wine), else `native`.
pub fn platform(mem: &dyn Memory, mods: &Modules, process: &str) -> Vec<&'static str> {
    let os = match std::env::consts::OS {
        "windows" => "windows",
        "macos" => "macos",
        _ => "linux",
    };
    let pe = mods.images().any(|m| {
        let stem = m.name.rsplit_once('.').map_or(m.name.as_str(), |(s, _)| s);
        let main = stem.eq_ignore_ascii_case(process) || m.name.eq_ignore_ascii_case(process);
        if !main {
            return false;
        }
        let mut page = [0u8; 4096];
        let n = mem.read_at(m.start, &mut page);
        modules::pe_stamp(&page[..n]).is_some()
    });
    vec![
        os,
        if pe && os != "windows" {
            "proton"
        } else {
            "native"
        },
    ]
}

/// A section title and its platform tags: `Shells [proton]` is `Shells`, `[proton]`.
/// Brackets holding anything but known tags are part of the title.
pub fn title_tags(title: &str) -> (&str, Vec<&str>) {
    if let Some(open) = title.rfind('[')
        && title.ends_with(']')
    {
        let tags: Vec<&str> = title[open + 1..title.len() - 1]
            .split([' ', ','])
            .filter(|t| !t.is_empty())
            .collect();
        if !tags.is_empty()
            && tags
                .iter()
                .all(|t| PLATFORM_TAGS.contains(&t.to_ascii_lowercase().as_str()))
        {
            return (title[..open].trim_end(), tags);
        }
    }
    (title, Vec::new())
}

/// Whether a section titled so applies on `platform`: every tag it carries matches.
pub fn applies(title: &str, platform: &[&str]) -> bool {
    title_tags(title)
        .1
        .iter()
        .all(|t| platform.iter().any(|p| p.eq_ignore_ascii_case(t)))
}

/// A shareable file of a pack, by its path inside the game's folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum File {
    Notes,
    /// A saved list: its kind and name.
    List(Kind, String),
}

/// The kinds of saved lists a pack shares.
pub const LISTS: [Kind; 2] = [Kind::Watch, Kind::Pointers];

impl File {
    /// `notes.md`, `watch/<name>.json`, `pointers/<name>.txt`; anything else (other
    /// folders, unsafe names, `pack.json`) is not a shareable file.
    pub fn parse(rel: &str) -> Option<Self> {
        if rel == NOTES {
            return Some(File::Notes);
        }
        let (dir, file) = rel.split_once('/')?;
        let kind = LISTS.into_iter().find(|k| k.folder() == dir)?;
        let name = file.strip_suffix(kind.ext())?;
        (files::check_name(name).ok()? == name).then(|| File::List(kind, name.into()))
    }

    pub fn rel(&self) -> String {
        match self {
            File::Notes => NOTES.into(),
            File::List(kind, name) => format!("{}/{name}{}", kind.folder(), kind.ext()),
        }
    }
}

/// The game's version: the link time and size of its executable and, for a Unity IL2CPP
/// game, of `GameAssembly` (whose `.exe` is a launcher that rarely changes). An ELF image
/// has no link time, so only its size counts. None when no such image is mapped.
pub fn fingerprint(mem: &dyn Memory, mods: &Modules, process: &str) -> Option<String> {
    let ga = mods.game_assembly().map(|m| m.start);
    let parts: Vec<String> = mods
        .images()
        .filter(|m| {
            let stem = m.name.rsplit_once('.').map_or(m.name.as_str(), |(s, _)| s);
            Some(m.start) == ga
                || stem.eq_ignore_ascii_case(process)
                || m.name.eq_ignore_ascii_case(process)
        })
        .map(|m| {
            let mut page = [0u8; 4096];
            let n = mem.read_at(m.start, &mut page);
            match modules::pe_stamp(&page[..n]) {
                Some(t) => format!("{} {t:08x} {:x}", m.name, m.end - m.start),
                None => format!("{} {:x}", m.name, m.end - m.start),
            }
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join("; "))
}

/// Longest summary `attach` shows; a longer one is cut with a pointer to the rest.
pub const SUMMARY_MAX: usize = 2048;

/// The section a `## ` heading line names.
fn heading(line: &str) -> Option<&str> {
    line.strip_prefix("## ").map(str::trim)
}

/// Notes in two parts: the summary (the text before the first `## ` heading, without a
/// leading `# ` title), which `attach` shows, and the sections, read on request.
pub struct Outline<'a> {
    pub summary: &'a str,
    pub sections: Vec<&'a str>,
}

/// Byte offsets of each `## ` line, and the end.
fn section_starts(text: &str) -> Vec<usize> {
    let mut at = 0;
    let mut out = Vec::new();
    for line in text.split_inclusive('\n') {
        if heading(line).is_some() {
            out.push(at);
        }
        at += line.len();
    }
    out
}

pub fn outline(text: &str) -> Outline<'_> {
    let starts = section_starts(text);
    let head = &text[..starts.first().copied().unwrap_or(text.len())];
    let head = match head.trim_start().strip_prefix("# ") {
        Some(rest) => rest.split_once('\n').map_or("", |(_, r)| r),
        None => head,
    };
    Outline {
        summary: head.trim(),
        sections: starts
            .iter()
            .filter_map(|&i| heading(text[i..].lines().next()?))
            .collect(),
    }
}

/// Section `name` (case ignored), from its heading to the next one.
pub fn section<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let starts = section_starts(text);
    starts.iter().enumerate().find_map(|(k, &i)| {
        let h = heading(text[i..].lines().next()?)?;
        let name = name.trim();
        (h.eq_ignore_ascii_case(name) || title_tags(h).0.eq_ignore_ascii_case(name)).then(|| {
            let end = starts.get(k + 1).copied().unwrap_or(text.len());
            text[i..end].trim_end()
        })
    })
}

/// `add` put into `text`: a section with the same `## ` heading (case ignored, tags
/// included, so `## Shells` never replaces `## Shells [proton]`) replaces it, anything
/// else goes at the end.
pub fn put_section(text: &str, add: &str) -> String {
    let add = add.trim();
    if let Some(name) = add.lines().next().and_then(heading) {
        let starts = section_starts(text);
        for (k, &i) in starts.iter().enumerate() {
            if text[i..]
                .lines()
                .next()
                .and_then(heading)
                .is_some_and(|h| h.eq_ignore_ascii_case(name))
            {
                let end = starts.get(k + 1).copied().unwrap_or(text.len());
                let old = text[i..end].trim_end();
                return format!("{}{add}{}", &text[..i], &text[i + old.len()..]);
            }
        }
    }
    if text.trim().is_empty() {
        add.to_string()
    } else {
        format!("{}\n\n{add}", text.trim_end())
    }
}

/// `summary` put in place of the notes' summary, keeping the title and the sections.
pub fn put_summary(text: &str, summary: &str) -> String {
    let rest = &text[section_starts(text).first().copied().unwrap_or(text.len())..];
    let title = text
        .trim_start()
        .starts_with("# ")
        .then(|| text.trim_start().lines().next().unwrap_or_default());
    let parts: Vec<&str> = [title.unwrap_or(""), summary.trim(), rest.trim_end()]
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect();
    parts.join("\n\n")
}

/// Git's id of a file's contents (`git hash-object`), to compare a local file with the
/// repository's without downloading it.
#[cfg(feature = "repo")]
pub fn blob_sha(bytes: &[u8]) -> String {
    let mut h = sha1_smol::Sha1::new();
    h.update(format!("blob {}\0", bytes.len()).as_bytes());
    h.update(bytes);
    h.digest().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::FakeMemory;

    #[test]
    fn pack_paths() {
        assert_eq!(File::parse("notes.md"), Some(File::Notes));
        assert_eq!(
            File::parse("watch/run 1.json"),
            Some(File::List(Kind::Watch, "run 1".into()))
        );
        assert_eq!(
            File::List(Kind::Pointers, "hp".into()).rel(),
            "pointers/hp.txt"
        );
        for bad in [
            "pack.json",
            "scans/a.scan",
            "watch/a.txt",
            "watch/.a.json",
            "watch/a/b.json",
            "watch/../a.json",
            "x/notes.md",
        ] {
            assert_eq!(File::parse(bad), None, "{bad}");
        }
    }

    fn pe(stamp: u32) -> Vec<u8> {
        let mut h = vec![0u8; 0x1000];
        h[..2].copy_from_slice(b"MZ");
        h[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        h[0x80..0x84].copy_from_slice(b"PE\0\0");
        h[0x84..0x86].copy_from_slice(&0x8664u16.to_le_bytes());
        h[0x88..0x8c].copy_from_slice(&stamp.to_le_bytes());
        h
    }

    #[test]
    fn fingerprints_the_exe_and_game_assembly() {
        let mem = FakeMemory::new()
            .with_file(0x10000, pe(0x5f00_0001), "/g/Game.exe")
            .with_file(0x20000, pe(0x6000_0002), "/g/GameAssembly.dll")
            .with_file(0x30000, pe(0x7000_0003), "/w/kernel32.dll");
        let mods = Modules::load(&mem, "Game").unwrap();
        assert_eq!(
            fingerprint(&mem, &mods, "Game").as_deref(),
            Some("Game.exe 5f000001 1000; GameAssembly.dll 60000002 1000")
        );
        assert_eq!(
            fingerprint(&mem, &mods, "Other"),
            Some("GameAssembly.dll 60000002 1000".into())
        );
        let none = FakeMemory::new().with_file(0x10000, pe(1), "/w/kernel32.dll");
        let mods = Modules::load(&none, "Game").unwrap();
        assert_eq!(fingerprint(&none, &mods, "Game"), None);
    }

    const NOTES: &str = "# Game\n\nUnity, use Fixed.\n\n## HP\nat +0x50\n\n## Gold\nnot found\n";

    #[test]
    fn notes_have_a_summary_and_sections() {
        let o = outline(NOTES);
        assert_eq!(o.summary, "Unity, use Fixed.");
        assert_eq!(o.sections, ["HP", "Gold"]);
        assert_eq!(section(NOTES, "hp"), Some("## HP\nat +0x50"));
        assert_eq!(section(NOTES, "gold"), Some("## Gold\nnot found"));
        assert_eq!(section(NOTES, "Cogs"), None);
        let plain = outline("just text");
        assert_eq!((plain.summary, plain.sections.len()), ("just text", 0));
    }

    #[test]
    fn sections_for_a_platform() {
        assert_eq!(title_tags("Shells [proton]"), ("Shells", vec!["proton"]));
        assert_eq!(
            title_tags("Cogs [linux, native]"),
            ("Cogs", vec!["linux", "native"])
        );
        assert_eq!(title_tags("Array [0]"), ("Array [0]", vec![]));
        let deck = ["linux", "proton"];
        assert!(applies("HP", &deck));
        assert!(applies("Shells [Proton]", &deck));
        assert!(!applies("Cogs [linux native]", &deck));
        assert!(!applies("Cogs [windows]", &deck));
        let t = "## Shells [proton]\ncatch rsi\n## Shells [windows]\nother\n";
        assert_eq!(
            section(t, "shells [windows]"),
            Some("## Shells [windows]\nother")
        );
        assert_eq!(section(t, "Shells"), Some("## Shells [proton]\ncatch rsi"));
    }

    #[test]
    fn sections_and_the_summary_are_replaced_in_place() {
        let t = put_section(NOTES, "## hp\nat +0x58 since the update");
        assert_eq!(
            t,
            "# Game\n\nUnity, use Fixed.\n\n## hp\nat +0x58 since the update\n\n## Gold\nnot found\n"
        );
        let t = put_section(NOTES, "## Cogs\nscan 8 Bytes");
        assert!(t.ends_with("not found\n\n## Cogs\nscan 8 Bytes"), "{t}");
        assert_eq!(put_section("", "## A\nb"), "## A\nb");
        let t = put_summary(NOTES, "Quantum game.");
        assert_eq!(
            t,
            "# Game\n\nQuantum game.\n\n## HP\nat +0x50\n\n## Gold\nnot found"
        );
        assert_eq!(put_summary("## A\nb", "S"), "S\n\n## A\nb");
    }

    #[test]
    fn untagged_append_keeps_a_tagged_section() {
        let t = "## Shells [proton]\nproton way\n";
        let out = put_section(t, "## Shells\nanywhere");
        assert!(out.contains("proton way"), "tagged section lost: {out}");
        assert!(out.ends_with("## Shells\nanywhere"), "{out}");
        let out = put_section(t, "## shells [PROTON]\nnew");
        assert_eq!(out, "## shells [PROTON]\nnew\n");
    }

    #[cfg(feature = "repo")]
    #[test]
    fn blob_ids_match_git() {
        // `printf hello | git hash-object --stdin`
        assert_eq!(
            blob_sha(b"hello"),
            "b6fc4c620b67d95f953a5c1c1230aaab5db5a1b0"
        );
    }
}
