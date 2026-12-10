//! Codex App Server transport (`codex_approval.py`): JSON-RPC over the CLI's stdin/stdout. Every
//! write-tool approval goes to the owner's callback; shell, file and unknown approval requests are
//! always declined, and an unanswered tool approval is declined too.

use std::{
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{Receiver, RecvTimeoutError, channel},
    time::{Duration, Instant},
};

use regex::Regex;
use serde_json::{Map, Value, json};

pub const READ_TOOLS: [&str; 6] = [
    "list_accounts",
    "find_jobs",
    "list_freelancer_proposals",
    "get_profile",
    "get_tool_help",
    "get_preview",
];

pub const CLOSED: &str = "Codex approval connection closed; outcome requires checking.";

/// One JSON message per line, both ways.
pub trait Transport {
    fn send(&mut self, value: &Value) -> Result<(), String>;
    /// The next message; Err on timeout or when the server went away.
    fn receive(&mut self, deadline: Instant) -> Result<Value, String>;
}

impl<T: Transport + ?Sized> Transport for Box<T> {
    fn send(&mut self, value: &Value) -> Result<(), String> {
        (**self).send(value)
    }

    fn receive(&mut self, deadline: Instant) -> Result<Value, String> {
        (**self).receive(deadline)
    }
}

/// The owner's answer to a tool approval: Ok(None) declines, Ok(Some(response)) answers,
/// Err stops the whole run (as an exception inside the Python callback did).
pub type Approve<'a> = Box<dyn FnMut(&str, &Value, &Value, &[Value]) -> Result<Option<Value>, String> + 'a>;

/// A running `codex app-server`.
pub struct CodexProcess {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
}

impl CodexProcess {
    pub fn spawn(binary: &str, cwd: &PathBuf, write_tool: Option<&str>) -> Result<Self, String> {
        let enabled: Vec<String> = READ_TOOLS
            .iter()
            .copied()
            .chain(write_tool)
            .map(|n| format!("upwork__{n}"))
            .collect();
        let mut child = Command::new(binary)
            .args(["app-server", "-c"])
            .arg(format!(
                "mcp_servers.upwork.enabled_tools={}",
                crate::support::py_json(&enabled)
            ))
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        let stdin = child.stdin.take().ok_or("no stdin")?;
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let (tx, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(l) = line else { break };
                if tx.send(l).is_err() {
                    break;
                }
            }
        });
        Ok(Self { child, stdin, lines })
    }
}

impl Transport for CodexProcess {
    fn send(&mut self, value: &Value) -> Result<(), String> {
        writeln!(self.stdin, "{}", crate::support::py_json(value))
            .and_then(|_| self.stdin.flush())
            .map_err(|e| e.to_string())
    }

    fn receive(&mut self, deadline: Instant) -> Result<Value, String> {
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) if line.trim().is_empty() => continue,
                Ok(line) => return serde_json::from_str(&line).map_err(|e| e.to_string()),
                Err(RecvTimeoutError::Timeout) => return Err("timed out".into()),
                Err(RecvTimeoutError::Disconnected) => return Err(CLOSED.into()),
            }
        }
    }
}

impl Drop for CodexProcess {
    /// terminate, wait five seconds, then kill (as the Python `finally` did)
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = Command::new("kill").args(["-TERM", &self.child.id().to_string()]).status();
            let end = Instant::now() + Duration::from_secs(5);
            while Instant::now() < end {
                if !matches!(self.child.try_wait(), Ok(None)) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

pub struct ApprovalRunner<'a, T: Transport> {
    pub transport: T,
    pub approve: Option<Approve<'a>>,
    pub calls: Vec<Value>,
    items: Map<String, Value>,
    seq: u64,
    deadline: Instant,
}

/// `str(x)` of a JSON error payload, readable enough for a Discord line.
fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

impl<'a, T: Transport> ApprovalRunner<'a, T> {
    pub fn new(transport: T, approve: Option<Approve<'a>>) -> Self {
        Self {
            transport,
            approve,
            calls: Vec::new(),
            items: Map::new(),
            seq: 0,
            deadline: Instant::now() + Duration::from_secs(1200),
        }
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.seq += 1;
        let id = self.seq;
        self.transport.send(&json!({"id": id, "method": method, "params": params}))?;
        loop {
            let event = self.transport.receive(self.deadline)?;
            if event.get("id") == Some(&json!(id)) && event.get("method").is_none() {
                if let Some(e) = event.get("error") {
                    return Err(text(e));
                }
                return Ok(event.get("result").cloned().unwrap_or_else(|| json!({})));
            }
            self.event(&event)?;
        }
    }

