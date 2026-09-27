//! `read`: the memory viewer, disassembler and structure dissector in one tool.

use std::sync::Arc;

use serde_json::Value;

use super::{Args, Out, ToolDef, bad, json, n, one_of, s, schema};
use crate::engine::Engine;
use crate::engine::structs::DissectRequest;
use crate::features::Feature;
use crate::value::{ValueType, format_bytes};

pub(super) const TOOLS: &[ToolDef] = &[ToolDef {
    name: "read",
    description: "Reads memory at an address (0x..., Module+0x..., $var or a named path). as: \
        hex (default; with ASCII), a numeric type (values in a row), disasm (instructions), \
        struct (fields guessed: numbers, pointers with what they point at, text).",
    schema: || {
        schema(
            &[
                ("address", s("Where to read.")),
                (
                    "as",
                    one_of(
                        &[
                            "hex", "disasm", "struct", "int8", "uint8", "int16", "uint16", "int32",
                            "uint32", "int64", "uint64", "float32", "float64", "fixed",
                        ],
                        "How to show it.",
                    ),
                ),
                (
                    "length",
                    n(
                        "Bytes (default 128; hex at most 4096, struct at most 4096). disasm: instructions (default 24, at most 256).",
                    ),
                ),
                ("struct", s("struct: a saved structure definition to use.")),
            ],
            &["address"],
        )
    },
    needs: &[Feature::Mcp, Feature::Memory],
    read_only: true,
    destructive: false,
    run: read,
}];

fn read(e: &Arc<Engine>, a: &Args) -> Out {
    let address = a.str("address")?;
    let length = a.opt_u64("length")?;
    match a.opt_str("as").as_deref().unwrap_or("hex") {
        "disasm" => disasm(e, &address, length.unwrap_or(24).min(256) as usize),
        "struct" => dissect(e, address, length, a.opt_str("struct")),
        "hex" => bytes(e, &address, length, None),
        other => {
            let ty: ValueType = serde_json::from_value(Value::String(other.into()))
                .map_err(|_| bad(format!("cannot show memory as {other:?}")))?;
            if ty.variable() || ty == ValueType::All {
                return Err(bad(format!("cannot show memory as {other:?}")));
            }
            bytes(e, &address, length, Some(ty))
        }
    }
}

fn bytes(e: &Engine, address: &str, length: Option<u64>, ty: Option<ValueType>) -> Out {
    let length = length.unwrap_or(128).clamp(1, 4096) as usize;
    let view = e.read_memory(address, length)?;
    let start = u64::from_str_radix(view.address.trim_start_matches("0x"), 16)
        .map_err(|_| bad("bad address in the view"))?;
    let data: Vec<Option<u8>> = view
        .data
        .as_bytes()
        .chunks(2)
        .map(|h| u8::from_str_radix(std::str::from_utf8(h).unwrap_or("??"), 16).ok())
        .collect();
    let mut lines = Vec::new();
    for (row, chunk) in data.chunks(16).enumerate() {
        let at = start + row as u64 * 16;
        let body = match ty {
            None => {
                let hex: Vec<String> = chunk
                    .iter()
                    .map(|b| b.map_or("??".into(), |b| format!("{b:02x}")))
                    .collect();
                let ascii: String = chunk
                    .iter()
                    .map(|b| match b {
                        Some(c @ 0x20..=0x7e) => *c as char,
                        _ => '.',
                    })
                    .collect();
                format!("{}  {ascii}", hex.join(" "))
            }
            Some(ty) => chunk
                .chunks(ty.size())
                .map(|v| {
                    let b: Option<Vec<u8>> = v.iter().copied().collect();
                    match b {
                        Some(b) if b.len() == ty.size() => format_bytes(ty, &b),
                        _ => "?".into(),
                    }
                })
                .collect::<Vec<_>>()
                .join(" "),
        };
        lines.push(format!("{at:#x}: {body}"));
    }
    let regions: Vec<String> = view
        .regions
        .iter()
        .map(|r| {
            let path = if r.path.is_empty() {
                "anonymous"
            } else {
                &r.path
            };
            format!("{}-{} {} {path}", r.start, r.end, r.perms)
        })
        .collect();
    if !regions.is_empty() {
        lines.push(format!("in: {}", regions.join("; ")));
    }
    Ok(lines.join("\n"))
}

fn disasm(e: &Engine, address: &str, count: usize) -> Out {
    let d = json(&e.disassemble(address, count.max(1), 0)?);
    let mut lines = Vec::new();
    for i in d["items"].as_array().into_iter().flatten() {
        let mut l = i["address"].as_str().unwrap_or("?").to_string();
        if let Some(s) = i["static"].as_str() {
            l.push_str(&format!(" {s}"));
        }
        l.push_str(&format!(": {}", i["text"].as_str().unwrap_or("?")));
        if let Some(t) = i["targetStatic"].as_str().or(i["target"].as_str()) {
            l.push_str(&format!(" -> {t}"));
        }
        if let Some(o) = i["operandStatic"].as_str().or(i["operand"].as_str()) {
            l.push_str(&format!(" [{o}]"));
        }
        lines.push(l);
    }
    Ok(lines.join("\n"))
}

fn dissect(e: &Engine, address: String, length: Option<u64>, structure: Option<String>) -> Out {
    let req = DissectRequest {
        addresses: vec![address],
        length: length.map(|l| l as usize),
        structure,
        offsets: Vec::new(),
    };
    let d = json(&e.dissect(&req)?);
    let mut lines = Vec::new();
    if let Some(err) = d["columns"][0]["error"].as_str() {
        return Err(bad(err.to_string()));
    }
    if let Some(at) = d["columns"][0]["address"].as_str() {
        lines.push(format!("at {at}:"));
    }
    for f in d["fields"].as_array().into_iter().flatten() {
        let cell = &f["cells"][0];
        let mut l = format!(
            "+{} {}{}",
            f["offset"].as_str().unwrap_or("?").trim_start_matches("0x"),
            f["type"].as_str().unwrap_or("?"),
            if f["defined"].as_bool() == Some(true) {
                ""
            } else {
                "?"
            }
        );
        if let Some(name) = f["name"].as_str().filter(|n| !n.is_empty()) {
            l.push_str(&format!(" {name}"));
        }
        l.push_str(&format!(" = {}", cell["text"].as_str().unwrap_or("??")));
        let t = &cell["target"];
        if t.is_object() {
            let what: Vec<&str> = ["static", "class", "object", "string", "kind"]
                .iter()
                .filter_map(|k| t[*k].as_str())
                .collect();
            l.push_str(&format!(" -> {}", what.join(" ")));
        }
        lines.push(l);
    }
    lines.push("(type? = guessed)".into());
    Ok(lines.join("\n"))
}
