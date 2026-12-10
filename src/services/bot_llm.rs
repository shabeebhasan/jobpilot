//! The bot's model calls (`llm_text`, `_llm_once` and `run_claude` in `discord_bot.py`): one call
//! on Claude or ChatGPT (Codex CLI), optionally with the Upwork tools, and the RESULT_JSON reader.
//! An explicit backend never falls back silently; a usage limit is recorded for the scheduler.

use std::{path::PathBuf, process::Command, time::Duration};

use serde_json::{Value, json};

use crate::{
    config::Config,
    repositories::StateStore,
    services::{job_block::result_json, llm_limits, process},
};

/// Claude's Upwork servers, allowed when a step uses the tools.
pub const UPWORK_TOOLS: &str = "mcp__upwork,mcp__claude_ai_Upwork";
/// A preview step must never confirm.
pub const NO_CONFIRM: &str = "mcp__upwork__upwork__confirm_preview,mcp__claude_ai_Upwork__upwork__confirm_preview";
/// Read-only steps: every tool that writes is refused.
pub const NO_WRITE: &str = concat!(
    "mcp__upwork__upwork__manage_proposals,mcp__upwork__upwork__confirm_preview,mcp__upwork__upwork__send_message,",
    "mcp__upwork__upwork__update_profile,mcp__upwork__upwork__update_agency,mcp__upwork__upwork__respond_to_offer,",
    "mcp__upwork__upwork__submit_milestones,mcp__upwork__upwork__start_attachment_upload,",
    "mcp__upwork__upwork__confirm_attachment_upload"
);

/// One model call.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Step {
    pub prompt: String,
    pub effort: String,
    pub timeout: Duration,
    /// may use the Upwork MCP server
    pub mcp: bool,
    /// comma separated tool names it must not call
    pub disallowed: String,
    pub images: Vec<PathBuf>,
    /// None: the configured LLM_BACKEND
    pub backend: Option<String>,
}

impl Step {
    pub fn new(prompt: impl Into<String>, effort: &str, secs: u64) -> Self {
        Self {
            prompt: prompt.into(),
            effort: effort.into(),
            timeout: Duration::from_secs(secs),
            ..Default::default()
        }
    }
}

/// Runs one call on a named backend; Err only when the call could not finish (timeout).
pub trait StepRunner: Send + Sync {
    fn once(&self, backend: &str, step: &Step) -> Result<String, String>;
}

/// The real CLIs.
pub struct CliSteps {
    pub watcher_dir: PathBuf,
    pub path: String,
    pub claude_bin: String,
    pub chat_model: String,
    pub codex_bin: String,
    pub codex_model: String,
}

impl CliSteps {
    pub fn from_config(c: &Config) -> Self {
        let home = c.var("HOME", "");
        Self {
            watcher_dir: c.watcher_dir.clone(),
            path: format!(
                "{home}/.local/bin:/opt/homebrew/bin:/usr/local/bin:{}",
                c.var("PATH", "/usr/bin:/bin")
            ),
            claude_bin: c.var("CLAUDE_BIN", &format!("{home}/.local/bin/claude")),
            chat_model: c.var("DISCORD_CHAT_MODEL", "claude-sonnet-5"),
            codex_bin: c.var("CODEX_BIN", "/Applications/ChatGPT.app/Contents/Resources/codex"),
            codex_model: c.var("CODEX_MODEL", ""),
        }
    }
}

/// Tool names Codex must not offer: bare names and their `upwork__` forms, sorted.
pub fn codex_disabled_tools(disallowed: &str) -> String {
    let mut names: Vec<String> = disallowed
        .split(',')
        .filter(|t| !t.is_empty())
        .map(|t| t.rsplit("__").next().unwrap_or(t).to_string())
        .collect();
    names.sort();
    names.dedup();
    let both: Vec<String> = names
        .iter()
        .cloned()
        .chain(names.iter().map(|n| format!("upwork__{n}")))
        .collect();
    crate::support::py_json(&both)
}

