//! Modules of a process: the files it maps, PE and ELF images extended to their real size.

pub mod exports;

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

/// An executable image's format: PE (Windows, under Wine) or ELF (Linux).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Pe,
    Elf,
}

/// What dowser needs from an image's header (the first page of it in memory).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    pub format: Format,
    /// False for a 32-bit image (PE `Machine` 0x14c, ELF class 1).
    pub bits64: bool,
    /// The image's extent from its first mapped byte, when known. Wine maps only the
    /// header page of many PE images from the file and the sections as anonymous memory,
    /// and an ELF's `.bss` is anonymous too, so /proc/<pid>/maps alone understates it.
    pub size: Option<u64>,
    /// Writable data (PE sections, ELF `PT_LOAD` segments with `PF_W`), as offsets from
    /// the image's first mapped byte.
    pub writable: Vec<(u64, u64)>,
}

fn u16_at(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?))
}
fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}
fn u64_at(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(o..o + 8)?.try_into().ok()?))
}

/// The image format its first bytes claim, by magic alone.
fn format_of(page: &[u8]) -> Option<Format> {
    if page.starts_with(b"MZ") {
        Some(Format::Pe)
    } else if page.starts_with(b"\x7fELF") {
        Some(Format::Elf)
    } else {
        None
    }
}

/// The header of a PE or ELF image, from its first page.
pub fn header(page: &[u8]) -> Option<Header> {
    match format_of(page)? {
        Format::Pe => pe_header(page),
        Format::Elf => elf_header(page),
    }
}

/// A PE image's link time (COFF `TimeDateStamp`): it changes with every build, so it
/// tells game versions apart.
pub fn pe_stamp(h: &[u8]) -> Option<u32> {
    let pe = u32_at(h, 0x3c)? as usize;
    (h.get(pe..pe + 4)? == b"PE\0\0").then_some(())?;
    u32_at(h, pe + 8)
}

fn pe_header(h: &[u8]) -> Option<Header> {
    let pe = u32_at(h, 0x3c)? as usize;
    if h.get(pe..pe + 4)? != b"PE\0\0" {
        return None;
    }
    let machine = u16_at(h, pe + 4)?;
    // Optional header after the 4-byte signature and 20-byte COFF header; SizeOfImage
    // sits at offset 56 in both PE32 and PE32+.
    let size = u32_at(h, pe + 24 + 56).filter(|&s| s > 0).map(u64::from);
    let count = u16_at(h, pe + 6)? as usize;
    let first = pe + 24 + u16_at(h, pe + 20)? as usize;
    let writable = (0..count)
        .map_while(|i| {
            let s = first + 40 * i;
            let size = u32_at(h, s + 8)? as u64;
            let rva = u32_at(h, s + 12)? as u64;
            Some((u32_at(h, s + 36)?, rva, rva + size))
        })
        // IMAGE_SCN_MEM_WRITE
        .filter(|&(flags, ..)| flags & 0x8000_0000 != 0)
        .map(|(_, a, b)| (a, b))
        .collect();
    Some(Header {
        format: Format::Pe,
        bits64: machine != 0x14c,
        size,
        writable,
    })
}

/// ELF program headers. Section headers lie outside every `PT_LOAD` segment (and are
/// often stripped), but the program headers are mapped with the first segment, so the
/// loadable segments are read from there.
fn elf_header(h: &[u8]) -> Option<Header> {
    const PT_LOAD: u32 = 1;
    const PF_W: u32 = 2;
    const PAGE: u64 = 0x1000;
    let bits64 = match h.get(4)? {
        1 => false,
        2 => true,
        _ => return None,
    };
    if !bits64 {
        // Only the class matters for a 32-bit ELF: dowser reads its pointers as 4 bytes.
        return Some(Header {
            format: Format::Elf,
            bits64,
            size: None,
            writable: Vec::new(),
        });
    }
    let phoff = u64_at(h, 0x20)? as usize;
    let phentsize = u16_at(h, 0x36)? as usize;
    let phnum = u16_at(h, 0x38)? as usize;
    if phentsize < 56 {
        return None;
    }
    let loads: Vec<(u32, u64, u64)> = (0..phnum)
        .map_while(|i| {
            let p = phoff.checked_add(i * phentsize)?;
            let vaddr = u64_at(h, p + 16)?;
            Some((
                u32_at(h, p)?,
                u32_at(h, p + 4)?,
                vaddr,
                vaddr.checked_add(u64_at(h, p + 40)?)?,
            ))
        })
        .filter(|&(ty, ..)| ty == PT_LOAD)
        .map(|(_, flags, start, end)| (flags, start, end))
        .collect();
    // The first mapped byte is the lowest segment's page: vaddr 0 for a shared library,
    // the link address for a non-PIE executable.
    let base = loads.iter().map(|&(_, v, _)| v).min()? / PAGE * PAGE;
    let end = loads.iter().map(|&(.., e)| e).max()?;
    Some(Header {
        format: Format::Elf,
        bits64,
        size: Some((end - base).div_ceil(PAGE) * PAGE),
        writable: loads
            .iter()
            .filter(|&&(flags, ..)| flags & PF_W != 0)
            .map(|&(_, a, b)| (a - base, b - base))
            .collect(),
    })
}

/// An image's header, read from its first page in memory.
pub fn read_header(mem: &dyn Memory, start: u64) -> Option<Header> {
    let mut page = [0u8; 4096];
    let n = mem.read_at(start, &mut page);
    header(&page[..n])
}

pub fn is_pe(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    p.ends_with(".exe") || p.ends_with(".dll")
}

