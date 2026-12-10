//! The Discord bot's state files, same names and bytes as the Python bot:
//! `discord-threads.json` (thread id -> job block), `discord-pending.json` (Claude previews
//! waiting for Confirm), `discord-shown.txt`, `recent_portfolio.txt`, `apply-threads.json`,
//! `claude-chat.json`, `portfolio-feed-seen.json`.
//!
//! Every read-modify-write holds one lock, so two presses can never both take the same pending
//! preview and two edits can never overwrite each other's block.

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
};

use serde_json::{Map, Value};

use crate::support::{ascii_only, py_json};

pub struct BotStore {
    pub dir: PathBuf,
    lock: Mutex<()>,
}

/// `json.dumps(value)`.
pub fn dumps(value: &impl serde::Serialize) -> String {
    ascii_only(&py_json(value))
}

fn read_map(path: &Path) -> Map<String, Value> {
    fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

impl BotStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            lock: Mutex::default(),
        }
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    fn guard(&self) -> MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn threads(&self) -> Map<String, Value> {
        read_map(&self.path("discord-threads.json"))
    }

    /// The saved block for a thread.
    pub fn block(&self, tid: &str) -> Option<String> {
        self.threads().get(tid).and_then(Value::as_str).map(str::to_string)
    }

    fn save_threads(&self, d: &Map<String, Value>) -> std::io::Result<()> {
        let tmp = self.path("discord-threads.tmp");
        fs::write(&tmp, dumps(d))?;
        fs::rename(tmp, self.path("discord-threads.json"))
    }

    /// Load, change and save the thread map under the lock.
    pub fn update_threads<T>(&self, f: impl FnOnce(&mut Map<String, Value>) -> T) -> std::io::Result<T> {
        let _g = self.guard();
        let mut d = self.threads();
        let out = f(&mut d);
        self.save_threads(&d)?;
        Ok(out)
    }

    /// Saves `updated` only while the thread still holds `expected`; false on a conflict.
    pub fn replace_block(&self, tid: &str, expected: &str, updated: &str) -> std::io::Result<bool> {
        let _g = self.guard();
        let mut d = self.threads();
        if d.get(tid).and_then(Value::as_str) != Some(expected) {
            return Ok(false);
        }
        d.insert(tid.into(), Value::String(updated.into()));
        self.save_threads(&d)?;
        Ok(true)
    }

    pub fn pending(&self) -> Map<String, Value> {
        read_map(&self.path("discord-pending.json"))
    }

    pub fn add_pending(&self, key: &str, item: Value) -> std::io::Result<()> {
        let _g = self.guard();
        let mut d = self.pending();
        d.insert(key.into(), item);
        fs::write(self.path("discord-pending.json"), dumps(&d))
    }

    /// Takes a pending preview out; None when it was already used or cancelled.
    pub fn take_pending(&self, key: &str) -> Option<Value> {
        let _g = self.guard();
        let mut d = self.pending();
        let item = d.shift_remove(key);
        let _ = fs::write(self.path("discord-pending.json"), dumps(&d));
        item
    }

    pub fn shown(&self) -> Vec<String> {
        fs::read_to_string(self.path("discord-shown.txt"))
            .map(|t| t.split_whitespace().map(String::from).collect())
            .unwrap_or_default()
    }

    pub fn append_line(&self, name: &str, text: &str) -> std::io::Result<()> {
        let mut f = fs::OpenOptions::new().create(true).append(true).open(self.path(name))?;
        f.write_all(text.as_bytes())
    }

    pub fn mark_shown(&self, report: &str) -> std::io::Result<()> {
        self.append_line("discord-shown.txt", &format!("{report}\n"))
    }

    /// The last `n` portfolio items attached, `; ` joined, or "none".
    pub fn recent_portfolio(&self, n: usize) -> String {
        let Ok(t) = fs::read_to_string(self.path("recent_portfolio.txt")) else {
            return "none".into();
        };
        let lines = crate::support::splitlines(&t);
        let last = lines[lines.len().saturating_sub(n)..].join("; ");
        if last.is_empty() { "none".into() } else { last }
    }

    /// Small JSON maps the side flows keep (apply threads, chat session).
    pub fn map(&self, name: &str) -> Map<String, Value> {
        read_map(&self.path(name))
    }

    pub fn save_map(&self, name: &str, d: &Map<String, Value>) -> std::io::Result<()> {
        fs::write(self.path(name), dumps(d))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_is_taken_once() {
        let dir = tempfile::tempdir().unwrap();
        let s = BotStore::new(dir.path());
        s.add_pending("1", serde_json::json!({"kind": "proposal"})).unwrap();
        assert!(s.take_pending("1").is_some());
        assert!(s.take_pending("1").is_none());
        assert_eq!(fs::read_to_string(dir.path().join("discord-pending.json")).unwrap(), "{}");
    }

    #[test]
    fn blocks_change_only_from_what_was_read() {
        let dir = tempfile::tempdir().unwrap();
        let s = BotStore::new(dir.path());
        s.update_threads(|d| d.insert("7".into(), "old é".into())).unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join("discord-threads.json")).unwrap(),
            "{\"7\": \"old \\u00e9\"}"
        );
        assert!(!s.replace_block("7", "other", "new").unwrap());
        assert!(s.replace_block("7", "old é", "new").unwrap());
        assert_eq!(s.block("7").as_deref(), Some("new"));
        assert_eq!(s.recent_portfolio(8), "none");
        s.append_line("recent_portfolio.txt", "a\nb\n").unwrap();
        assert_eq!(s.recent_portfolio(8), "a; b");
    }
}
