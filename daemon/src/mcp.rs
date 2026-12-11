//! The MCP endpoint (`/mcp`): tools for an AI agent, built on the same engine calls as
//! the HTTP API. Written for an agent's context: few tools, each doing a task (a scan
//! waits for itself and returns a preview), and short text answers instead of JSON.

use std::sync::Arc;
use std::time::Duration;

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
    ToolAnnotations,
};
use rmcp::service::{RequestContext, RoleServer};
use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ErrorData, ServerHandler};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::engine::{self, Engine};
use crate::features::Feature;

mod core;
#[cfg(all(test, feature = "debugger", feature = "repo"))]
mod doc;
mod files;
#[cfg(feature = "debugger")]
mod inject;
mod knowledge;
mod memory;
mod pointers;
#[cfg(feature = "debugger")]
mod trace;
mod unity;

type Out = Result<String, engine::Error>;

/// One tool: shown only when the daemon has every feature in `needs`.
pub(crate) struct ToolDef {
    name: &'static str,
    description: &'static str,
    schema: fn() -> Value,
    needs: &'static [Feature],
    read_only: bool,
    /// Can change something that cannot be taken back: the game's memory or code, a
    /// process, the session's results and lists, or files on the Deck.
    destructive: bool,
    run: fn(&Arc<Engine>, &Args) -> Out,
}

fn tools() -> impl Iterator<Item = &'static ToolDef> {
    let all: [&'static [ToolDef]; _] = [
        core::TOOLS,
        memory::TOOLS,
        pointers::TOOLS,
        unity::TOOLS,
        files::TOOLS,
        knowledge::TOOLS,
        #[cfg(feature = "debugger")]
        trace::TOOLS,
        #[cfg(feature = "debugger")]
        inject::TOOLS,
    ];
    all.into_iter().flatten()
}

const INSTRUCTIONS: &str = "dowser scans and edits the memory of a game on a Steam Deck.
Addresses are hex (0x7f12a0); `Module.dll+0x1a2` is static and survives restarts; `$name` \
is a variable; `Class::field.sub[0]` is a Unity named path.
Knowledge: attach shows this game's notes summary, section titles (knowledge read for one) \
and saved lists. Use them first: saved_view shows a list, saved_lists load loads it. Notes \
for another game version may be off. When something works, knowledge append a `## ` section \
on it and save the address list, so the next session starts there.
Finding a value:
1. processes, then attach (pid or name).
2. scan for the value the game shows (int32, float32 for decimals; Photon Quantum games use \
`fixed`). Unknown value: op `any`, then changed / unchanged / increased / decreased.
3. Change it in the game and scan again in the same tab until a few are left. Several with \
the same value are often copies: write one and see if the game uses it.
4. address_list add it, then write or freeze it there.
Surviving restarts: `Module+0x..` results already do. Else pointers scan its address, ask \
the user to restart the game, attach, pointers rescan with the new address until few paths \
are left. If none survives, find_writes shows the instruction writing it; a catcher there \
keeps the object's address in a variable.
Unity IL2CPP: unity_classes / unity_class / unity_browse reach values by name, which survives \
game updates; prefer named paths there.
One job (scan, pointer scan, find_writes) runs at a time; tools starting one wait `wait` \
seconds and say if it still runs: then job wait. Errors start with a code (busy, \
not_attached, bad_request, ...). Ask the user before writes that could break a save.";

/// The MCP service for `/mcp`: stateless, plain JSON answers.
pub fn service(engine: Arc<Engine>) -> StreamableHttpService<Server, NeverSessionManager> {
    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .with_sse_keep_alive(None)
        .with_max_request_body_bytes(crate::api::BODY_LIMIT)
        // The API's own checks apply: the password, or open mode's same-site rule.
        .disable_allowed_hosts();
    StreamableHttpService::new(
        move || {
            Ok(Server {
                engine: engine.clone(),
            })
        },
        Arc::new(NeverSessionManager::default()),
        config,
    )
}