impl StepRunner for CliSteps {
    fn once(&self, backend: &str, s: &Step) -> Result<String, String> {
        let secs = s.timeout.as_secs();
        if backend == "codex" {
            let out_file = std::env::temp_dir().join(format!(
                "jobpilot-bot-{}-{:?}.txt",
                std::process::id(),
                std::thread::current().id()
            ));
            let _ = std::fs::remove_file(&out_file);
            let mut cmd = Command::new(&self.codex_bin);
            cmd.args(["exec", "--skip-git-repo-check", "--ephemeral", "-s", "read-only"])
                .args(["-c", "approval_policy=\"never\""])
                .args(["-c", &format!("model_reasoning_effort=\"{}\"", s.effort)]);
            if !self.codex_model.is_empty() {
                cmd.args(["-m", &self.codex_model]);
            }
            for p in &s.images {
                cmd.arg("-i").arg(p);
            }
            if !s.mcp {
                cmd.args(["-c", "mcp_servers.upwork.enabled=false"]);
            }
            if s.mcp && !s.disallowed.is_empty() {
                cmd.args([
                    "-c",
                    &format!("mcp_servers.upwork.disabled_tools={}", codex_disabled_tools(&s.disallowed)),
                ]);
            }
            // the prompt goes on stdin: a long argument makes the CLI hang
            cmd.arg("-o")
                .arg(&out_file)
                .arg("-C")
                .arg(&self.watcher_dir)
                .arg("-")
                .env("PATH", &self.path);
            let r = process::run(cmd, Some(&s.prompt), s.timeout);
            let text = std::fs::read_to_string(&out_file).unwrap_or_default();
            let _ = std::fs::remove_file(&out_file);
            if r.timed_out() {
                return Err(format!("timed out after {secs} seconds"));
            }
            let both = format!("{}{}", r.err, r.out);
            if r.rc != 0 && llm_limits::is_limit(&both) {
                return Ok(both.trim().to_string());
            }
            let pick = [&text, &r.out, &r.err].into_iter().find(|t| !t.is_empty()).cloned();
            return Ok(pick.unwrap_or_else(|| "no answer".into()).trim().to_string());
        }
        let mut cmd = Command::new(&self.claude_bin);
        cmd.args(["-p", &s.prompt, "--model", &self.chat_model, "--effort", &s.effort]);
        if s.mcp {
            cmd.args(["--allowedTools", UPWORK_TOOLS]);
            if !s.disallowed.is_empty() {
                cmd.args(["--disallowedTools", &s.disallowed]);
            }
        }
        cmd.current_dir(&self.watcher_dir).env("PATH", &self.path);
        let r = process::run(cmd, None, s.timeout);
        if r.timed_out() {
            return Err(format!("timed out after {secs} seconds"));
        }
        Ok(format!("{}{}", r.out, r.err).trim().to_string())
    }
}

/// The bot's model front: backend policy, the MCP switch and usage-limit bookkeeping.
pub struct BotLlm<R: StepRunner> {
    pub runner: R,
    pub store: StateStore,
    pub llm_backend: String,
    pub draft_backend: String,
    pub mcp_enabled: bool,
    pub step_effort: String,
}

impl<R: StepRunner> BotLlm<R> {
    pub fn new(runner: R, c: &Config) -> Self {
        Self {
            runner,
            store: StateStore::new(&c.state_dir),
            llm_backend: c.var("LLM_BACKEND", "claude"),
            draft_backend: c.var("DRAFT_BACKEND", ""),
            mcp_enabled: c.var("UPWORK_MCP_ENABLED", "1") != "0",
            step_effort: c.var("STEP_EFFORT", "low"),
        }
    }

