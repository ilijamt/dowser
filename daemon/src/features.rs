//! Optional features: each adds its own routes and status fields, and can be switched
//! off at start (`--disable`). `trace`, `catchers`, `scripts`, `speedhack` and `unrandomizer`
//! also need the `debugger` cargo feature.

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
    /// Auto Assembler scripts: kept, checked, enabled and disabled in the game.
    Scripts,
    /// The speedhack: the game's clocks at another speed.
    Speedhack,
    /// Random number functions made to return a chosen value (Unity IL2CPP methods).
    Unrandomizer,
    /// The classes of a Unity IL2CPP game.
    Unity,
    /// Asset names of Photon Quantum games (`engines/quantum.rs`), in the Unity browser.
    Quantum,
}

impl Feature {
    pub const ALL: [Feature; 10] = [
        Feature::Memory,
        Feature::Pointers,
        Feature::Files,
        Feature::Trace,
        Feature::Catchers,
        Feature::Scripts,
        Feature::Speedhack,
        Feature::Unrandomizer,
        Feature::Unity,
        Feature::Quantum,
    ];

    /// Its name in `--disable` and status `features`.
    pub fn name(self) -> String {
        use clap::ValueEnum;
        self.to_possible_value()
            .expect("no feature is skipped")
            .get_name()
            .to_owned()
    }

    /// The features it cannot work without.
    fn requires(self) -> &'static [Feature] {
        match self {
            Feature::Quantum => &[Feature::Unity],
            _ => &[],
        }
    }

    /// The features built on the `debugger` cargo feature and a platform `Tracee`.
    pub const DEBUGGER: &[Feature] = &[
        Feature::Trace,
        Feature::Catchers,
        Feature::Scripts,
        Feature::Speedhack,
        Feature::Unrandomizer,
    ];

    /// Whether this build has it.
    fn built(self) -> bool {
        cfg!(feature = "debugger") || !Self::DEBUGGER.contains(&self)
    }

    fn bit(self) -> u32 {
        1 << self as u8
    }
}

/// The features this daemon serves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Features(u32);

impl Features {
    /// Every feature built in, except `disabled` and those whose requirements are off;
    /// `files` only with a data folder.
    pub fn new(disabled: &[Feature], data: bool) -> Self {
        fn wanted(f: Feature, disabled: &[Feature], data: bool) -> bool {
            f.built()
                && !disabled.contains(&f)
                && (data || f != Feature::Files)
                && f.requires().iter().all(|&r| wanted(r, disabled, data))
        }
        let mut on = Self(0);
        for f in Feature::ALL {
            if wanted(f, disabled, data) {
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
    pub fn names(self) -> Vec<String> {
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
                "memory",
                "pointers",
                "files",
                "trace",
                "catchers",
                "scripts",
                "speedhack",
                "unrandomizer",
                "unity",
                "quantum",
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

    #[test]
    fn quantum_needs_unity_and_the_unrandomizer_does_not() {
        let f = Features::new(&[Feature::Unity], true);
        assert!(!f.has(Feature::Unity) && !f.has(Feature::Quantum));
        assert_eq!(f.has(Feature::Unrandomizer), cfg!(feature = "debugger"));
        assert_eq!(
            Features::new(&[], true).has(Feature::Unrandomizer),
            cfg!(feature = "debugger")
        );
        assert!(Features::new(&[], true).has(Feature::Quantum));
    }
}