#[derive(Clone)]
pub struct Server {
    engine: Arc<Engine>,
}

impl Server {
    fn offered(&self) -> impl Iterator<Item = &'static ToolDef> {
        let features = self.engine.features();
        tools().filter(move |t| features.has_all(t.needs))
    }
}

fn describe(t: &ToolDef) -> Tool {
    let Value::Object(schema) = (t.schema)() else {
        unreachable!("every schema is an object")
    };
    let annotations = ToolAnnotations::new()
        .read_only(t.read_only)
        .destructive(t.destructive)
        .open_world(false);
    Tool::new(t.name, t.description, Arc::new(schema)).with_annotations(annotations)
}

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("dowser", env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS)
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(
            self.offered().map(describe).collect(),
        ))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.offered().find(|t| t.name == name).map(describe)
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let Some(tool) = self.offered().find(|t| t.name == request.name) else {
            return Err(ErrorData::invalid_params(
                format!("no tool named {:?}", request.name),
                None,
            ));
        };
        let args = Args(request.arguments.unwrap_or_default());
        if !tool.read_only {
            // What was changed, never values: memory contents stay out of the log.
            let target = ["address", "path", "name", "pid", "base", "id"]
                .iter()
                .find_map(|k| args.0.get(*k).and_then(scalar))
                .map(|t| format!(" {t}"))
                .unwrap_or_default();
            eprintln!("dowserd: mcp {}{target}", tool.name);
        }
        let engine = self.engine.clone();
        let out = tokio::task::spawn_blocking(move || (tool.run)(&engine, &args))
            .await
            .unwrap_or_else(|e| Err(engine::Error::Failed(e.to_string())));
        Ok(match out {
            Ok(text) => CallToolResult::success(vec![ContentBlock::text(text)]),
            Err(e) => {
                let code = e.code();
                CallToolResult::error(vec![ContentBlock::text(format!("{code}: {}", e.message()))])
            }
        }
        .into())
    }
}

/// A tool's arguments.
pub(crate) struct Args(Map<String, Value>);

fn bad(m: impl Into<String>) -> engine::Error {
    engine::Error::BadRequest(m.into())
}

impl Args {
    /// A text argument; a number is taken as its text (agents send `100` for "100").
    fn opt_str(&self, k: &str) -> Option<String> {
        self.0.get(k).and_then(scalar).filter(|s| !s.is_empty())
    }

    fn str(&self, k: &str) -> Result<String, engine::Error> {
        self.opt_str(k)
            .ok_or_else(|| bad(format!("{k} is required")))
    }

    fn opt_u64(&self, k: &str) -> Result<Option<u64>, engine::Error> {
        match self.0.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Number(n)) => n
                .as_u64()
                .map(Some)
                .ok_or_else(|| bad(format!("{k} must be a whole number of 0 or more"))),
            Some(Value::String(s)) => s
                .parse()
                .map(Some)
                .map_err(|_| bad(format!("{k} must be a whole number of 0 or more"))),
            Some(_) => Err(bad(format!("{k} must be a number"))),
        }
    }

    fn tab(&self) -> Result<Option<u32>, engine::Error> {
        self.opt_u64("tab")?
            .map(|t| u32::try_from(t).map_err(|_| bad("no such tab")))
            .transpose()
    }

    fn bool(&self, k: &str) -> bool {
        matches!(self.0.get(k), Some(Value::Bool(true)))
    }

    /// `k` read as `T` (an enum by its name, a struct), when given.
    fn get<T: DeserializeOwned>(&self, k: &str) -> Result<Option<T>, engine::Error> {
        match self.0.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => serde_json::from_value(v.clone())
                .map(Some)
                .map_err(|e| bad(format!("{k}: {e}"))),
        }
    }

    /// The arguments as `T`, without `skip` (this tool's own keys), with the values of
    /// `texts` as text.
    fn take<T: DeserializeOwned>(&self, skip: &[&str], texts: &[&str]) -> Result<T, engine::Error> {
        let mut m = self.0.clone();
        for k in skip {
            m.remove(*k);
        }
        for k in texts {
            if let Some(v) = m.get_mut(*k)
                && let Some(s) = scalar(v)
            {
                *v = Value::String(s);
            }
        }
        serde_json::from_value(Value::Object(m)).map_err(|e| bad(e.to_string()))
    }
}