    /// `llm_text`: one call. In Codex-only mode Claude is refused unless drafting runs on Claude.
    pub fn text(&self, s: &Step) -> Result<String, String> {
        let explicit = s.backend.as_deref();
        if self.llm_backend == "codex"
            && !matches!(explicit, None | Some("codex"))
            && !(explicit == Some("claude") && !s.mcp && self.draft_backend == "claude")
        {
            return Ok(r#"RESULT_JSON: {"ok":false,"error":"Claude disabled: Codex-only mode."}"#.into());
        }
        if s.mcp && !self.mcp_enabled {
            return Ok(r#"RESULT_JSON: {"ok":false,"error":"Upwork MCP disabled by owner."}"#.into());
        }
        let backend = explicit.unwrap_or(&self.llm_backend);
        let out = self.runner.once(backend, s)?;
        if llm_limits::is_limit(&out) {
            let _ = llm_limits::mark(&self.store, backend, &out);
            eprintln!("{backend} usage limit");
        }
        Ok(out)
    }

    /// `run_claude`: one agent step read through its RESULT_JSON line. Tools are on when `allowed`
    /// names an MCP server.
    pub fn run(&self, prompt: &str, allowed: &str, disallowed: &str, secs: u64, backend: Option<&str>) -> Result<Value, String> {
        self.run_with_images(prompt, allowed, disallowed, secs, Vec::new(), backend)
    }

    pub fn run_with_images(
        &self,
        prompt: &str,
        allowed: &str,
        disallowed: &str,
        secs: u64,
        images: Vec<PathBuf>,
        backend: Option<&str>,
    ) -> Result<Value, String> {
        let step = Step {
            prompt: prompt.into(),
            effort: self.step_effort.clone(),
            timeout: Duration::from_secs(secs),
            mcp: allowed.contains("mcp__"),
            disallowed: disallowed.into(),
            images,
            backend: backend.map(str::to_string),
        };
        Ok(result_json(&self.text(&step)?))
    }

    /// Whether a backend is free of a usage limit right now.
    pub fn available(&self, backend: &str) -> bool {
        llm_limits::available(&self.store, backend)
    }

    /// `free_at`: when a cooling backend frees up, as "07:30 PM"; empty when it is free.
    pub fn free_at(&self, backend: &str) -> String {
        let t = self.store.cooldown_until(backend);
        if t > chrono::Local::now().timestamp() as f64 {
            chrono::DateTime::from_timestamp(t as i64, 0)
                .map(|d| d.with_timezone(&chrono::Local).format("%I:%M %p").to_string())
                .unwrap_or_default()
        } else {
            String::new()
        }
    }
}

/// The error text a failed step reports, as Python's `str(r.get("error", r))`.
pub fn error_of(r: &Value) -> String {
    match r.get("error") {
        Some(e) => crate::support::py_str(Some(e)),
        None => r.to_string(),
    }
}

/// A step result that only says it failed.
pub fn failed(error: impl Into<String>) -> Value {
    json!({"ok": false, "error": error.into()})
}

#[cfg(test)]
pub mod tests {
    use std::sync::Mutex;

    use super::*;

    /// Answers each call with the next canned text and records the backends asked.
    #[derive(Default)]
    pub struct FakeSteps {
        pub answers: Mutex<Vec<String>>,
        pub calls: Mutex<Vec<(String, Step)>>,
    }

    impl FakeSteps {
        pub fn with(answers: &[&str]) -> Self {
            Self {
                answers: Mutex::new(answers.iter().rev().map(|s| s.to_string()).collect()),
                calls: Mutex::default(),
            }
        }
    }

    impl StepRunner for FakeSteps {
        fn once(&self, backend: &str, step: &Step) -> Result<String, String> {
            self.calls.lock().unwrap().push((backend.into(), step.clone()));
            Ok(self.answers.lock().unwrap().pop().unwrap_or_default())
        }
    }

    fn llm(backend: &str, answers: &[&str]) -> (tempfile::TempDir, BotLlm<FakeSteps>) {
        let dir = tempfile::tempdir().unwrap();
        let mut env = std::collections::HashMap::new();
        env.insert("LLM_BACKEND".to_string(), backend.to_string());
        let c = Config::from_map(&env, dir.path().to_path_buf(), "/home");
        let mut l = BotLlm::new(FakeSteps::with(answers), &c);
        l.store = StateStore::new(dir.path());
        (dir, l)
    }

    #[test]
    fn codex_limit_never_falls_back_to_claude() {
        let limit = "You've hit your usage limit. Try again at 10:15 PM.";
        let (_d, l) = llm("codex", &[limit]);
        assert_eq!(l.text(&Step::new("read job", "low", 5)).unwrap(), limit);
        let calls = l.runner.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "codex");
        assert!(!l.available("codex"));
    }

    #[test]
    fn codex_mode_blocks_explicit_claude() {
        let (_d, l) = llm("codex", &["x"]);
        let mut s = Step::new("preview", "low", 5);
        s.backend = Some("claude".into());
        assert!(l.text(&s).unwrap().contains("Claude disabled"));
        assert!(l.runner.calls.lock().unwrap().is_empty());
    }

    #[test]
    fn run_reads_result_json_and_marks_tools() {
        let (_d, l) = llm("claude", &["work\nRESULT_JSON: {\"ok\":true,\"preview_id\":\"p\"}"]);
        let r = l.run("p", UPWORK_TOOLS, NO_CONFIRM, 5, Some("claude")).unwrap();
        assert_eq!(r["preview_id"], "p");
        let calls = l.runner.calls.lock().unwrap();
        assert!(calls[0].1.mcp);
        assert_eq!(calls[0].1.disallowed, NO_CONFIRM);
    }

    #[test]
    fn disabled_tool_list_matches_python() {
        assert_eq!(
            codex_disabled_tools("mcp__upwork__upwork__send_message,mcp__upwork__upwork__confirm_preview"),
            r#"["confirm_preview", "send_message", "upwork__confirm_preview", "upwork__send_message"]"#
        );
    }
}
