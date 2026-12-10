//! Plain text from a model, no tools: proposal drafts (was `draft_codex.py`) and short answers
//! (was `runner_llm.py`). ChatGPT (Codex CLI) and Claude back each other up.

use std::{path::PathBuf, process::Command, time::Duration};

use crate::{
    config::Config,
    services::{agent::Backend, llm_limits, process},
};

#[derive(Debug, Clone, PartialEq)]
pub enum TextError {
    /// usage limit reached; the text says when it resets
    Limit(String),
    Failed(String),
}

pub trait TextModel: Send + Sync {
    /// One drafting call on the given backend.
    fn draft(&self, backend: Backend, prompt: &str) -> Result<String, TextError>;
    /// A short answer: Codex first, then Claude with no tools.
    fn text(&self, prompt: &str, timeout: Duration) -> Result<String, String>;
}

pub struct CliText {
    pub watcher_dir: PathBuf,
    pub path: String,
    pub codex_bin: String,
    pub codex_model: String,
    pub codex_effort: String,
    pub codex_timeout: Duration,
    pub claude_bin: String,
    pub draft_model: String,
    pub draft_effort: String,
}

impl CliText {
    pub fn from_config(c: &Config) -> Self {
        let home = c.var("HOME", "");
        Self {
            watcher_dir: c.watcher_dir.clone(),
            path: format!("{home}/.local/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin"),
            codex_bin: c.var("CODEX_BIN", "/Applications/ChatGPT.app/Contents/Resources/codex"),
            codex_model: c.var("CODEX_MODEL", ""),
            codex_effort: c.var("CODEX_EFFORT", "medium"),
            codex_timeout: Duration::from_secs(c.var("CODEX_TIMEOUT", "420").parse().unwrap_or(420)),
            claude_bin: c.var("CLAUDE_BIN", &format!("{home}/.local/bin/claude")),
            draft_model: c.var("DRAFT_MODEL", &c.var("WATCHER_MODEL", "claude-sonnet-5")),
            draft_effort: c.var("DRAFT_EFFORT", "medium"),
        }
    }

    fn codex(&self, extra: &[&str], effort: &str, prompt: &str, timeout: Duration) -> (process::Run, String) {
        let out_file = std::env::temp_dir().join(format!(
            "jobpilot-text-{}-{:?}.txt",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_file(&out_file);
        let mut cmd = Command::new(&self.codex_bin);
        cmd.args(["exec", "--skip-git-repo-check", "--ephemeral", "--sandbox", "read-only"])
            .args(extra);
        cmd.args(["-c", &format!("model_reasoning_effort=\"{effort}\"")]);
        if !self.codex_model.is_empty() {
            cmd.args(["-m", &self.codex_model]);
        }
        // the prompt goes on stdin: a 25 KB argument makes the CLI hang
        cmd.arg("-o")
            .arg(&out_file)
            .arg("-C")
            .arg(&self.watcher_dir)
            .arg("-")
            .env("PATH", &self.path);
        let run = process::run(cmd, Some(prompt), timeout);
        let text = std::fs::read_to_string(&out_file).unwrap_or_default();
        let _ = std::fs::remove_file(&out_file);
        (run, text)
    }
}

impl TextModel for CliText {
    fn draft(&self, backend: Backend, prompt: &str) -> Result<String, TextError> {
        let (run, text) = match backend {
            Backend::Codex => {
                let (run, text) = self.codex(&[], &self.codex_effort, prompt, self.codex_timeout);
                (run, text.trim().to_string())
            }
            Backend::Claude => {
                let mut cmd = Command::new(&self.claude_bin);
                cmd.args([
                    "-p",
                    prompt,
                    "--model",
                    &self.draft_model,
                    "--effort",
                    &self.draft_effort,
                    "--allowedTools",
                    "",
                ]);
                cmd.env("PATH", &self.path);
                let run = process::run(cmd, None, Duration::from_secs(600));
                let text = run.out.trim().to_string();
                (run, text)
            }
        };
        if run.timed_out() {
            return Err(TextError::Failed("timed out".into()));
        }
        let all = format!("{}{}", run.err, run.out);
        if run.rc != 0 && llm_limits::is_limit(&all) {
            return Err(TextError::Limit(all));
        }
        if run.rc != 0 {
            let tail: String = if run.err.is_empty() { &run.out } else { &run.err }
                .chars()
                .rev()
                .take(300)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            return Err(TextError::Failed(format!("exit {}: {}", run.rc, tail.trim())));
        }
        Ok(text)
    }

    fn text(&self, prompt: &str, timeout: Duration) -> Result<String, String> {
        let extra = ["-c", "approval_policy=\"never\"", "-c", "mcp_servers.upwork.enabled=false"];
        let (run, text) = self.codex(&extra, "low", prompt, timeout);
        let codex_error = if run.rc != 0 {
            format!(
                "Codex runner failed: {}",
                run.err
                    .chars()
                    .rev()
                    .take(500)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect::<String>()
            )
        } else if text.trim().is_empty() {
            "Codex runner returned no answer".to_string()
        } else {
            return Ok(text);
        };
        let mut cmd = Command::new(&self.claude_bin);
        cmd.args(["-p", "--model", "sonnet", "--output-format", "text", "--tools", ""])
            .current_dir("/tmp")
            .env("PATH", &self.path);
        let r = process::run(cmd, Some(prompt), timeout);
        if r.rc != 0 || r.out.trim().is_empty() {
            let tail = if r.err.is_empty() { &r.out } else { &r.err };
            return Err(format!(
                "{codex_error}; Claude fallback failed: {}",
                tail.chars()
                    .rev()
                    .take(300)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect::<String>()
            ));
        }
        Ok(r.out)
    }
}