/// Waits for job `id`, which a tool just started, up to `wait` seconds (`default` when
/// not given, `max` at most); None when it ended, else a line saying it still runs.
fn wait_job(
    e: &Engine,
    id: u64,
    args: &Args,
    default: u64,
    max: u64,
) -> Result<Option<String>, engine::Error> {
    let secs = args.opt_u64("wait")?.unwrap_or(default).min(max);
    Ok(wait_for(e, id, secs))
}

/// Waits up to `secs` for job `id`; None when it ended, else a line saying it still runs.
fn wait_for(e: &Engine, id: u64, secs: u64) -> Option<String> {
    if e.wait_job(id, Duration::from_secs(secs)) {
        return None;
    }
    let progress = e.status().job.map_or(0.0, |j| j.progress);
    Some(format!(
        "Job {id} still runs ({:.0}%): call job with action wait, or stop.",
        progress * 100.0
    ))
}

/// A value's name in the API (`int32`, `float32`, ...).
fn type_name<T: serde::Serialize>(t: &T) -> String {
    match serde_json::to_value(t) {
        Ok(Value::String(s)) => s,
        _ => "?".into(),
    }
}

/// Integers with thousands separators: `53,248`.
fn count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// `1 result`, `53,248 results`.
fn plural(n: u64, word: &str) -> String {
    plurals(n, word, &format!("{word}s"))
}

/// `1 entry`, `2 entries`.
fn plurals(n: u64, one: &str, many: &str) -> String {
    format!("{} {}", count(n), if n == 1 { one } else { many })
}

/// Search tab `id` in status, the first when None.
fn search_tab(st: &engine::Status, id: Option<u32>) -> Option<&engine::TabStatus> {
    st.tabs.iter().find(|t| id.is_none_or(|id| t.id == id))
}

/// Pointer tab `id` in status, the first when None.
fn pointer_tab(st: &engine::Status, id: Option<u32>) -> Option<&engine::PointerStatus> {
    st.pointers
        .iter()
        .flatten()
        .find(|p| id.is_none_or(|id| p.id == id))
}

fn scalar(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// Nothing worth a line: null, false, empty text, an empty list or object.
fn empty(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::Bool(b) => !b,
        Value::String(s) => s.is_empty(),
        Value::Array(a) => a.is_empty(),
        Value::Object(o) => o.values().all(empty),
        Value::Number(_) => false,
    }
}

/// `v` without anything `empty`, for nested values written as JSON.
fn stripped(v: &Value) -> Value {
    match v {
        Value::Object(o) => Value::Object(
            o.iter()
                .filter(|(_, x)| !empty(x))
                .map(|(k, x)| (k.clone(), stripped(x)))
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(stripped).collect()),
        _ => v.clone(),
    }
}

fn inline(v: &Value) -> String {
    match v {
        Value::Array(a) if a.iter().all(|x| scalar(x).is_some()) => {
            a.iter().filter_map(scalar).collect::<Vec<_>>().join(", ")
        }
        _ => scalar(v).unwrap_or_else(|| stripped(v).to_string()),
    }
}

/// Removes `keys` everywhere in `v`: fields an agent rarely needs and that cost lines.
fn prune(v: &mut Value, keys: &[&str]) {
    match v {
        Value::Object(o) => {
            for k in keys {
                o.remove(*k);
            }
            o.values_mut().for_each(|x| prune(x, keys));
        }
        Value::Array(a) => a.iter_mut().for_each(|x| prune(x, keys)),
        _ => {}
    }
}

