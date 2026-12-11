//! `docs/mcp-tools.json`: the `tools/list` answer with every feature on, in MCP's own
//! `Tool` format, each tool's needed features in `_meta` (`dowser/needs`). `make docs`
//! writes it, and the test fails while the file differs. Only with `debugger` and
//! `repo`, which build every tool.

use rmcp::model::{ListToolsResult, MetaObject};

use super::{describe, tools};
use crate::features::Feature;

fn listing() -> String {
    let items = tools()
        .map(|t| {
            let needs: Vec<String> = t
                .needs
                .iter()
                .filter(|&&f| f != Feature::Mcp)
                .map(|f| f.name())
                .collect();
            let mut meta = serde_json::Map::new();
            meta.insert("dowser/needs".into(), needs.into());
            describe(t).with_meta(MetaObject(meta))
        })
        .collect();
    let mut text = serde_json::to_string_pretty(&ListToolsResult::with_all_items(items))
        .expect("tools serialize");
    text.push('\n');
    text
}

#[test]
fn docs_list_the_tools() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/mcp-tools.json");
    let want = listing();
    if std::fs::read_to_string(path).ok().as_deref() == Some(want.as_str()) {
        return;
    }
    if std::env::var_os("DOWSER_BLESS").is_some() {
        std::fs::write(path, want).expect("write docs/mcp-tools.json");
        return;
    }
    panic!("docs/mcp-tools.json is out of date: run `make docs`");
}