/// IL2CPP's module on either platform (`Modules::game_assembly`), as a name for
/// `Modules::has`.
pub const GAME_ASSEMBLY: &str = "GameAssembly";
const GAME_ASSEMBLY_FILES: [&str; 2] = ["GameAssembly.dll", "GameAssembly.so"];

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
            let mut page = [0u8; 4096];
            let n = mem.read_at(m.start, &mut page);
            let page = &page[..n];
            // An image by its magic; a PE one only in a file named as one (Wine maps
            // other files too).
            m.image = format_of(page).is_some_and(|f| f == Format::Elf || is_pe(&m.path));
            if m.image
                && let Some(h) = header(page)
            {
                if let Some(size) = h.size {
                    m.end = m.end.max(m.start + size);
                }
                let stem = m.name.rsplit_once('.').map_or(m.name.as_str(), |(s, _)| s);
                if (stem.eq_ignore_ascii_case(process) || m.name.eq_ignore_ascii_case(process))
                    && !h.bits64
                {
                    out.ptr_size = 4;
                }
            }
            out.list.push(m);
        }
        Ok(out)
    }

    /// IL2CPP's module: `GameAssembly.dll` (Proton) or `GameAssembly.so` (native Linux).
    pub fn game_assembly(&self) -> Option<&Module> {
        GAME_ASSEMBLY_FILES.iter().find_map(|n| self.find(n))
    }

    /// Whether the module `name` is loaded; `GAME_ASSEMBLY` stands for either file.
    pub fn has(&self, name: &str) -> bool {
        if name == GAME_ASSEMBLY {
            self.game_assembly().is_some()
        } else {
            self.find(name).is_some()
        }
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

/// An ELF64 header page with `PT_LOAD` segments `(flags, vaddr, filesz, memsz)`, file
/// offsets equal to their addresses.
#[cfg(test)]
pub fn elf(loads: &[(u32, u64, u64, u64)]) -> Vec<u8> {
    let mut h = vec![0u8; 4096];
    h[..4].copy_from_slice(b"\x7fELF");
    h[4] = 2; // ELFCLASS64
    h[5] = 1; // little-endian
    h[6] = 1;
    h[0x10..0x12].copy_from_slice(&3u16.to_le_bytes()); // ET_DYN
    h[0x12..0x14].copy_from_slice(&0x3eu16.to_le_bytes()); // x86-64
    h[0x20..0x28].copy_from_slice(&0x40u64.to_le_bytes());
    h[0x36..0x38].copy_from_slice(&56u16.to_le_bytes());
    h[0x38..0x3a].copy_from_slice(&(loads.len() as u16).to_le_bytes());
    for (i, &(flags, vaddr, filesz, memsz)) in loads.iter().enumerate() {
        let p = 0x40 + 56 * i;
        h[p..p + 4].copy_from_slice(&1u32.to_le_bytes());
        h[p + 4..p + 8].copy_from_slice(&flags.to_le_bytes());
        for (o, v) in [
            (8, vaddr),
            (16, vaddr),
            (24, vaddr),
            (32, filesz),
            (40, memsz),
        ] {
            h[p + o..p + o + 8].copy_from_slice(&v.to_le_bytes());
        }
    }
    h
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
            header(&h),
            Some(Header {
                format: Format::Pe,
                bits64: true,
                size: Some(0x2a000),
                writable: vec![],
            })
        );
        h[0x80] = b'X';
        assert_eq!(header(&h), None);
        assert_eq!(header(b"MZ"), None);
        assert!(is_pe("/x/GameAssembly.DLL") && !is_pe("/usr/lib/libc.so.6"));
    }

    #[test]
    fn reads_elf_program_headers() {
        // Code at 0, then data at 0x3000 whose .bss runs past the file to 0x5800.
        let h = elf(&[(5, 0, 0x2000, 0x2000), (6, 0x3000, 0x800, 0x2800)]);
        assert_eq!(
            header(&h),
            Some(Header {
                format: Format::Elf,
                bits64: true,
                size: Some(0x6000),
                writable: vec![(0x3000, 0x5800)],
            })
        );
        // A non-PIE executable linked at 0x400000: offsets from its first page.
        let h = elf(&[(5, 0x40_0000, 0x1000, 0x1000), (6, 0x40_1010, 0x10, 0x100)]);
        let e = header(&h).unwrap();
        assert_eq!((e.size, e.writable), (Some(0x2000), vec![(0x1010, 0x1110)]));
        let mut h32 = h.clone();
        h32[4] = 1;
        assert!(!header(&h32).unwrap().bits64);
        assert_eq!(header(&h[..0x20]), None, "cut short");
    }

    #[test]
    fn extends_elf_modules_over_bss() {
        let mut image = elf(&[(5, 0, 0x1000, 0x1000), (6, 0x1000, 0x10, 0x2000)]);
        image.extend([0u8; 0x10]);
        let mem = FakeMemory::new()
            .with_file(0x10000, image, "/g/GameAssembly.so")
            .with_region(0x11010, vec![0; 0x1ff0])
            .with_file(0x20000, elf(&[(5, 0, 0x1000, 0x1000)]), "/g/Game.x86_64");
        let m = Modules::load(&mem, "Game.x86_64").unwrap();
        let ga = m.game_assembly().unwrap();
        assert_eq!((ga.start, ga.end), (0x10000, 0x13000));
        assert_eq!(
            m.static_name(0x12000).as_deref(),
            Some("GameAssembly.so+0x2000")
        );
        assert!(m.has(GAME_ASSEMBLY) && !m.has("GameAssembly.dll"));
        assert_eq!(m.ptr_size, 8);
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