/// Any API answer as short text: `key: value` lines, and lists of objects as tables
/// (a header of the columns any row fills, then one ` | `-separated line per row).
pub(crate) fn text(v: &Value) -> String {
    let mut out = String::new();
    write_value(&mut out, v, 0);
    let t = out.trim_end().to_string();
    if t.is_empty() { "(nothing)".into() } else { t }
}

fn json<T: serde::Serialize>(t: &T) -> Value {
    serde_json::to_value(t).unwrap_or(Value::Null)
}

fn line(out: &mut String, indent: usize, s: &str) {
    for _ in 0..indent {
        out.push_str("  ");
    }
    out.push_str(s);
    out.push('\n');
}

fn objects(a: &[Value]) -> bool {
    !a.is_empty() && a.iter().all(Value::is_object)
}

fn write_value(out: &mut String, v: &Value, indent: usize) {
    match v {
        Value::Object(o) => {
            for (k, x) in o {
                if empty(x) {
                    continue;
                }
                match x {
                    Value::Array(a) if objects(a) => {
                        line(out, indent, &format!("{k} ({}):", a.len()));
                        write_table(out, a, indent + 1);
                    }
                    Value::Object(_) => {
                        line(out, indent, &format!("{k}:"));
                        write_value(out, x, indent + 1);
                    }
                    _ => line(out, indent, &format!("{k}: {}", inline(x))),
                }
            }
        }
        Value::Array(a) if objects(a) => write_table(out, a, indent),
        Value::Array(a) => a
            .iter()
            .for_each(|x| line(out, indent, &format!("- {}", inline(x)))),
        _ => line(out, indent, &inline(v)),
    }
}

fn write_table(out: &mut String, rows: &[Value], indent: usize) {
    let mut cols: Vec<&str> = Vec::new();
    for r in rows.iter().filter_map(Value::as_object) {
        for (k, x) in r {
            if !empty(x) && !cols.contains(&k.as_str()) {
                cols.push(k);
            }
        }
    }
    if cols.len() > 1 {
        line(out, indent, &cols.join(" | "));
    }
    for r in rows {
        let cells: Vec<String> = cols
            .iter()
            .map(|c| {
                r.get(*c)
                    .filter(|x| !empty(x))
                    .map(inline)
                    .unwrap_or_default()
            })
            .collect();
        line(out, indent, &cells.join(" | "));
    }
}

/// A JSON schema object: `props` as `(name, schema)`, `required` by name.
fn schema(props: &[(&str, Value)], required: &[&str]) -> Value {
    let mut p = Map::new();
    for (k, v) in props {
        p.insert((*k).into(), v.clone());
    }
    serde_json::json!({ "type": "object", "properties": p, "required": required })
}

fn s(desc: &str) -> Value {
    serde_json::json!({ "type": "string", "description": desc })
}

fn n(desc: &str) -> Value {
    serde_json::json!({ "type": "integer", "description": desc })
}

fn b(desc: &str) -> Value {
    serde_json::json!({ "type": "boolean", "description": desc })
}

fn one_of(values: &[&str], desc: &str) -> Value {
    serde_json::json!({ "type": "string", "enum": values, "description": desc })
}

const TYPES: &[&str] = &[
    "int8", "uint8", "int16", "uint16", "int32", "uint32", "int64", "uint64", "float32", "float64",
    "fixed", "bytes", "utf8", "utf16", "all",
];

fn value_type(desc: &str) -> Value {
    one_of(TYPES, desc)
}

fn tab() -> Value {
    n("Search tab id; the first tab when left out.")
}

fn wait(default: u64) -> Value {
    n(&format!(
        "Seconds to wait for the job before answering (default {default})."
    ))
}
