//! Tools that change the game's code: pointer catchers, Auto Assembler scripts, the
//! speedhack and the unrandomizer. Behind `mcp-inject` as well as their own features: a
//! wrong guess here can crash the game.

use std::sync::Arc;

use serde_json::json as js;

use super::{Args, Out, ToolDef, bad, json, one_of, s, schema, text};
use crate::engine::{CatchDef, Engine};
use crate::features::Feature;
use crate::unrandom::Setting;

pub(super) const TOOLS: &[ToolDef] = &[
    ToolDef {
        name: "catcher",
        description: "A pointer catcher: hooks the instruction at code (from find_writes) \
            and keeps register's value in $name, so $name+0x.. finds the object every \
            session. define {code, register, when?}, install, uninstall, show (the hook's \
            code).",
        schema: || {
            schema(
                &[
                    (
                        "action",
                        one_of(&["define", "install", "uninstall", "show"], ""),
                    ),
                    ("name", s("The variable's name, without $.")),
                    (
                        "code",
                        s("define: the instruction's address, Module+0x... preferred."),
                    ),
                    (
                        "register",
                        s("define: the register to keep (rsi, rax, ...)."),
                    ),
                    (
                        "when",
                        js!({
                            "type": "object",
                            "description": "define: keep it only when what (a register or [rsp+0x..]) holds value (a number or Module+0x.. return address).",
                            "properties": { "what": { "type": "string" }, "value": { "type": "string" } },
                            "required": ["what", "value"]
                        }),
                    ),
                ],
                &["action", "name"],
            )
        },
        needs: &[Feature::Mcp, Feature::McpInject, Feature::Catchers],
        read_only: false,
        destructive: true,
        run: catcher,
    },
    ToolDef {
        name: "script",
        description: "Cheat Engine Auto Assembler scripts ([ENABLE] / [DISABLE]). list, get, \
            put {text} (stores it), template {address} (a code-cave script at an \
            instruction, not stored), check (what enable would write; writes nothing), \
            enable (checks, then writes into the game), disable, delete.",
        schema: || {
            schema(
                &[
                    (
                        "action",
                        one_of(
                            &[
                                "list", "get", "put", "template", "check", "enable", "disable",
                                "delete",
                            ],
                            "",
                        ),
                    ),
                    ("name", s("The script's name.")),
                    ("text", s("put: the script.")),
                    ("address", s("template: the instruction's address.")),
                ],
                &["action"],
            )
        },
        needs: &[Feature::Mcp, Feature::McpInject, Feature::Scripts],
        read_only: false,
        destructive: true,
        run: script,
    },
    ToolDef {
        name: "speedhack",
        description: "Runs the game's clocks faster or slower (Proton games). Without \
            arguments shows the hooks. speed 0.1-10 hooks the time functions on first use; \
            remove takes them out (refused while a clock is ahead of real time: set 1 then).",
        schema: || {
            schema(
                &[
                    (
                        "speed",
                        js!({ "type": "number", "description": "0.1 to 10; 1 is normal." }),
                    ),
                    ("remove", super::b("Take the hooks out.")),
                ],
                &[],
            )
        },
        needs: &[Feature::Mcp, Feature::McpInject, Feature::Speedhack],
        read_only: false,
        destructive: true,
        run: speedhack,
    },
    ToolDef {
        name: "unrandomizer",
        description: "Makes a game's random number functions (Unity's Random, .NET's \
            System.Random, Photon Quantum's RNGSession, the C runtime's rand) return a chosen \
            position in their range. Offline only for Quantum. list (targets and calls), set {mode fraction|count, fraction 0-1}, \
            install {id}, uninstall {id}. Switch one target on at a time and watch its calls.",
        schema: || {
            schema(
                &[
                    (
                        "action",
                        one_of(&["list", "set", "install", "uninstall"], ""),
                    ),
                    ("id", s("install, uninstall: the target's id from list.")),
                    (
                        "mode",
                        one_of(
                            &["fraction", "count"],
                            "set: count steps through the range.",
                        ),
                    ),
                    (
                        "fraction",
                        js!({ "type": "number", "description": "set: 0 lowest to 1 highest." }),
                    ),
                ],
                &["action"],
            )
        },
        needs: &[Feature::Mcp, Feature::McpInject, Feature::Unrandomizer],
        read_only: false,
        destructive: true,
        run: unrandomizer,
    },
];

fn catcher(e: &Arc<Engine>, a: &Args) -> Out {
    let name = a.str("name")?;
    let name = name.trim_start_matches('$');
    match a.str("action")?.as_str() {
        "define" => {
            let def: CatchDef = a.take(&["action", "name"], &[])?;
            e.set_catch(name, def)
                .map(|()| format!("Defined ${name}; install it next."))
        }
        "install" => e
            .install_catch(name)
            .map(|()| format!("Installed. ${name} resolves once the instruction runs.")),
        "uninstall" => e
            .uninstall_catch(name)
            .map(|()| "Uninstalled; the original code is back.".into()),
        "show" => Ok(text(&json(&e.catch_hook(name)?))),
        other => Err(bad(format!("no action {other:?}"))),
    }
}

fn script(e: &Arc<Engine>, a: &Args) -> Out {
    let name = || a.str("name");
    match a.str("action")?.as_str() {
        "list" => Ok(text(&json(&e.scripts()))),
        "get" => e.script(&name()?),
        "put" => e
            .put_script(&name()?, a.str("text")?)
            .map(|()| "Stored.".into()),
        "template" => {
            let t = json(&e.script_template(&a.str("address")?)?);
            Ok(format!(
                "Name: {}\n{}",
                t["name"].as_str().unwrap_or("?"),
                t["script"].as_str().unwrap_or("")
            ))
        }
        "check" => Ok(text(&json(&e.check_script(&name()?)?))),
        "enable" => {
            let name = name()?;
            let plan = text(&json(&e.check_script(&name)?));
            e.enable_script(&name)?;
            Ok(format!("Enabled. It wrote:\n{plan}"))
        }
        "disable" => e.disable_script(&name()?).map(|()| "Disabled.".into()),
        "delete" => e.delete_script(&name()?).map(|()| "Deleted.".into()),
        other => Err(bad(format!("no action {other:?}"))),
    }
}

fn speedhack(e: &Arc<Engine>, a: &Args) -> Out {
    if a.bool("remove") {
        return e.remove_speedhack().map(|()| "Hooks removed.".into());
    }
    let speed = match a.0.get("speed") {
        None => None,
        Some(v) => Some(
            v.as_f64()
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                .ok_or_else(|| bad("speed must be a number"))?,
        ),
    };
    let view = match speed {
        Some(x) => e.set_speed(x)?,
        None => e.speedhack()?,
    };
    Ok(text(&json(&view)))
}

fn unrandomizer(e: &Arc<Engine>, a: &Args) -> Out {
    match a.str("action")?.as_str() {
        "list" => Ok(text(&json(&e.unrandomizer()?))),
        "set" => {
            let s: Setting = a.take(&["action", "id"], &[])?;
            e.set_unrandom(s).map(|()| "Set.".into())
        }
        "install" => e
            .install_unrandom(&a.str("id")?)
            .map(|()| "Installed.".into()),
        "uninstall" => e
            .uninstall_unrandom(&a.str("id")?)
            .map(|()| "Uninstalled.".into()),
        other => Err(bad(format!("no action {other:?}"))),
    }
}
