//! Files in the data folder (`--data`): one folder per game, private to root.
//!
//! Names come from the API, so they are checked against a small character set and
//! never used as paths on their own.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

use serde::Serialize;

use crate::platform;

/// A character that is safe in a file name.
fn safe_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || " _.-".contains(c)
}

/// `[A-Za-z0-9 _.-]{1,64}`, not starting with a dot: safe as a file name.
pub fn check_name(name: &str) -> Result<&str, String> {
    let n = name.trim();
    let ok = (1..=64).contains(&n.len()) && !n.starts_with('.') && n.chars().all(safe_char);
    if ok {
        Ok(n)
    } else {
        Err(
            "names are 1 to 64 letters, digits, spaces, '_', '.' or '-', not starting with '.'"
                .into(),
        )
    }
}

/// A folder name for a game from its process name: unsafe characters become '_'.
pub fn game_folder(process: &str) -> String {
    let s: String = process
        .chars()
        .take(64)
        .map(|c| if safe_char(c) { c } else { '_' })
        .collect();
    let s = s.trim_start_matches('.');
    if s.is_empty() { "_".into() } else { s.into() }
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct FileInfo {
    pub name: String,
    pub size: u64,
    /// Seconds since 1970.
    pub modified: u64,
}

/// Files in `dir` ending in `ext`, by name; an absent folder has none.
pub fn list(dir: &Path, ext: &str) -> io::Result<Vec<FileInfo>> {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut out = Vec::new();
    for e in entries {
        let e = e?;
        let file = e.file_name();
        let Some(name) = file.to_str().and_then(|f| f.strip_suffix(ext)) else {
            continue;
        };
        if check_name(name).is_err() {
            continue;
        }
        let meta = e.metadata()?;
        if !meta.is_file() {
            continue;
        }
        out.push(FileInfo {
            name: name.into(),
            size: meta.len(),
            modified: meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs()),
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// Writes `path` through a temporary file and a rename, so a crash never leaves half a
/// file. Folders are created 0700 and the file 0600: it can name what a game keeps where.
pub fn write_private(
    path: &Path,
    write: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> io::Result<()> {
    write_checked(path, write, |_| Ok(()))
}

/// Like `write_private`, with `check` run on the written temporary file before the
/// rename: an error from it leaves no file.
pub fn write_checked(
    path: &Path,
    write: impl FnOnce(&mut dyn Write) -> io::Result<()>,
    check: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    platform::fs::private_dir(dir)?;
    // A name of its own per write, so two writes of the same file never share one.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let file = path.file_name().unwrap_or_default().to_string_lossy();
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let tmp: PathBuf = dir.join(format!(".{file}.{}.{n}.tmp", std::process::id()));
    let f = platform::fs::new_private_file(&tmp)?;
    let mut w = io::BufWriter::with_capacity(1 << 20, f);
    let res = write(&mut w)
        .and_then(|()| w.flush())
        .and_then(|()| w.get_ref().sync_all());
    drop(w);
    if let Err(e) = res.and_then(|()| check(&tmp)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(check_name(" run 1_a.b-c "), Ok("run 1_a.b-c"));
        for bad in ["", ".hidden", "../x", "a/b", "a\\b", &"x".repeat(65), "é"] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
        assert_eq!(game_folder("Game.exe"), "Game.exe");
        assert_eq!(game_folder("../a/b"), "_a_b");
        assert_eq!(game_folder(".."), "_");
    }

    #[test]
    fn writes_private_files_and_lists_them() {
        let dir = std::env::temp_dir().join(format!("dowser-files-{}", std::process::id()));
        let path = dir.join("game").join("a b.txt");
        write_private(&path, |w: &mut dyn Write| w.write_all(b"hello")).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"hello");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::write(dir.join("game").join(".x.txt"), b"").unwrap();
        let l = list(&dir.join("game"), ".txt").unwrap();
        assert_eq!(l.len(), 1);
        assert_eq!((l[0].name.as_str(), l[0].size), ("a b", 5));
        assert!(list(&dir.join("none"), ".txt").unwrap().is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn writes_of_the_same_file_do_not_mix() {
        let dir = std::env::temp_dir().join(format!("dowser-race-{}", std::process::id()));
        let path = dir.join("a.json");
        std::thread::scope(|s| {
            for b in *b"abcd" {
                let path = &path;
                s.spawn(move || {
                    for _ in 0..20 {
                        write_private(path, |w: &mut dyn Write| {
                            for _ in 0..64 {
                                w.write_all(&[b; 1024])?;
                                w.flush()?;
                            }
                            Ok(())
                        })
                        .unwrap();
                    }
                });
            }
        });
        let got = std::fs::read(&path).unwrap();
        assert_eq!(got.len(), 64 << 10);
        assert!(got.iter().all(|&c| c == got[0]));
        assert_eq!(
            std::fs::read_dir(&dir).unwrap().count(),
            1,
            "no temporary left"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
