use serde::{Deserialize, Serialize};
use serde_json::Value;

/// `state/scan-gate.json`.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct GateState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_ok: Option<String>,
    #[serde(default)]
    pub fail_streak: i64,
}

/// One job in `state/jobs-archive.json` (only the fields the gate reads).
#[derive(Clone, Debug, Default, Deserialize)]
pub struct ArchiveRow {
    #[serde(default)]
    pub title: Value,
    #[serde(default)]
    pub snippet: Value,
    #[serde(default)]
    pub published: Value,
}
