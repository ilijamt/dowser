//! Optional features: each adds its own routes and status fields, and can be switched
//! off at start (`--disable`). `trace` and `catchers` also need the `debugger` cargo
//! feature.

/// In the order status lists them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Feature {
    /// The memory viewer.
    Memory,
    /// Pointer scans and pointer tabs.
    Pointers,
    /// Saved address and pointer lists; needs `--data`.
    Files,
    /// Find what writes / accesses.
    Trace,
    /// Installing pointer catchers in the game's code.
    Catchers,
    /// The classes of a Unity IL2CPP game.
    Unity,
    /// Asset names of Photon Quantum games (`engines/quantum.rs`), in the Unity browser.
    Quantum,
}

impl Feature {
    pub const ALL: [Feature; 7] = [
        Feature::Memory,
        Feature::Pointers,
        Feature::Files,
        Feature::Trace,
        Feature::Catchers,
        Feature::Unity,
        Feature::Quantum,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Feature::Memory => "memory",
            Feature::Pointers => "pointers",
            Feature::Files => "files",
            Feature::Trace => "trace",
            Feature::Catchers => "catchers",
            Feature::Unity => "unity",
            Feature::Quantum => "quantum",
        }
    }

    /// Whether this build has it.
    fn built(self) -> bool {
        cfg!(feature = "debugger") || !matches!(self, Feature::Trace | Feature::Catchers)
    }

    fn bit(self) -> u8 {
        1 << self as u8
    }
}

/// The features this daemon serves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Features(u8);

impl Features {
    /// Every feature built in, except `disabled`; `files` only with a data folder.
    pub fn new(disabled: &[Feature], data: bool) -> Self {
        let mut on = Self(0);
        for f in Feature::ALL {
            if f.built() && !disabled.contains(&f) && (data || f != Feature::Files) {
                on.0 |= f.bit();
            }
        }
        on
    }

    pub fn has(self, f: Feature) -> bool {
        self.0 & f.bit() != 0
    }

    /// Whether every one of `fs` is on.
    pub fn has_all(self, fs: &[Feature]) -> bool {
        fs.iter().all(|&f| self.has(f))
    }

    /// Status `features`.
    pub fn names(self) -> Vec<&'static str> {
        Feature::ALL
            .into_iter()
            .filter(|&f| self.has(f))
            .map(Feature::name)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_need_a_data_folder() {
        let all = Features::new(&[], true);
        let expect: &[&str] = if cfg!(feature = "debugger") {
            &[
                "memory", "pointers", "files", "trace", "catchers", "unity", "quantum",
            ]
        } else {
            &["memory", "pointers", "files", "unity", "quantum"]
        };
        assert_eq!(all.names(), expect);
        assert!(!Features::new(&[], false).has(Feature::Files));
        let some = Features::new(&[Feature::Trace, Feature::Memory], true);
        assert!(!some.has(Feature::Trace) && !some.has(Feature::Memory));
        assert!(some.has_all(&[Feature::Files, Feature::Pointers]));
    }
}
