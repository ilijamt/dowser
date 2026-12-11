//! Cheat Engine tables (.CT) into and out of the address list. Scripts are kept as text;
//! importing never runs one (enabling is the `scripts` feature's).

use serde::Serialize;

use super::watch::MAX_ENTRIES;
use super::{Engine, Error, Result, Watch, fmt_addr};
use crate::ct::{self, MAX_SCRIPTS, Out, Report, Script};
use crate::files;
use crate::location::{Base, Location};
use crate::value::ValueType;

#[derive(Serialize, utoipa::ToSchema)]
pub struct CtExport {
    /// The file name to save it as.
    pub name: String,
    pub content: String,
    pub report: Report,
}

impl Engine {
    /// Adds a table's entries and scripts to the address list, or replaces the list's
    /// entries and scripts with them (variables and presets stay). Nothing is frozen and
    /// no script is enabled. Scripts get valid, unique names; an entry on a symbol one of
    /// the list's scripts registers starts at `$symbol`, which resolves while that script
    /// is enabled.
    pub fn import_ct(&self, bytes: &[u8], append: bool) -> Result<Report> {
        let mut table = ct::parse(bytes).map_err(Error::BadRequest)?;
        let mut st = self.lock();
        st.target()?;
        if !append {
            st.no_enabled_scripts("replacing the scripts")?;
        }
        let mut report = table.report;
        if !append {
            st.list.entries = st.list.entries.cleared();
            st.list.scripts.clear();
            st.list.source = None;
        }
        let room_s = MAX_SCRIPTS.saturating_sub(st.list.scripts.len());
        let s = table.scripts.len();
        table.scripts.truncate(room_s);
        let taken: Vec<String> = st.list.scripts.iter().map(|s| s.name.clone()).collect();
        ct::rename_scripts(&mut table.scripts, &taken, &mut report);
        let all: Vec<Script> = st
            .list
            .scripts
            .iter()
            .chain(&table.scripts)
            .cloned()
            .collect();
        ct::link_symbols(&mut table.entries, &all, &mut report);
        let room = MAX_ENTRIES.saturating_sub(st.list.entries.len());
        let n = table.entries.len();
        if n > room {
            report.notes.push(format!(
                "{} entries were left out: an address list holds at most {MAX_ENTRIES}.",
                n - room
            ));
        }
        for e in table.entries.into_iter().take(room) {
            st.list.entries.push(Watch {
                id: 0,
                loc: e.loc,
                ty: e.ty,
                size: e.size,
                label: e.label,
                group: e.group,
                frozen: None,
            })?;
        }
        if s > room_s {
            report.notes.push(format!(
                "{} scripts were left out: at most {MAX_SCRIPTS} are kept.",
                s - room_s
            ));
        }
        st.list.scripts.extend(table.scripts);
        report.imported = Some(n.min(room));
        report.scripts = s.min(room_s);
        Ok(report)
    }

