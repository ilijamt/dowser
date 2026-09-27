//! Unity IL2CPP tools: classes, the object browser, instances, dictionaries, writes.

use std::sync::Arc;

use serde_json::{Value, json as js};

use super::{Args, Out, ToolDef, b, bad, json, n, prune, s, schema, text};
use crate::engine::Engine;
use crate::engine::unity::{BrowseEdit, DictEdit, DictPage, ListEdit, MAX_INSTANCES, MAX_OWNERS};
use crate::features::Feature;

const UNITY: &[Feature] = &[Feature::Mcp, Feature::Unity];

pub(super) const TOOLS: &[ToolDef] = &[
    ToolDef {
        name: "unity_classes",
        description: "Finds classes of a Unity IL2CPP game by name (Namespace.Name). Also \
            says whether the game is IL2CPP.",
        schema: || {
            schema(
                &[
                    ("q", s("Part of the class name.")),
                    ("all", b("Also classes the game has not used yet.")),
                    ("offset", n("")),
                    ("limit", n("Default 30, at most 500.")),
                ],
                &["q"],
            )
        },
        needs: UNITY,
        read_only: true,
        destructive: false,
        run: |e, a| {
            let info = text(&json(&e.unity_info()?)).replace('\n', ", ");
            let limit = a.opt_u64("limit")?.unwrap_or(30).min(500) as usize;
            let offset = a.opt_u64("offset")?.unwrap_or(0) as usize;
            let page = e.unity_classes(&a.str("q")?, a.bool("all"), offset, limit)?;
            Ok(format!("{info}\n{}", text(&json(&page))))
        },
    },
    ToolDef {
        name: "unity_class",
        description: "A class: parent, static fields' address, fields with offsets and \
            types; methods with their code address when methods is given.",
        schema: || {
            schema(
                &[
                    ("class", s("Namespace.Name, or its index.")),
                    (
                        "methods",
                        s("List methods whose name contains this; * for all."),
                    ),
                ],
                &["class"],
            )
        },
        needs: UNITY,
        read_only: true,
        destructive: false,
        run: |e, a| {
            let mut v = json(&e.unity_class(&a.str("class")?)?);
            let filter = a.opt_str("methods").map(|m| m.to_lowercase());
            if let Some(Value::Array(ms)) = v.get_mut("methods") {
                let total = ms.len();
                match &filter {
                    None => {
                        ms.clear();
                        v["methodCount"] = js!(total);
                    }
                    Some(f) if f != "*" => ms.retain(|m| {
                        m["name"]
                            .as_str()
                            .is_some_and(|n| n.to_lowercase().contains(f))
                    }),
                    Some(_) => {}
                }
            }
            Ok(text(&v))
        },
    },
    ToolDef {
        name: "unity_browse",
        description: "What a named path leads to: a value, an object's fields with values, \
            a collection's elements. Paths: Class::staticField, then .field and [index] \
            (a dictionary by key), @asset or @0xobject to start at an object. owners: what \
            points at the object (to find a path to it).",
        schema: || {
            schema(
                &[
                    (
                        "path",
                        s("The named path (or an object's address for owners)."),
                    ),
                    ("owners", b("List what points at it instead.")),
                    ("offset", n("owners: first item.")),
                ],
                &["path"],
            )
        },
        needs: UNITY,
        read_only: true,
        destructive: false,
        run: |e, a| {
            let path = a.str("path")?;
            if a.bool("owners") {
                let offset = a.opt_u64("offset")?.unwrap_or(0) as usize;
                return Ok(text(&json(&e.unity_owners(&path, offset, MAX_OWNERS)?)));
            }
            let mut v = json(&e.unity_browse(&path)?);
            prune(&mut v, &["choices", "open", "points"]);
            Ok(text(&v))
        },
    },
    ToolDef {
        name: "unity_instances",
        description: "Objects of a class found in memory, with chosen fields as columns. \
            Browse one with path @<address>.",
        schema: || {
            schema(
                &[
                    ("class", s("Namespace.Name, or its index.")),
                    (
                        "fields",
                        s("Comma-separated field names; default: a name and an asset."),
                    ),
                    ("sub", b("Also classes deriving from it.")),
                    ("offset", n("")),
                    ("limit", n("Default 50.")),
                ],
                &["class"],
            )
        },
        needs: UNITY,
        read_only: true,
        destructive: false,
        run: |e, a| {
            let fields: Vec<String> = a
                .opt_str("fields")
                .unwrap_or_default()
                .split(',')
                .map(str::trim)
                .filter(|f| !f.is_empty())
                .map(String::from)
                .collect();
            let limit = a.opt_u64("limit")?.unwrap_or(50).min(MAX_INSTANCES as u64) as usize;
            let offset = a.opt_u64("offset")?.unwrap_or(0) as usize;
            let page =
                e.unity_instances(&a.str("class")?, &fields, a.bool("sub"), offset, limit)?;
            Ok(text(&json(&page)))
        },
    },
    ToolDef {
        name: "unity_dict",
        description: "A .NET Dictionary by key: its entries (filtered by q) and the enum keys \
            it lacks. Edit with unity_write dict.",
        schema: || {
            schema(
                &[
                    (
                        "path",
                        s("The field holding the dictionary, as a named path."),
                    ),
                    ("q", s("Keep entries whose key or value contains this.")),
                    ("offset", n("")),
                    ("limit", n("Default 50.")),
                ],
                &["path"],
            )
        },
        needs: UNITY,
        read_only: true,
        destructive: false,
        run: |e, a| {
            let page = DictPage {
                offset: a.opt_u64("offset")?.unwrap_or(0) as usize,
                limit: Some(a.opt_u64("limit")?.unwrap_or(50) as usize),
                q: a.opt_str("q").unwrap_or_default(),
            };
            let mut v = json(&e.unity_dict(&a.str("path")?, &page)?);
            prune(&mut v, &["choices", "offsets"]);
            Ok(text(&v))
        },
    },
    ToolDef {
        name: "unity_write",
        description: "Writes through a named path. value: a number, enum name, bool or \
            asset id at path. dict {action set|add|remove, key, value?}: a dictionary entry \
            (key and value as lists of parts). list {action add|remove|move, index, to?}: \
            add copies element index to the end. copies: also every copy of the object \
            (Photon Quantum keeps one per frame; without it the game may overwrite the edit). \
            Answers the previous value.",
        schema: || {
            schema(
                &[
                    ("path", s("The named path.")),
                    ("value", s("The value to write there.")),
                    (
                        "dict",
                        js!({
                            "type": "object",
                            "properties": {
                                "action": { "type": "string", "enum": ["set", "add", "remove"] },
                                "key": { "type": "array", "items": { "type": "string" } },
                                "value": { "type": "array", "items": { "type": "string" } }
                            },
                            "required": ["action", "key"]
                        }),
                    ),
                    (
                        "list",
                        js!({
                            "type": "object",
                            "properties": {
                                "action": { "type": "string", "enum": ["add", "remove", "move"] },
                                "index": { "type": "integer" },
                                "to": { "type": "integer" }
                            },
                            "required": ["action", "index"]
                        }),
                    ),
                    ("copies", b("Also every copy (default true).")),
                ],
                &["path"],
            )
        },
        needs: UNITY,
        read_only: false,
        destructive: false,
        run: write,
    },
];

