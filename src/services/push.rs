//! Where a scan tells Shabeeb about jobs: ntfy on his phone (the main channel), optional Telegram
//! and WhatsApp, and the Mac itself. All best effort: a failed push is logged, never fatal.

use std::{process::Command, time::Duration};

use crate::config::Config;

#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub title: String,
    pub priority: &'static str,
    pub tags: &'static str,
    pub body: String,
}

pub trait Push {
    /// false when it could not be delivered
    fn send(&self, m: &Message) -> bool;
    fn enabled(&self) -> bool;
}

/// ntfy.sh: plain pushes, no account. Retries like `curl --retry 4 --retry-delay 2 --max-time 20`.
pub struct Ntfy {
    pub url: Option<String>,
    client: reqwest::blocking::Client,
}

impl Ntfy {
    pub fn from_config(c: &Config) -> Self {
        let topic = c.var("NTFY_TOPIC", "");
        let url = (!topic.is_empty()).then(|| format!("{}/{topic}", c.var("NTFY_SERVER", "https://ntfy.sh")));
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(20))
            .build()
            .expect("http client");
        Self { url, client }
    }
}

impl Push for Ntfy {
    fn enabled(&self) -> bool {
        self.url.is_some()
    }

    fn send(&self, m: &Message) -> bool {
        self.send_with(m, None)
    }
}

impl Ntfy {
    /// A push that opens `click` when tapped.
    pub fn send_with(&self, m: &Message, click: Option<&str>) -> bool {
        let Some(url) = &self.url else { return false };
        let Ok(title) = reqwest::header::HeaderValue::from_bytes(m.title.as_bytes()) else {
            return false;
        };
        for attempt in 0..5 {
            if attempt > 0 {
                std::thread::sleep(Duration::from_secs(2));
            }
            let mut req = self.client.post(url);
            if let Some(c) = click {
                req = req.header("Click", c);
            }
            let res = req
                .header("Title", title.clone())
                .header("Priority", m.priority)
                .header("Tags", m.tags)
                .body(m.body.clone())
                .send();
            if res.is_ok_and(|r| r.status().is_success()) {
                return true;
            }
        }
        false
    }
}

/// Telegram (blocked in Pakistan without a VPN) and WhatsApp through CallMeBot, when configured.
pub fn extra_channels(c: &Config, report: &str, report_path: &str) {
    let client = reqwest::blocking::Client::new();
    let (token, chat) = (c.var("TELEGRAM_BOT_TOKEN", ""), c.var("TELEGRAM_CHAT_ID", ""));
    if !token.is_empty() && !chat.is_empty() {
        let text = crate::support::head_bytes(report, 3800);
        let _ = client
            .post(format!("https://api.telegram.org/bot{token}/sendMessage"))
            .form(&[
                ("chat_id", chat.as_str()),
                ("disable_web_page_preview", "true"),
                ("text", text),
            ])
            .send();
    }
    let (phone, key) = (c.var("WHATSAPP_PHONE", ""), c.var("WHATSAPP_APIKEY", ""));
    if !phone.is_empty() && !key.is_empty() {
        let text = format!("Upwork FRESH job — report: {report_path}");
        let _ = client
            .get("https://api.callmebot.com/whatsapp.php")
            .query(&[("phone", phone.as_str()), ("apikey", key.as_str()), ("text", text.as_str())])
            .send();
    }
}

/// The Mac: notification, a dialog that needs no permission, the first proposal on the clipboard,
/// and the report in TextEdit. Each part has its own switch in `.env`.
pub trait Desktop {
    fn job_found(&self, title: &str, url: &str);
    fn copy(&self, text: &str);
    fn open_report(&self, path: &str);
}

pub struct MacDesktop {
    pub notifications: bool,
    pub dialog: bool,
    pub open_report: bool,
}

impl MacDesktop {
    pub fn from_config(c: &Config) -> Self {
        Self {
            notifications: !c.is("MAC_NOTIFICATIONS", "0", "1"),
            dialog: !c.is("MAC_DIALOG", "0", "1"),
            open_report: !c.is("OPEN_REPORT_ON_MAC", "0", "1"),
        }
    }
}

fn on_path(cmd: &str) -> bool {
    Command::new("/bin/sh")
        .args(["-c", &format!("command -v {cmd}")])
        .output()
        .is_ok_and(|o| o.status.success())
}

impl Desktop for MacDesktop {
    fn job_found(&self, title: &str, url: &str) {
        if !self.notifications {
            return;
        }
        if on_path("terminal-notifier") {
            let _ = Command::new("terminal-notifier")
                .args([
                    "-title",
                    "Upwork FRESH job",
                    "-subtitle",
                    "proposal copied to clipboard",
                    "-message",
                    title,
                    "-sound",
                    "Glass",
                    "-open",
                    url,
                ])
                .output();
        } else {
            let script = format!(
                "display notification \"{} — proposal copied to clipboard\" with title \"Upwork FRESH job\" sound name \"Glass\"",
                title.replace('"', "")
            );
            let _ = Command::new("osascript").args(["-e", &script]).output();
        }
        if self.dialog {
            let _ = Command::new("afplay").arg("/System/Library/Sounds/Glass.aiff").output();
            let safe = title.replace('"', "");
            let a = format!(
                "set r to display dialog \"{safe}\" & return & return & \"Proposal is on the clipboard. Full report is open in TextEdit.\" with title \"Upwork FRESH job\" buttons {{\"Later\", \"Open job\"}} default button \"Open job\" giving up after 600"
            );
            let b = format!("if button returned of r is \"Open job\" then open location \"{url}\"");
            let _ = Command::new("osascript").args(["-e", &a, "-e", &b]).spawn();
        }
    }

    fn copy(&self, text: &str) {
        use std::io::Write;
        if let Ok(mut child) = Command::new("pbcopy").stdin(std::process::Stdio::piped()).spawn() {
            if let Some(stdin) = child.stdin.as_mut() {
                let _ = stdin.write_all(text.as_bytes());
            }
            let _ = child.wait();
        }
    }

    fn open_report(&self, path: &str) {
        if self.open_report {
            let _ = Command::new("open").args(["-a", "TextEdit", path]).output();
        }
    }
}
