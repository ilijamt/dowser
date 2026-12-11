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
    /// The shared knowledge repository: game packs downloaded and uploaded. On when
    /// `--repo` names one (main enables it then).
    Repo,
    /// Find what writes / accesses.
    Trace,
    /// Installing pointer catchers in the game's code.
    Catchers,
    /// Auto Assembler scripts: kept, checked, enabled and disabled in the game.
    Scripts,
    /// The speedhack: the game's clocks at another speed.
    Speedhack,
    /// Random number functions made to return a chosen value: Unity IL2CPP methods, Photon
    /// Quantum's `RNGSession` (with `quantum`) and the C runtime's `rand`.
    Unrandomizer,
    /// The classes of a Unity IL2CPP game.
    Unity,
    /// Asset names of Photon Quantum games (`engines/quantum.rs`), in the Unity browser.
    Quantum,
    /// The MCP endpoint (`/mcp`) for AI agents. Opt-in: on only with `--enable`.
    Mcp,
    /// MCP tools that change the game's code (catchers, scripts, speedhack,
    /// unrandomizer). Opt-in like `mcp`.
    McpInject,
}

impl Feature {
    pub const ALL: [Feature; 13] = [
        Feature::Memory,
        Feature::Pointers,
        Feature::Files,
        Feature::Repo,
        Feature::Trace,
        Feature::Catchers,
        Feature::Scripts,
        Feature::Speedhack,
        Feature::Unrandomizer,
        Feature::Unity,
        Feature::Quantum,
        Feature::Mcp,
        Feature::McpInject,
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
            Feature::McpInject => &[Feature::Mcp],
            Feature::Repo => &[Feature::Files],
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

    /// Off unless asked for (`--enable`): letting an AI agent drive the game is a choice,
    /// and `repo` needs a repository to talk to.
    fn opt_in(self) -> bool {
        matches!(self, Feature::Mcp | Feature::McpInject | Feature::Repo)
    }

    /// Whether this build has it.
    fn built(self) -> bool {
        match self {
            Feature::Mcp => return cfg!(feature = "mcp"),
            Feature::Repo => return cfg!(feature = "repo"),
            Feature::McpInject => return cfg!(all(feature = "mcp", feature = "debugger")),
            _ => {}
        }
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
    /// Every feature built in, except `disabled`, opt-in ones and those whose
    /// requirements are off; `files` only with a data folder.
    pub fn new(disabled: &[Feature], data: bool) -> Self {
        Self::with(&[], disabled, data)
    }

    /// As `new`, with the opt-in features in `enabled` (`--enable`) on as well.
    pub fn with(enabled: &[Feature], disabled: &[Feature], data: bool) -> Self {
        let wanted = |f: Feature| {
            fn ok(f: Feature, enabled: &[Feature], disabled: &[Feature], data: bool) -> bool {
                f.built()
                    && !disabled.contains(&f)
                    && (!f.opt_in() || enabled.contains(&f))
                    && (data || f != Feature::Files)
                    && f.requires().iter().all(|&r| ok(r, enabled, disabled, data))
            }
            ok(f, enabled, disabled, data)
        };
        let mut on = Self(0);
        for f in Feature::ALL {
            if wanted(f) {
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
    fn mcp_is_opt_in() {
        assert!(!Features::new(&[], true).has(Feature::Mcp));
        let on = Features::with(&[Feature::Mcp, Feature::McpInject], &[], false);
        assert_eq!(on.has(Feature::Mcp), cfg!(feature = "mcp"));
        assert_eq!(
            on.has(Feature::McpInject),
            cfg!(all(feature = "mcp", feature = "debugger"))
        );
        // Injecting needs the endpoint itself.
        assert!(!Features::with(&[Feature::McpInject], &[], false).has(Feature::McpInject));
        let off = Features::with(&[Feature::Mcp], &[Feature::Mcp], false);
        assert!(!off.has(Feature::Mcp));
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