fn write(e: &Arc<Engine>, a: &Args) -> Out {
    let path = a.str("path")?;
    let copies = !matches!(a.0.get("copies"), Some(Value::Bool(false)));
    let with = |v: Option<&Value>| -> Value {
        let mut m = v.and_then(Value::as_object).cloned().unwrap_or_default();
        m.insert("path".into(), js!(path));
        m.insert("copies".into(), js!(copies));
        Value::Object(m)
    };
    let edited = if let Some(d) = a.0.get("dict") {
        let d: DictEdit = parse::<DictEdit>(stringify_parts(with(Some(d))))?;
        json(&e.unity_dict_edit(&d)?)
    } else if let Some(l) = a.0.get("list") {
        let l: ListEdit = parse::<ListEdit>(with(Some(l)))?;
        json(&e.unity_list_edit(&l)?)
    } else {
        let edit = BrowseEdit {
            path: path.clone(),
            value: a.str("value")?,
            copies,
        };
        json(&e.unity_browse_edit(&edit)?)
    };
    Ok(format!("Written. {}", text(&edited).replace('\n', ", ")))
}

fn parse<T: serde::de::DeserializeOwned>(v: Value) -> Result<T, crate::engine::Error> {
    serde_json::from_value(v).map_err(|e| bad(e.to_string()))
}

/// Dictionary keys and values as text parts: agents send `[5]` for `["5"]`.
fn stringify_parts(mut v: Value) -> Value {
    for k in ["key", "value"] {
        if let Some(Value::Array(parts)) = v.get_mut(k) {
            for p in parts {
                if let Some(s) = super::scalar(p) {
                    *p = Value::String(s);
                }
            }
        }
    }
    v
}
