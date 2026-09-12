//! Parsing of `/proc/<pid>/maps`.

use serde::{Deserialize, Serialize};

/// A Cheat Engine-style three-state region option.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tri {
    Yes,
    No,
    #[default]
    Any,
}

impl Tri {
    fn allows(self, v: bool) -> bool {
        match self {
            Tri::Yes => v,
            Tri::No => !v,
            Tri::Any => true,
        }
    }
}

/// Which regions a first scan reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RegionFilter {
    pub writable: Tri,
    pub executable: Tri,
    pub copy_on_write: Tri,
}

impl Default for RegionFilter {
    fn default() -> Self {
        Self {
            writable: Tri::Yes,
            executable: Tri::Any,
            copy_on_write: Tri::Any,
        }
    }
}

/// A mapped file and the address range its mappings span.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Module {
    pub name: String,
    pub path: String,
    pub start: u64,
    pub end: u64,
}

/// Mapped files (shared libraries, and the .exe/.dll files Wine maps), by start address.
pub fn modules(regions: &[Region]) -> Vec<Module> {
    let mut out: Vec<Module> = Vec::new();
    for r in regions.iter().filter(|r| r.file_backed()) {
        match out.iter_mut().find(|m| m.path == r.path) {
            Some(m) => {
                m.start = m.start.min(r.start);
                m.end = m.end.max(r.end);
            }
            None => out.push(Module {
                name: r.path.rsplit('/').next().unwrap_or(&r.path).to_string(),
                path: r.path.clone(),
                start: r.start,
                end: r.end,
            }),
        }
    }
    out.sort_by_key(|m| m.start);
    out
}

/// `SizeOfImage` from a PE header (the first page of an .exe/.dll image in memory).
///
/// Wine maps only the header page of many PE images from the file and the sections as
/// anonymous memory, so /proc/<pid>/maps alone understates the module's range.
pub fn pe_image_size(header: &[u8]) -> Option<u64> {
    let u32_at = |o: usize| Some(u32::from_le_bytes(header.get(o..o + 4)?.try_into().ok()?));
    if header.get(..2)? != b"MZ" {
        return None;
    }
    let pe = u32_at(0x3c)? as usize;
    if header.get(pe..pe + 4)? != b"PE\0\0" {
        return None;
    }
    // Optional header after the 4-byte signature and 20-byte COFF header; SizeOfImage
    // sits at offset 56 in both PE32 and PE32+.
    let size = u32_at(pe + 24 + 56)?;
    (size > 0).then_some(size as u64)
}

/// The PE header's `Machine`: 0x8664 for x86-64, 0x14c for i386 (a 32-bit game).
pub fn pe_machine(header: &[u8]) -> Option<u16> {
    let pe = u32::from_le_bytes(header.get(0x3c..0x40)?.try_into().ok()?) as usize;
    if header.get(..2)? != b"MZ" || header.get(pe..pe + 4)? != b"PE\0\0" {
        return None;
    }
    Some(u16::from_le_bytes(
        header.get(pe + 4..pe + 6)?.try_into().ok()?,
    ))
}