    /// The address list as a Cheat Engine table. Bases CE cannot express (variables,
    /// named paths) become the address they resolve to now; freezes are not written.
    pub fn export_ct(&self) -> Result<CtExport> {
        let (r, game, entries, scripts, vars, catchers, presets, user_vars) = {
            let mut st = self.lock();
            let game = st.target()?.name.clone();
            let r = st.watch_resolver().ok_or_else(super::attach_first)?;
            let entries: Vec<(String, String, Location, ValueType, usize, bool)> = st
                .list
                .entries
                .iter()
                .map(|w| {
                    let label = w.label.clone();
                    let group = w.group.clone();
                    (
                        label,
                        group,
                        w.loc.clone(),
                        w.ty,
                        w.size,
                        w.frozen.is_some(),
                    )
                })
                .collect();
            (
                r,
                game,
                entries,
                st.list.scripts.clone(),
                st.list
                    .vars
                    .len()
                    .saturating_sub(st.list.catches.len() + st.list.symbols.len()),
                st.list.catches.len(),
                st.list.presets.len(),
                st.list
                    .vars
                    .keys()
                    .filter(|v| !st.list.symbols.contains(*v))
                    .cloned()
                    .collect::<Vec<String>>(),
            )
        };
        // `$name` that is no variable of the user's but a symbol a kept script registers:
        // Cheat Engine names it the same way.
        let symbol = |name: &str| {
            !user_vars.iter().any(|v| v == name)
                && scripts
                    .iter()
                    .any(|s| ct::registers(&s.script, name).is_some())
        };
        if entries
            .iter()
            .any(|e| super::unity::uses_asset(&e.2, &r.vars))
        {
            self.ready_assets();
        }
        let mut report = Report::default();
        let mut kept: Vec<(String, String, Location, ValueType, usize)> = Vec::new();
        let mut frozen = 0;
        for (label, group, loc, ty, size, fr) in entries {
            let shown = if label.is_empty() {
                "(no description)".to_string()
            } else {
                label.clone()
            };
            let shown = shown.as_str();
            if !ct::writable(ty) {
                report.skip(shown, format!("Cheat Engine has no type for {ty:?}"));
                continue;
            }
            let (loc, label) = match &loc.base {
                Base::Abs(_) | Base::Module { .. } => (loc, label),
                Base::Var { name, .. } if symbol(name) => (loc, label),
                Base::Var { .. } | Base::Named(_) => {
                    let base_only = Location {
                        base: loc.base.clone(),
                        offsets: Vec::new(),
                    };
                    let Some(a) = r.resolve(&base_only) else {
                        report.skip(
                            shown,
                            format!(
                                "{} has no Cheat Engine equivalent and does not resolve now",
                                loc.base_string()
                            ),
                        );
                        continue;
                    };
                    let note = format!("(at export: {})", loc.base_string());
                    report.notes.push(format!(
                        "{shown}: {} exported as {}, the address it has now.",
                        loc.base_string(),
                        fmt_addr(a)
                    ));
                    let label = if label.is_empty() {
                        note
                    } else {
                        format!("{label} {note}")
                    };
                    (
                        Location {
                            base: Base::Abs(a),
                            offsets: loc.offsets,
                        },
                        label,
                    )
                }
            };
            if ty == ValueType::Fixed {
                report.notes.push(format!(
                    "{shown}: Fixed exported as 8 Bytes (its raw integer)."
                ));
            }
            frozen += usize::from(fr);
            kept.push((label, group, loc, ty, size));
        }
        let out: Vec<Out> = kept
            .iter()
            .map(|(label, group, loc, ty, size)| Out {
                label,
                group,
                loc,
                ty: *ty,
                size: *size,
            })
            .collect();
        let content = ct::write(&out, &scripts);
        let mut not = |n: usize, one: &str, many: &str, why: &str| {
            if n > 0 {
                let what = if n == 1 { one } else { many };
                report
                    .notes
                    .push(format!("{n} {what} not exported: {why}."));
            }
        };
        not(
            frozen,
            "freeze was",
            "freezes were",
            "Cheat Engine would write the value on opening the table",
        );
        not(
            vars,
            "variable was",
            "variables were",
            "Cheat Engine has no equivalent",
        );
        not(
            catchers,
            "pointer catcher was",
            "pointer catchers were",
            "they are dowser's own",
        );
        not(
            presets,
            "preset was",
            "presets were",
            "they are dowser's own",
        );
        report.exported = Some(out.len());
        report.scripts = scripts.len();
        Ok(CtExport {
            name: format!("{}.CT", files::game_folder(&game)),
            content,
            report,
        })
    }

    /// Scripts kept from imported tables (and those added through `scripts`).
    pub fn ct_scripts(&self) -> Vec<Script> {
        self.lock().list.scripts.clone()
    }

    pub fn clear_ct_scripts(&self) -> Result<()> {
        let mut st = self.lock();
        st.no_enabled_scripts("dropping the scripts")?;
        st.list.scripts.clear();
        Ok(())
    }
}
