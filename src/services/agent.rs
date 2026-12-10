//! Runs one headless model call. The Upwork connector is only reachable inside the `claude` CLI
//! (or Codex with the Upwork MCP added), so the scan drives those CLIs rather than an API.

use std::{path::PathBuf, process::Command, time::Duration};

use crate::{
    config::Config,
    services::{llm_limits, process},
};

/// Exit code for "this backend hit its usage limit" (as in check.sh).
pub const LIMIT_RC: i32 = 75;
pub use crate::services::process::TIMEOUT_RC;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    Claude,
    Codex,
}

impl Backend {
    pub fn parse(s: &str) -> Self {
        if s == "codex" { Self::Codex } else { Self::Claude }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub rc: i32,
    /// stdout as `$(...)` would keep it
    pub out: String,
    /// stderr, for the log and the limit check
    pub err: String,
}

pub trait Agent {
    fn run(&self, backend: Backend, prompt: &str, model: &str) -> Run;
}

/// Read-only Upwork tools only: the scan can never submit, message or edit anything.
pub const CLAUDE_TOOLS: &str = concat!(
    "mcp__claude_ai_Upwork__upwork__list_accounts,mcp__claude_ai_Upwork__upwork__get_tool_help,mcp__upwork,",
    "mcp__upwork__find_jobs,mcp__upwork__get_freelancer_dashboard,mcp__claude_ai_Upwork__upwork__find_jobs,",
    "mcp__claude_ai_Upwork__upwork__get_freelancer_dashboard,Bash(date:*),Bash(cat:*),Bash(grep:*),Bash(echo:*),",
    "Bash(touch:*),Read,Write,Edit"
);

pub struct CliAgent {
    pub watcher_dir: PathBuf,
    pub path: String,
    pub effort: String,
    pub codex_bin: String,
    pub codex_model: String,
    pub timeout: Duration,
}

impl CliAgent {
    pub fn from_config(c: &Config) -> Self {
        let home = c.var("HOME", "");
        let path = format!(
            "{home}/.local/bin:/opt/homebrew/bin:/usr/local/bin:{}",
            c.var("PATH", "/usr/bin:/bin")
        );
        Self {
            watcher_dir: c.watcher_dir.clone(),
            path,
            effort: c.var("WATCHER_EFFORT", "medium"),
            codex_bin: c.var("CODEX_BIN", "/Applications/ChatGPT.app/Contents/Resources/codex"),
            codex_model: c.var("CODEX_MODEL", ""),
            timeout: Duration::from_secs(c.var("SCAN_TIMEOUT_SECS", "1800").parse().unwrap_or(1800)),
        }
    }

    /// Is the `claude` CLI on the PATH the scan will use?
    pub fn has_claude(&self) -> bool {
        self.path.split(':').any(|d| std::path::Path::new(d).join("claude").is_file())
    }

    fn exec(&self, mut cmd: Command, stdin: Option<&str>) -> Run {
        cmd.env("PATH", &self.path).current_dir(&self.watcher_dir);
        let r = process::run(cmd, stdin, self.timeout);
        let mut err = r.err;
        if r.rc == TIMEOUT_RC {
            err.push_str(&format!("\nscan call stopped after {} s\n", self.timeout.as_secs()));
        }
        Run {
            rc: r.rc,
            out: r.out.trim_end_matches('\n').to_string(),
            err,
        }
    }
}

impl Agent for CliAgent {
    fn run(&self, backend: Backend, prompt: &str, model: &str) -> Run {
        match backend {
            Backend::Claude => {
                let mut cmd = Command::new("claude");
                cmd.args([
                    "-p",
                    prompt,
                    "--model",
                    model,
                    "--effort",
                    &self.effort,
                    "--allowedTools",
                    CLAUDE_TOOLS,
                ]);
                let run = self.exec(cmd, None);
                // the limit message can be on either stream
                if run.rc != 0 && llm_limits::is_limit(&format!("{}\n{}", run.out, run.err)) {
                    Run { rc: LIMIT_RC, ..run }
                } else {
                    run
                }
            }
            Backend::Codex => {
                // needs the Upwork MCP added to Codex once: codex mcp add upwork --url https://mcp.upwork.com/mcp
                let out_file = std::env::temp_dir().join(format!("jobpilot-codex-{}.txt", std::process::id()));
                let _ = std::fs::remove_file(&out_file);
                let mut cmd = Command::new(&self.codex_bin);
                cmd.args([
                    "exec",
                    "--skip-git-repo-check",
                    "--ephemeral",
                    "-s",
                    "read-only",
                    "-c",
                    "approval_policy=\"never\"",
                ]);
                cmd.args(["-c", &format!("model_reasoning_effort=\"{}\"", self.effort)]);
                if !self.codex_model.is_empty() {
                    cmd.args(["-m", &self.codex_model]);
                }
                cmd.args([
                    "-c",
                    r#"mcp_servers.upwork.enabled_tools=["upwork__find_jobs","upwork__get_tool_help","upwork__list_accounts"]"#,
                ]);
                cmd.args(["-c", r#"mcp_servers.upwork.disabled_tools=["manage_proposals","upwork__manage_proposals","confirm_preview","upwork__confirm_preview","send_message","upwork__send_message","update_profile","upwork__update_profile","respond_to_offer","upwork__respond_to_offer"]"#]);
                cmd.arg("-o").arg(&out_file).arg("-C").arg(&self.watcher_dir).arg("-");
                let mut run = self.exec(cmd, Some(prompt));
                let auth = [
                    "invalid_grant",
                    "invalid_token",
                    "failed to refresh OAuth",
                    "Refresh token is expired",
                ];
                let mut out = String::new();
                if auth.iter().any(|a| run.err.contains(a)) {
                    run.rc = 1;
                    out.push_str("Upwork authentication expired; run codex mcp login upwork.\n");
                }
                out.push_str(&std::fs::read_to_string(&out_file).unwrap_or_default());
                let _ = std::fs::remove_file(&out_file);
                let rc = if run.rc != 0 && llm_limits::is_limit(&run.err) {
                    LIMIT_RC
                } else {
                    run.rc
                };
                Run {
                    rc,
                    out: out.trim_end_matches('\n').to_string(),
                    err: run.err,
                }
            }
        }
    }
}
