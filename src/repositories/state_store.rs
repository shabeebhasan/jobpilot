//! The watcher's `state/` folder. File names and formats are the Python watcher's, so both can
//! run against the same folder while the port is checked.

use std::{
    collections::HashSet,
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Map, Value};

use crate::{
    config::{CANDIDATE_FACTS_KEEP, GATE_LOG_KEEP},
    error::AppResult,
    models::{ArchiveRow, GateState},
};

#[derive(Clone, Debug)]
pub struct StateStore {
    pub dir: PathBuf,
}

impl StateStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// Missing or broken files read as the default, as in the Python `_read`.
    pub fn read_or_default<T: DeserializeOwned + Default>(&self, name: &str) -> T {
        fs::read_to_string(self.path(name))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn write_json<T: Serialize>(&self, name: &str, value: &T) -> AppResult<()> {
        fs::create_dir_all(&self.dir)?;
        // byte for byte what the Python scripts write: json.dumps(value)
        fs::write(self.path(name), crate::support::ascii_only(&crate::support::py_json(value)))?;
        Ok(())
    }

    /// Write through a temporary file and rename, so a reader never sees half a file.
    pub fn write_atomic(&self, name: &str, text: &str) -> AppResult<()> {
        fs::create_dir_all(&self.dir)?;
        let tmp = self.path(&format!("{name}.tmp"));
        fs::write(&tmp, text)?;
        fs::rename(tmp, self.path(name))?;
        Ok(())
    }

    pub fn archive_rows(&self) -> Vec<ArchiveRow> {
        let rows: Map<String, Value> = self.read_or_default("jobs-archive.json");
        rows.into_values().filter_map(|v| serde_json::from_value(v).ok()).collect()
    }

    pub fn gate_state(&self) -> GateState {
        self.read_or_default("scan-gate.json")
    }

    pub fn save_gate_state(&self, s: &GateState) -> AppResult<()> {
        self.write_json("scan-gate.json", s)
    }

    /// Claude scans started on a day (check.sh writes one line per scan).
    pub fn scans_on(&self, day: &str) -> i64 {
        fs::read_to_string(self.path(&format!("claude-scans-{day}.txt")))
            .map(|t| t.lines().filter(|l| !l.trim().is_empty()).count() as i64)
            .unwrap_or(0)
    }

    /// Unix time a backend frees up after a usage limit (0 when it is not cooling down).
    pub fn cooldown_until(&self, backend: &str) -> f64 {
        let d: Map<String, Value> = self.read_or_default("llm-cooldown.json");
        d.get(backend).and_then(Value::as_f64).unwrap_or(0.0)
    }

    /// Appends one line to a log that keeps its last `GATE_LOG_KEEP` lines.
    pub fn rolling_log(&self, name: &str, line: &str) -> AppResult<()> {
        fs::create_dir_all(&self.dir)?;
        let path = self.path(name);
        let old = fs::read_to_string(&path).unwrap_or_default();
        let mut lines: Vec<&str> = old.lines().collect();
        let skip = lines.len().saturating_sub(GATE_LOG_KEEP);
        lines.drain(..skip);
        lines.push(line);
        fs::write(path, lines.join("\n") + "\n")?;
        Ok(())
    }

    /// `candidate-facts.json`: proposal count and post time per job, last 500, insertion order kept.
    pub fn candidate_facts(&self) -> Map<String, Value> {
        self.read_or_default("candidate-facts.json")
    }

    pub fn save_candidate_facts(&self, mut facts: Map<String, Value>) -> AppResult<()> {
        let extra = facts.len().saturating_sub(CANDIDATE_FACTS_KEEP);
        if extra > 0 {
            facts = facts.into_iter().skip(extra).collect();
        }
        self.write_json("candidate-facts.json", &facts)
    }
}

/// Whitespace-separated ids from any number of files; missing files are skipped.
pub fn read_ids(paths: &[&Path]) -> HashSet<String> {
    paths
        .iter()
        .filter_map(|p| fs::read_to_string(p).ok())
        .flat_map(|t| t.split_whitespace().map(String::from).collect::<Vec<_>>())
        .collect()
}

pub fn append_lines(path: &Path, ids: &[String]) -> AppResult<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let mut f = fs::OpenOptions::new().create(true).append(true).open(path)?;
    f.write_all(ids.iter().map(|i| format!("{i}\n")).collect::<String>().as_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rolling_log_keeps_the_tail() {
        let dir = tempfile::tempdir().unwrap();
        let s = StateStore::new(dir.path());
        for i in 0..510 {
            s.rolling_log("x.log", &format!("line {i}")).unwrap();
        }
        let t = fs::read_to_string(s.path("x.log")).unwrap();
        assert_eq!(t.lines().count(), GATE_LOG_KEEP + 1);
        assert!(t.ends_with("line 509\n"));
    }

    #[test]
    fn candidate_facts_keep_order_and_cap() {
        let dir = tempfile::tempdir().unwrap();
        let s = StateStore::new(dir.path());
        let mut m = Map::new();
        for i in 0..505 {
            m.insert(format!("j{i}"), Value::Null);
        }
        s.save_candidate_facts(m).unwrap();
        let back = s.candidate_facts();
        assert_eq!(back.len(), 500);
        assert_eq!(back.keys().next().unwrap(), "j5");
    }
}
