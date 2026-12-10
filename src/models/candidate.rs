//! One search result printed by the LIST step as `CANDIDATE {json}`. Fields come from an LLM, so
//! they are read loosely: any field may be missing, null, a number or a string.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

use crate::support::py_str;

static LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*CANDIDATE\s+(\{.*\})\s*$").unwrap());
static JOB_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d{19})").unwrap());

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Candidate(pub Map<String, Value>);

impl Candidate {
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.0.get(key)
    }

    /// `c.get(key, "")` printed the way Python's f-string would.
    pub fn text(&self, key: &str) -> String {
        self.0.get(key).map_or(String::new(), |v| py_str(Some(v)))
    }

    /// `c.get(key) or ""`: null, empty and missing all become "".
    pub fn text_or_empty(&self, key: &str) -> String {
        match self.0.get(key) {
            None | Some(Value::Null) | Some(Value::Bool(false)) => String::new(),
            Some(Value::String(s)) => s.clone(),
            Some(v) => py_str(Some(v)),
        }
    }

    pub fn title(&self) -> String {
        self.text("title")
    }

    /// The 19-digit Upwork id from `id` or `url`, else whatever id it has.
    pub fn job_id(&self) -> String {
        let hay = format!("{} {}", self.text("id"), self.text("url"));
        match JOB_ID.captures(&hay) {
            Some(m) => m[1].to_string(),
            None => {
                let id = self.text_or_empty("id");
                if id.is_empty() {
                    self.text_or_empty("url").trim().to_string()
                } else {
                    id.trim().to_string()
                }
            }
        }
    }

    /// Lowercased client country, "" when unknown.
    pub fn country(&self) -> String {
        self.text_or_empty("country").trim().to_lowercase()
    }
}

/// Every `CANDIDATE {json}` line in the LIST step's output; noise and broken JSON are skipped.
pub fn parse_listing(text: &str) -> Vec<Candidate> {
    text.lines()
        .filter_map(|l| LINE.captures(l))
        .filter_map(|m| serde_json::from_str::<Map<String, Value>>(&m[1]).ok())
        .map(Candidate)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_ignores_noise() {
        let rows = parse_listing("thinking...\nCANDIDATE {\"id\":\"1\",\"title\":\"x\"}\nCANDIDATE {broken\nNO CANDIDATES");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title(), "x");
    }

    #[test]
    fn job_id_from_url_or_id() {
        let c = Candidate(serde_json::from_str(r#"{"url":"https://www.upwork.com/jobs/~022106999999999999001"}"#).unwrap());
        // same as Python: the first 19 digits, which include the ~02 prefix
        assert_eq!(c.job_id(), "0221069999999999990");
        let c = Candidate(serde_json::from_str(r#"{"id":"abc"}"#).unwrap());
        assert_eq!(c.job_id(), "abc");
    }
}
