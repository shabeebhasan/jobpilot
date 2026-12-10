//! apply_edit, readable and fmt_preview on every saved block (JSON lines), for comparison with Python.
use std::io::Read;

use jobpilot::services::job_block as jb;
use serde_json::{Map, Value, json};

fn main() {
    let mut s = String::new();
    std::io::stdin().read_to_string(&mut s).unwrap();
    let threads: Map<String, Value> = serde_json::from_str(&s).unwrap();
    let results: Vec<Map<String, Value>> = vec![
        serde_json::from_str(r#"{"ok":true,"message":"done","drafts":{"A":"new cover A ü"},"answers":[{"question":"Why?","answer":"Because ✓"}],"charged_amount":35.5}"#).unwrap(),
        serde_json::from_str(r#"{"ok":true,"message":"only bid","drafts":{},"answers":null,"charged_amount":40}"#).unwrap(),
        serde_json::from_str(r#"{"ok":true,"message":"","drafts":{"B":"b text"},"answers":[]}"#).unwrap(),
    ];
    for (tid, block) in &threads {
        let b = block.as_str().unwrap();
        let mut out = Vec::new();
        for r in &results {
            out.push(match jb::apply_edit(b, r, |_| ("pass".into(), String::new())) {
                Ok(e) => json!([e.display, e.updated]),
                Err(e) => json!(["ERR", e]),
            });
        }
        let pasted = [
            "proposal B:\n```\nhello there\n```",
            "submit this\nMy cover text",
            "send A please",
        ]
        .map(|m| match jb::pasted_proposal(m) {
            Ok(Some((l, t, s))) => json!([l, t, s]),
            Ok(None) => Value::Null,
            Err(e) => json!(e),
        });
        println!("{}", json!({"tid": tid, "edits": out, "pasted": pasted}));
    }
}