    /// Handles one server message: records tool calls and answers approval requests.
    pub fn event(&mut self, event: &Value) -> Result<(), String> {
        let method = event.get("method").and_then(Value::as_str).unwrap_or_default().to_string();
        let empty = json!({});
        let params = event.get("params").unwrap_or(&empty);
        if method == "item/started" || method == "item/completed" {
            let item = params.get("item").cloned().ok_or("item missing")?;
            let id = item.get("id").map(text).ok_or("item id missing")?;
            if method == "item/completed" && item.get("type").and_then(Value::as_str) == Some("mcpToolCall") {
                self.calls.push(item.clone());
            }
            self.items.insert(id, item);
        }
        let Some(id) = event.get("id") else { return Ok(()) };
        if method.is_empty() {
            return Ok(());
        }
        let reply = if [
            "item/tool/requestUserInput",
            "tool/requestUserInput",
            "mcpServer/elicitation/request",
        ]
        .contains(&method.as_str())
        {
            let item_id = params.get("itemId").map(text).unwrap_or_default();
            let item = self.items.get(&item_id).cloned().unwrap_or_else(|| json!({}));
            let calls = self.calls.clone();
            let answer = match self.approve.as_mut() {
                Some(f) => f(&method, params, &item, &calls)?,
                None => None,
            };
            let result = answer.unwrap_or_else(|| {
                if method == "mcpServer/elicitation/request" {
                    json!({"action": "decline", "content": null})
                } else {
                    let mut answers = Map::new();
                    for q in params.get("questions").and_then(Value::as_array).into_iter().flatten() {
                        answers.insert(q.get("id").map(text).unwrap_or_default(), json!({"answers": ["Cancel"]}));
                    }
                    json!({"answers": answers})
                }
            });
            json!({"id": id, "result": result})
        } else if method.ends_with("/requestApproval") {
            // never grant shell or file permissions
            json!({"id": id, "result": {"decision": "decline"}})
        } else {
            json!({"id": id, "error": {"code": -32601, "message": "Unsupported user request"}})
        };
        self.transport.send(&reply)
    }