pub fn is_pe(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    p.ends_with(".exe") || p.ends_with(".dll")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Region {
    pub start: u64,
    pub end: u64,
    pub read: bool,
    pub write: bool,
    pub exec: bool,
    pub shared: bool,
    pub offset: u64,
    pub path: String,
}

impl Region {
    pub fn len(&self) -> u64 {
        self.end - self.start
    }

    pub fn is_empty(&self) -> bool {
        self.end <= self.start
    }

    /// Readable and writable, minus mappings that are unsafe or pointless to read.
    pub fn scannable(&self) -> bool {
        self.matches(&RegionFilter::default())
    }

    /// Readable, passes `f`, and is not a mapping that is unsafe or pointless to read.
    pub fn matches(&self, f: &RegionFilter) -> bool {
        // /dev/ are GPU and driver mappings: reading them can hang or fault.
        // [vvar*], [vdso], [vsyscall] are kernel-provided pages.
        self.read
            && !self.is_empty()
            && !self.path.starts_with("/dev/")
            && !self.path.starts_with("[vvar")
            && self.path != "[vdso]"
            && self.path != "[vsyscall]"
            && f.writable.allows(self.write)
            && f.executable.allows(self.exec)
            && f.copy_on_write.allows(self.copy_on_write())
    }

    fn file_backed(&self) -> bool {
        self.path.starts_with('/') && !self.path.starts_with("/dev/")
    }

    /// Private file mappings, the Linux counterpart of Windows' copy-on-write pages. Wine
    /// maps a game's .exe and .dll files this way, so their static data is copy-on-write.
    pub fn copy_on_write(&self) -> bool {
        !self.shared && self.file_backed()
    }
}

/// Parses one maps line: `start-end perms offset dev inode   path`.
fn parse_line(line: &str) -> Option<Region> {
    // The first five fields are separated by single spaces; only the path is padded.
    let mut f = line.splitn(6, ' ');
    let (range, perms, offset) = (f.next()?, f.next()?, f.next()?);
    let _dev = f.next()?;
    let _inode = f.next()?;
    let path = f.next().unwrap_or("").trim_start().to_string();

    let (start, end) = range.split_once('-')?;
    let p = perms.as_bytes();
    if p.len() < 4 {
        return None;
    }
    Some(Region {
        start: u64::from_str_radix(start, 16).ok()?,
        end: u64::from_str_radix(end, 16).ok()?,
        read: p[0] == b'r',
        write: p[1] == b'w',
        exec: p[2] == b'x',
        shared: p[3] == b's',
        offset: u64::from_str_radix(offset, 16).ok()?,
        path,
    })
}

pub fn parse_maps(text: &str) -> Vec<Region> {
    text.lines().filter_map(parse_line).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAPS: &str = "\
55d0c0a00000-55d0c0a21000 rw-p 00000000 00:00 0                          [heap]
7f12a0000000-7f12a0021000 rw-s 00001000 00:05 1234                       /memfd:wine-mapping (deleted)
7f12b0000000-7f12b0100000 r-xp 00000000 08:01 42                         /usr/lib/libc.so.6
7f12c0000000-7f12c0001000 rw-s 10000000 00:06 77                         /dev/dri/renderD128
7ffd1e5fe000-7ffd1e602000 r--p 00000000 00:00 0                          [vvar]
7ffd1e602000-7ffd1e604000 r-xp 00000000 00:00 0                          [vdso]
7ffd1e700000-7ffd1e800000 rw-p 00000000 00:00 0
ffffffffff600000-ffffffffff601000 --xp 00000000 00:00 0                  [vsyscall]
";

    #[test]
    fn parses_fields() {
        let r = parse_maps(MAPS);
        assert_eq!(r.len(), 8);
        assert_eq!(r[0].start, 0x55d0c0a00000);
        assert_eq!(r[0].end, 0x55d0c0a21000);
        assert!(r[0].read && r[0].write && !r[0].exec && !r[0].shared);
        assert_eq!(r[0].path, "[heap]");
        assert!(r[1].shared);
        assert_eq!(r[1].offset, 0x1000);
        assert_eq!(r[1].path, "/memfd:wine-mapping (deleted)");
        assert_eq!(r[6].path, "");
        assert_eq!(r[7].end, 0xffffffffff601000);
    }

    #[test]
    fn filters_regions() {
        let names: Vec<_> = parse_maps(MAPS)
            .into_iter()
            .filter(Region::scannable)
            .map(|r| r.start)
            .collect();
        // heap, shared wine mapping, anonymous rw; not libc (ro), GPU, vvar, vdso, vsyscall.
        assert_eq!(names, vec![0x55d0c0a00000, 0x7f12a0000000, 0x7ffd1e700000]);
    }

    #[test]
    fn filters_by_protection() {
        let r = parse_maps(MAPS);
        let starts = |f: RegionFilter| -> Vec<u64> {
            r.iter()
                .filter(|x| x.matches(&f))
                .map(|x| x.start)
                .collect()
        };
        let exec_only = RegionFilter {
            writable: Tri::Any,
            executable: Tri::Yes,
            copy_on_write: Tri::Any,
        };
        // libc (r-x); not vdso, vsyscall.
        assert_eq!(starts(exec_only), vec![0x7f12b0000000]);
        let no_cow = RegionFilter {
            copy_on_write: Tri::No,
            ..RegionFilter::default()
        };
        assert_eq!(
            starts(no_cow),
            vec![0x55d0c0a00000, 0x7f12a0000000, 0x7ffd1e700000]
        );
        let cow_any_write = RegionFilter {
            writable: Tri::Any,
            executable: Tri::Any,
            copy_on_write: Tri::Yes,
        };
        assert_eq!(starts(cow_any_write), vec![0x7f12b0000000]);
    }

    #[test]
    fn groups_modules() {
        let maps = "\
1000-2000 r--p 00000000 08:01 1 /games/Game.exe
2000-3000 r-xp 00001000 08:01 1 /games/Game.exe
3000-4000 rw-p 00002000 08:01 1 /games/Game.exe
4000-5000 rw-p 00000000 00:00 0
5000-6000 r--p 00000000 08:01 2 /usr/lib/libc.so.6
6000-7000 rw-s 00000000 00:06 3 /dev/dri/card0
";
        let m = modules(&parse_maps(maps));
        assert_eq!(m.len(), 2);
        assert_eq!(
            (m[0].name.as_str(), m[0].start, m[0].end),
            ("Game.exe", 0x1000, 0x4000)
        );
        assert_eq!(m[1].name, "libc.so.6");
    }

    #[test]
    fn reads_pe_image_size() {
        let mut h = vec![0u8; 512];
        h[..2].copy_from_slice(b"MZ");
        h[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        h[0x80..0x84].copy_from_slice(b"PE\0\0");
        h[0x80 + 24 + 56..0x80 + 24 + 60].copy_from_slice(&0x2a000u32.to_le_bytes());
        assert_eq!(pe_image_size(&h), Some(0x2a000));
        h[0x80] = b'X';
        assert_eq!(pe_image_size(&h), None);
        assert_eq!(pe_image_size(b"MZ"), None);
        assert!(is_pe("/x/GameAssembly.DLL") && !is_pe("/usr/lib/libc.so.6"));
    }

    #[test]
    fn skips_garbage() {
        assert!(parse_maps("nonsense\n\n12-zz rw-p 0 0 0").is_empty());
    }
}
