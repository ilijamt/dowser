//! Parsing of `/proc/<pid>/maps`.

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
        // /dev/ are GPU and driver mappings: reading them can hang or fault.
        // [vvar*], [vdso], [vsyscall] are kernel-provided pages.
        self.read
            && self.write
            && !self.is_empty()
            && !self.path.starts_with("/dev/")
            && !self.path.starts_with("[vvar")
            && self.path != "[vdso]"
            && self.path != "[vsyscall]"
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
    fn skips_garbage() {
        assert!(parse_maps("nonsense\n\n12-zz rw-p 0 0 0").is_empty());
    }
}
