//! Read-only: header fields and a hash of the reply text for the last N days, keyed by Message-ID.
use jobpilot::services::{mail::{Gmail, Head, Inbox, plain}, mailbot};
use sha2::{Digest, Sha256};

fn main() {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let days: i64 = std::env::args().nth(1).unwrap().parse().unwrap();
    let g = Gmail::from_env_file(&std::path::PathBuf::from(std::env::var("HOME").unwrap()).join("Desktop/Development/applymail-go/.env")).unwrap();
    let mut inbox = Inbox::open(&g).unwrap();
    let mut out = serde_json::Map::new();
    for n in inbox.since_days(days).unwrap() {
        let h = Head::parse(&inbox.header(n).unwrap());
        let text = plain(&inbox.full(n).unwrap());
        let sender = h.sender();
        let mid = h.get("message-id").unwrap_or_default().trim().to_string();
        out.insert(mid, serde_json::json!({
            "sender": sender, "subject": h.subject(),
            "refs": format!("{} {}", h.get("in-reply-to").unwrap_or("None"), h.get("references").unwrap_or("None")),
            "auto": h.get("auto-submitted").unwrap_or("no").to_lowercase(),
            "bulk": mailbot::is_bulk(&h, &sender), "bank": mailbot::is_bank(&h, &sender),
            "plain": Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect::<String>(),
            "plain_len": text.chars().count(),
        }));
    }
    inbox.logout();
    println!("{}", serde_json::to_string_pretty(&out).unwrap());
}