    /// One turn with `prompt`; the result is its last RESULT_JSON line. Err on timeout, a failed
    /// turn or a broken connection: the caller must treat the outcome as unknown.
    pub fn run(&mut self, cwd: &str, model: &str, prompt: &str, timeout: Duration) -> Result<(Value, Vec<Value>), String> {
        self.deadline = Instant::now() + timeout;
        self.request(
            "initialize",
            json!({"clientInfo": {"name": "upwork_discord", "version": "1.0"}, "capabilities": {"experimentalApi": true}}),
        )?;
        self.transport.send(&json!({"method": "initialized"}))?;
        let mut params = json!({"cwd": cwd, "ephemeral": true, "approvalPolicy": "on-request",
            "approvalsReviewer": "user", "sandbox": "read-only"});
        if !model.is_empty() {
            params["model"] = json!(model);
        }
        let thread = self.request("thread/start", params)?;
        let thread_id = thread.pointer("/thread/id").cloned().ok_or("no thread id")?;
        self.request(
            "turn/start",
            json!({"threadId": thread_id, "input": [{"type": "text", "text": prompt, "text_elements": []}], "effort": "low"}),
        )?;
        loop {
            let event = self.transport.receive(self.deadline)?;
            self.event(&event)?;
            if event.get("method").and_then(Value::as_str) == Some("turn/completed") {
                let turn = event.pointer("/params/turn").cloned().unwrap_or_default();
                if turn.get("status").and_then(Value::as_str) != Some("completed") {
                    let why = turn.get("error").filter(|e| !e.is_null()).or(turn.get("status"));
                    return Err(why.map(text).unwrap_or_else(|| "None".into()));
                }
                break;
            }
        }
        let output: Vec<String> = self
            .items
            .values()
            .filter(|i| i.get("type").and_then(Value::as_str) == Some("agentMessage"))
            .map(|i| i.get("text").map(text).unwrap_or_default())
            .collect();
        let output = output.join("\n");
        let found = Regex::new(r"RESULT_JSON:\s*(\{.*\})").unwrap();
        let result = match found.captures_iter(&output).last() {
            Some(c) => serde_json::from_str(&c[1]).map_err(|e| e.to_string())?,
            None => {
                let n = output.chars().count();
                let tail: String = output.chars().skip(n.saturating_sub(800)).collect();
                json!({"ok": false, "error": if tail.is_empty() { "No result".to_string() } else { tail }})
            }
        };
        Ok((result, self.calls.clone()))
    }
}

/// The tool a call used, without its server prefix.
pub fn tool_name(item: &Value) -> String {
    let t = item.get("tool").and_then(Value::as_str).unwrap_or_default();
    t.rsplit("__").next().unwrap_or_default().to_string()
}

/// A call's structured result, including JSON returned as text content.
pub fn tool_result(item: &Value) -> Value {
    let empty = json!({});
    let result = item.get("result").filter(|r| !r.is_null()).unwrap_or(&empty);
    if let Some(s) = result.get("structuredContent").filter(|s| !s.is_null()) {
        return s.clone();
    }
    let mut values: Vec<Value> = result
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|c| c.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|c| {
            c.get("text")
                .and_then(Value::as_str)
                .and_then(|t| serde_json::from_str(t).ok())
        })
        .collect();
    if values.len() == 1 {
        values.remove(0)
    } else {
        Value::Array(values)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Plays back scripted server messages and records what the runner sent.
    #[derive(Default)]
    pub struct FakeTransport {
        pub incoming: Vec<Value>,
        pub sent: Vec<Value>,
    }

    impl Transport for FakeTransport {
        fn send(&mut self, value: &Value) -> Result<(), String> {
            self.sent.push(value.clone());
            Ok(())
        }

        fn receive(&mut self, _deadline: Instant) -> Result<Value, String> {
            if self.incoming.is_empty() {
                return Err(CLOSED.into());
            }
            Ok(self.incoming.remove(0))
        }
    }

    pub fn request_for(tool: &str, args: Value) -> Value {
        json!({"serverName": "upwork", "mode": "form", "message": format!("Allow tool \"upwork__{tool}\"?"),
            "_meta": {"codex_approval_kind": "mcp_tool_call", "tool_params": args}})
    }

    #[test]
    fn unanswered_tool_approval_is_declined() {
        let mut r = ApprovalRunner::new(FakeTransport::default(), None);
        r.event(&json!({"id": "approval-1", "method": "mcpServer/elicitation/request",
            "params": request_for("manage_proposals", json!({}))}))
            .unwrap();
        assert_eq!(r.transport.sent[0]["result"]["action"], "decline");
    }

    #[test]
    fn unknown_permission_request_is_never_accepted() {
        let mut r = ApprovalRunner::new(FakeTransport::default(), None);
        r.event(&json!({"id": 1, "method": "item/commandExecution/requestApproval", "params": {}}))
            .unwrap();
        assert_eq!(r.transport.sent[0]["result"]["decision"], "decline");
        r.event(&json!({"id": 2, "method": "something/else", "params": {}})).unwrap();
        assert_eq!(r.transport.sent[1]["error"]["code"], -32601);
    }

    #[test]
    fn a_turn_returns_its_result_and_calls() {
        let call = json!({"id": "c1", "type": "mcpToolCall", "tool": "upwork__list_accounts", "status": "completed",
            "result": {"content": [{"type": "text", "text": "{\"org\": 1}"}]}});
        let fake = FakeTransport {
            incoming: vec![
                json!({"id": 1, "result": {}}),
                json!({"id": 2, "result": {"thread": {"id": "t"}}}),
                json!({"method": "item/completed", "params": {"item": call}}),
                json!({"id": 3, "result": {}}),
                json!({"method": "item/completed", "params": {"item": {"id": "m", "type": "agentMessage",
                    "text": "done\nRESULT_JSON: {\"ok\":true}"}}}),
                json!({"method": "turn/completed", "params": {"turn": {"status": "completed"}}}),
            ],
            sent: Vec::new(),
        };
        let mut r = ApprovalRunner::new(fake, None);
        let (result, calls) = r.run(".", "", "go", Duration::from_secs(5)).unwrap();
        assert_eq!(result["ok"], true);
        assert_eq!(tool_name(&calls[0]), "list_accounts");
        assert_eq!(tool_result(&calls[0])["org"], 1);
        assert_eq!(r.transport.sent[1], json!({"method": "initialized"}));
    }

    #[test]
    fn a_closed_connection_is_an_error() {
        let mut r = ApprovalRunner::new(FakeTransport::default(), None);
        assert_eq!(r.run(".", "", "go", Duration::from_secs(5)).unwrap_err(), CLOSED);
    }
}
