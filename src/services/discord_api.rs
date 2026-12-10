//! Discord's REST side: post messages (with buttons or a file), start threads, show typing and
//! answer button presses. Blocking, so the bot's services stay plain functions; the gateway
//! (events in) lives in the controller.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use reqwest::blocking::{Client, RequestBuilder, multipart};
use serde_json::{Value, json};

use crate::models::discord::{Button, Out, Press, PressReply};

/// Everything the bot sends.
pub trait Chat: Send + Sync {
    /// Posts a message; returns its id.
    fn send(&self, channel: u64, out: &Out) -> Result<u64, String>;
    fn edit_buttons(&self, channel: u64, message: u64, buttons: &[Button]) -> Result<(), String>;
    /// Starts a thread on a message; returns the thread's channel id.
    fn start_thread(&self, channel: u64, message: u64, name: &str) -> Result<u64, String>;
    fn typing(&self, channel: u64);
    /// The first answer to a button press.
    fn reply(&self, press: &Press, reply: &PressReply) -> Result<(), String>;
    /// An attachment's bytes.
    fn download(&self, url: &str) -> Result<Vec<u8>, String>;
}

/// Action rows of at most five buttons.
pub fn components(buttons: &[Button]) -> Value {
    let rows: Vec<Value> = buttons
        .chunks(5)
        .map(|row| {
            let items: Vec<Value> = row
                .iter()
                .map(|b| json!({"type": 2, "style": b.style as u8, "label": b.label, "custom_id": b.custom_id, "disabled": b.disabled}))
                .collect();
            json!({"type": 1, "components": items})
        })
        .collect();
    Value::Array(rows)
}

/// The JSON part of a message.
pub fn payload(out: &Out) -> Value {
    let mut p = json!({"content": out.content, "allowed_mentions": {"parse": []}});
    if !out.buttons.is_empty() {
        p["components"] = components(&out.buttons);
    }
    if let Some((name, _)) = &out.file {
        p["attachments"] = json!([{"id": 0, "filename": name}]);
    }
    p
}

pub struct RestChat {
    http: Client,
    token: String,
    base: String,
}

impl RestChat {
    pub fn new(token: &str) -> Self {
        Self {
            http: Client::builder()
                .timeout(Duration::from_secs(60))
                .user_agent("DiscordBot (https://shabeeb.baydot.net, 0.1)")
                .build()
                .expect("http client"),
            token: token.into(),
            base: "https://discord.com/api/v10".into(),
        }
    }

    /// Sends a request, waiting out rate limits and retrying network errors a few times.
    fn call(&self, build: impl Fn() -> RequestBuilder) -> Result<Value, String> {
        let mut last = String::new();
        for _ in 0..5 {
            let r = match build().header("Authorization", format!("Bot {}", self.token)).send() {
                Ok(r) => r,
                Err(e) => {
                    last = e.to_string();
                    std::thread::sleep(Duration::from_secs(2));
                    continue;
                }
            };
            let status = r.status().as_u16();
            let body: Value = r.json().unwrap_or(Value::Null);
            if status == 429 {
                let wait = body.get("retry_after").and_then(Value::as_f64).unwrap_or(1.0);
                std::thread::sleep(Duration::from_secs_f64(wait.clamp(0.1, 60.0)));
                last = "rate limited".into();
                continue;
            }
            if status >= 500 {
                last = format!("HTTP {status}");
                std::thread::sleep(Duration::from_secs(2));
                continue;
            }
            if status >= 400 {
                return Err(format!("HTTP {status}: {body}"));
            }
            return Ok(body);
        }
        Err(last)
    }

    fn id_of(v: &Value) -> Result<u64, String> {
        v.get("id")
            .and_then(Value::as_str)
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| format!("no id in {v}"))
    }
}

impl Chat for RestChat {
    fn send(&self, channel: u64, out: &Out) -> Result<u64, String> {
        let url = format!("{}/channels/{channel}/messages", self.base);
        let body = payload(out);
        let v = match &out.file {
            None => self.call(|| self.http.post(&url).json(&body))?,
            Some((name, bytes)) => self.call(|| {
                let form = multipart::Form::new()
                    .text("payload_json", body.to_string())
                    .part("files[0]", multipart::Part::bytes(bytes.clone()).file_name(name.clone()));
                self.http.post(&url).multipart(form)
            })?,
        };
        Self::id_of(&v)
    }

    fn edit_buttons(&self, channel: u64, message: u64, buttons: &[Button]) -> Result<(), String> {
        let url = format!("{}/channels/{channel}/messages/{message}", self.base);
        let body = json!({"components": components(buttons)});
        self.call(|| self.http.patch(&url).json(&body)).map(|_| ())
    }

    fn start_thread(&self, channel: u64, message: u64, name: &str) -> Result<u64, String> {
        let url = format!("{}/channels/{channel}/messages/{message}/threads", self.base);
        let body = json!({"name": name});
        Self::id_of(&self.call(|| self.http.post(&url).json(&body))?)
    }

    fn typing(&self, channel: u64) {
        let url = format!("{}/channels/{channel}/typing", self.base);
        let _ = self
            .http
            .post(&url)
            .header("Authorization", format!("Bot {}", self.token))
            .send();
    }

    fn reply(&self, press: &Press, reply: &PressReply) -> Result<(), String> {
        let url = format!("{}/interactions/{}/{}/callback", self.base, press.id, press.token);
        let body = match reply {
            PressReply::Defer => json!({"type": 6}),
            PressReply::Message { content, ephemeral } => {
                json!({"type": 4, "data": {"content": content, "flags": if *ephemeral { 64 } else { 0 },
                    "allowed_mentions": {"parse": []}}})
            }
            PressReply::Buttons(b) => json!({"type": 7, "data": {"components": components(b)}}),
        };
        // an interaction token answers once: no retries beyond the rate-limit wait
        let r = self.http.post(&url).json(&body).send().map_err(|e| e.to_string())?;
        if r.status().is_success() {
            Ok(())
        } else {
            Err(format!("HTTP {}", r.status()))
        }
    }

    fn download(&self, url: &str) -> Result<Vec<u8>, String> {
        let r = self.http.get(url).send().map_err(|e| e.to_string())?;
        if !r.status().is_success() {
            return Err(format!("HTTP {}", r.status()));
        }
        r.bytes().map(|b| b.to_vec()).map_err(|e| e.to_string())
    }
}

/// Shows "typing..." in a channel until dropped (Discord clears it after ten seconds).
pub struct Typing {
    stop: Arc<AtomicBool>,
}

impl Typing {
    pub fn start(chat: Arc<dyn Chat>, channel: u64) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        std::thread::spawn(move || {
            while !flag.load(Ordering::Relaxed) {
                chat.typing(channel);
                for _ in 0..16 {
                    if flag.load(Ordering::Relaxed) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(500));
                }
            }
        });
        Self { stop }
    }
}

impl Drop for Typing {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::discord::{Action, Style};

    #[test]
    fn message_payloads() {
        let out = Out::with_buttons("hi", vec![Button::new("Send A", Style::Primary, &Action::Send("A".into()))]);
        let p = payload(&out);
        assert_eq!(p["components"][0]["components"][0]["custom_id"], "snd|A");
        assert_eq!(p["components"][0]["components"][0]["style"], 1);
        assert_eq!(p["allowed_mentions"]["parse"], json!([]));
        let f = payload(&Out::with_file("x", "a.txt", b"1".to_vec()));
        assert_eq!(f["attachments"][0]["filename"], "a.txt");
        assert!(f.get("components").is_none());
    }
}
