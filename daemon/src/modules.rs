//! Modules of a process: the files it maps, PE images extended to their real size.

use crate::maps::Region;
use crate::memory::Memory;
use crate::value::fmt_addr;

/// A mapped file and the address range its mappings span.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Module {
    pub name: String,
    pub path: String,
    pub start: u64,
    pub end: u64,
    /// An executable image (PE or ELF), not a data file.
    pub image: bool,
}

/// Mapped files (shared libraries, and the .exe/.dll files Wine maps), by start address.
pub fn mapped_files(regions: &[Region]) -> Vec<Module> {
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
                image: false,
            }),
        }
    }
    out.sort_by_key(|m| m.start);
    out
}

/// What dowser needs from a PE header (the first page of an .exe/.dll image in memory).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pe {
    /// 0x8664 for x86-64, 0x14c for i386 (a 32-bit game).
    pub machine: u16,
    /// `SizeOfImage`, when set. Wine maps only the header page of many PE images from the
    /// file and the sections as anonymous memory, so /proc/<pid>/maps alone understates
    /// the module's range.
    pub image_size: Option<u64>,
}

pub fn pe_header(header: &[u8]) -> Option<Pe> {
    let u32_at = |o: usize| Some(u32::from_le_bytes(header.get(o..o + 4)?.try_into().ok()?));
    if header.get(..2)? != b"MZ" {
        return None;
    }
    let pe = u32_at(0x3c)? as usize;
    if header.get(pe..pe + 4)? != b"PE\0\0" {
        return None;
    }
    let machine = u16::from_le_bytes(header.get(pe + 4..pe + 6)?.try_into().ok()?);
    // Optional header after the 4-byte signature and 20-byte COFF header; SizeOfImage
    // sits at offset 56 in both PE32 and PE32+.
    let image_size = u32_at(pe + 24 + 56).filter(|&s| s > 0).map(u64::from);
    Some(Pe {
        machine,
        image_size,
    })
}

pub fn is_pe(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    p.ends_with(".exe") || p.ends_with(".dll")
}

/// Modules of the attached process, sorted by start, and its pointer size.
#[derive(Clone, Debug, Default)]
pub struct Modules {
    pub list: Vec<Module>,
    pub ptr_size: usize,
    /// Resolves named locations (IL2CPP games, `unity` feature).
    pub names: Option<std::sync::Arc<dyn crate::location::Names>>,
}

impl Modules {
    /// Mapped files of the process, PE images extended to their `SizeOfImage`. `process`
    /// is the short process name; its .exe decides the pointer size.
    pub fn load(mem: &dyn Memory, process: &str) -> std::io::Result<Self> {
        let mut out = Self {
            ptr_size: 8,
            ..Self::default()
        };
        for mut m in mapped_files(&mem.regions()?) {
            let mut header = [0u8; 4096];
            let n = mem.read_at(m.start, &mut header);
            let header = &header[..n];
            let pe = is_pe(&m.path) && header.starts_with(b"MZ");
            if pe && let Some(h) = pe_header(header) {
                if let Some(size) = h.image_size {
                    m.end = m.end.max(m.start + size);
                }
                let stem = m.name.rsplit_once('.').map_or(m.name.as_str(), |(s, _)| s);
                if (stem.eq_ignore_ascii_case(process) || m.name.eq_ignore_ascii_case(process))
                    && h.machine == 0x14c
                {
                    out.ptr_size = 4;
                }
            }
            m.image = pe || header.starts_with(b"\x7fELF");
            out.list.push(m);
        }
        Ok(out)
    }

    pub fn find(&self, name: &str) -> Option<&Module> {
        // Sorted by start, so the first match is the lowest one.
        self.list.iter().find(|m| m.name.eq_ignore_ascii_case(name))
    }

    /// Executable images, by start.
    pub fn images(&self) -> impl Iterator<Item = &Module> {
        self.list.iter().filter(|m| m.image)
    }

    /// `module+offset` for an address inside an executable image.
    pub fn static_name(&self, addr: u64) -> Option<String> {
        let m = self.images().find(|m| (m.start..m.end).contains(&addr))?;
        Some(format!("{}+{}", m.name, fmt_addr(addr - m.start)))
    }

    /// One image, `name` at `start..end` (`/g/name`), and the pointer size.
    #[cfg(test)]
    pub fn one(name: &str, start: u64, end: u64, ptr_size: usize) -> Self {
        Self {
            list: vec![Module {
                name: name.into(),
                path: format!("/g/{name}"),
                start,
                end,
                image: true,
            }],
            ptr_size,
            names: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::maps::parse_maps;
    use crate::memory::FakeMemory;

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
        let m = mapped_files(&parse_maps(maps));
        assert_eq!(m.len(), 2);
        assert_eq!(
            (m[0].name.as_str(), m[0].start, m[0].end),
            ("Game.exe", 0x1000, 0x4000)
        );
        assert_eq!(m[1].name, "libc.so.6");
    }

    #[test]
    fn reads_pe_header() {
        let mut h = vec![0u8; 512];
        h[..2].copy_from_slice(b"MZ");
        h[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        h[0x80..0x84].copy_from_slice(b"PE\0\0");
        h[0x84..0x86].copy_from_slice(&0x8664u16.to_le_bytes());
        h[0x80 + 24 + 56..0x80 + 24 + 60].copy_from_slice(&0x2a000u32.to_le_bytes());
        assert_eq!(
            pe_header(&h),
            Some(Pe {
                machine: 0x8664,
                image_size: Some(0x2a000)
            })
        );
        h[0x80] = b'X';
        assert_eq!(pe_header(&h), None);
        assert_eq!(pe_header(b"MZ"), None);
        assert!(is_pe("/x/GameAssembly.DLL") && !is_pe("/usr/lib/libc.so.6"));
    }

    #[test]
    fn pointer_size_from_the_exe() {
        let pe = |machine: u16| {
            let mut h = vec![0u8; 0x1000];
            h[..2].copy_from_slice(b"MZ");
            h[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
            h[0x80..0x84].copy_from_slice(b"PE\0\0");
            h[0x84..0x86].copy_from_slice(&machine.to_le_bytes());
            h
        };
        let mem = FakeMemory::new()
            .with_file(0x10000, pe(0x14c), "/g/Game.exe")
            .with_file(0x20000, pe(0x8664), "/g/Tool.exe")
            .with_file(0x30000, b"fonts".repeat(10), "/g/font.dat");
        let m = Modules::load(&mem, "Game").unwrap();
        assert_eq!(m.ptr_size, 4);
        let images: Vec<bool> = m.list.iter().map(|m| m.image).collect();
        assert_eq!(images, vec![true, true, false]);
        assert_eq!(Modules::load(&mem, "Tool").unwrap().ptr_size, 8);
        assert_eq!(m.static_name(0x30001), None, "data files are not images");
    }
}
