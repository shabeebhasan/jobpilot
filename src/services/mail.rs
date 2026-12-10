//! Shabeeb's Gmail: sending (SMTP with the app password) and reading (IMAP, read-only, every fetch
//! with PEEK, so nothing is marked read, moved or deleted). The credentials live in applymail-go's
//! `.env` and are never printed.

use std::{path::Path, sync::LazyLock, time::Duration};

use lettre::{
    Message, SmtpTransport, Transport,
    message::{Attachment, Mailbox, MultiPart, SinglePart, header::ContentType},
    transport::smtp::authentication::Credentials,
};
use mail_parser::{MessageParser, MessagePart, PartKind};

use regex::Regex;

use crate::{config::parse_env, support::drop_tags};

#[derive(Clone)]
pub struct Gmail {
    pub user: String,
    password: String,
}

impl std::fmt::Debug for Gmail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Gmail({})", self.user)
    }
}

impl Gmail {
    /// From applymail-go's `.env` (GMAIL_ADDRESS, GMAIL_APP_PASSWORD).
    pub fn from_env_file(path: &Path) -> Result<Self, String> {
        let env = parse_env(&std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?);
        let user = env.get("GMAIL_ADDRESS").cloned().ok_or("GMAIL_ADDRESS missing")?;
        let password = env.get("GMAIL_APP_PASSWORD").ok_or("GMAIL_APP_PASSWORD missing")?.replace(' ', "");
        Ok(Self { user, password })
    }
}

/// One outgoing email.
#[derive(Clone, Debug, Default)]
pub struct Outgoing {
    pub to: String,
    pub subject: String,
    pub body: String,
    /// Message-ID being answered (In-Reply-To and References)
    pub reply_to_id: Option<String>,
    /// (file name, PDF bytes)
    pub pdf: Option<(String, Vec<u8>)>,
}

pub trait Mailer: Send + Sync {
    /// The sent Message-ID.
    fn send(&self, m: &Outgoing) -> Result<String, String>;
}

/// `make_msgid(domain="gmail.com")`.
pub fn make_msgid() -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let random = uuid::Uuid::new_v4().as_u128() as u64;
    format!("<{}.{}.{random}@gmail.com>", now.as_millis() / 10, std::process::id())
}

impl Mailer for Gmail {
    fn send(&self, m: &Outgoing) -> Result<String, String> {
        let mid = make_msgid();
        let from: Mailbox = format!("Shabeeb Hasan <{}>", self.user).parse().map_err(|e| format!("from: {e}"))?;
        let to: Mailbox = m.to.parse().map_err(|e| format!("to {}: {e}", m.to))?;
        let mut b = Message::builder()
            .from(from)
            .to(to)
            .subject(m.subject.clone())
            .date_now()
            .message_id(Some(mid.clone()));
        if let Some(r) = &m.reply_to_id {
            b = b.in_reply_to(r.clone()).references(r.clone());
        }
        let msg = match &m.pdf {
            None => b.header(ContentType::TEXT_PLAIN).body(m.body.clone()),
            Some((name, bytes)) => b.multipart(
                MultiPart::mixed().singlepart(SinglePart::plain(m.body.clone())).singlepart(
                    Attachment::new(name.clone()).body(bytes.clone(), ContentType::parse("application/pdf").unwrap()),
                ),
            ),
        }
        .map_err(|e| e.to_string())?;
        let smtp = SmtpTransport::starttls_relay("smtp.gmail.com")
            .map_err(|e| e.to_string())?
            .credentials(Credentials::new(self.user.clone(), self.password.clone()))
            .timeout(Some(Duration::from_secs(60)))
            .build();
        smtp.send(&msg).map_err(|e| e.to_string())?;
        Ok(mid)
    }
}

/// The inbox, opened read-only (EXAMINE).
pub struct Inbox {
    session: imap::Session<imap::Connection>,
}

impl Inbox {
    pub fn open(g: &Gmail) -> Result<Self, String> {
        let client = imap::ClientBuilder::new("imap.gmail.com", 993)
            .tls_kind(imap::TlsKind::Rust)
            .connect()
            .map_err(|e| e.to_string())?;
        let mut session = client.login(&g.user, &g.password).map_err(|e| e.0.to_string())?;
        session.examine("INBOX").map_err(|e| e.to_string())?;
        Ok(Self { session })
    }

    /// Message numbers since `days` ago (IMAP SINCE, a local date), oldest first.
    pub fn since_days(&mut self, days: i64) -> Result<Vec<u32>, String> {
        let since = (chrono::Local::now() - chrono::Duration::days(days)).format("%d-%b-%Y");
        let mut nums: Vec<u32> =
            self.session.search(format!("SINCE {since}")).map_err(|e| e.to_string())?.into_iter().collect();
        nums.sort_unstable();
        Ok(nums)
    }

    fn fetch(&mut self, num: u32, what: &str, header: bool) -> Result<Vec<u8>, String> {
        let f = self.session.fetch(num.to_string(), what).map_err(|e| e.to_string())?;
        let item = f.iter().next().ok_or("no such message")?;
        let bytes = if header { item.header() } else { item.body() };
        Ok(bytes.unwrap_or_default().to_vec())
    }

    pub fn header(&mut self, num: u32) -> Result<Vec<u8>, String> {
        self.fetch(num, "(BODY.PEEK[HEADER])", true)
    }

    pub fn full(&mut self, num: u32) -> Result<Vec<u8>, String> {
        self.fetch(num, "(BODY.PEEK[])", false)
    }

    pub fn logout(mut self) {
        let _ = self.session.logout();
    }
}

/// A message's header block, unfolded.
#[derive(Clone, Debug, Default)]
pub struct Head {
    fields: Vec<(String, String)>,
    subject: Option<String>,
}

impl Head {
    pub fn parse(raw: &[u8]) -> Self {
        let text = String::from_utf8_lossy(raw);
        let mut fields: Vec<(String, String)> = Vec::new();
        for line in text.split('\n') {
            let line = line.strip_suffix('\r').unwrap_or(line);
            if line.is_empty() {
                break;
            }
            if line.starts_with([' ', '\t']) {
                if let Some(last) = fields.last_mut() {
                    last.1.push_str(line);
                }
            } else if let Some((k, v)) = line.split_once(':') {
                fields.push((k.trim().to_ascii_lowercase(), v.trim_start().to_string()));
            }
        }
        let subject = MessageParser::new().parse(raw).and_then(|m| m.subject().map(String::from));
        Self { fields, subject }
    }

    /// `msg[name]`: the first such header, None when absent.
    pub fn get(&self, name: &str) -> Option<&str> {
        let name = name.to_ascii_lowercase();
        self.fields.iter().find(|(k, _)| *k == name).map(|(_, v)| v.trim_end())
    }

    /// `str(msg["Subject"] or "")`, encoded words decoded.
    pub fn subject(&self) -> String {
        self.subject.clone().unwrap_or_else(|| self.get("subject").unwrap_or_default().to_string())
    }

    /// `parseaddr(msg["From"])[1].lower()`.
    pub fn sender(&self) -> String {
        parseaddr(self.get("from").unwrap_or_default()).to_lowercase()
    }
}

/// The address part of an address header (`parseaddr(...)[1]`).
pub fn parseaddr(v: &str) -> String {
    if let (Some(a), Some(b)) = (v.rfind('<'), v.rfind('>'))
        && a < b
    {
        return v[a + 1..b].trim().to_string();
    }
    let v = v.split('(').next().unwrap_or_default();
    v.split_whitespace().find(|w| w.contains('@')).unwrap_or(v.trim()).trim_matches(['"', ',']).to_string()
}

static QUOTED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\nOn .{10,120}wrote:|\n-{2,} ?Original Message|\nFrom: .+\nSent: ").unwrap());

/// `msg.get_body(preferencelist=("plain", "html"))`: the first plain part, else the first html one.
fn find_body<'m>(part: MessagePart<'m>, best: &mut Option<(usize, MessagePart<'m>)>) {
    if best.as_ref().is_some_and(|(p, _)| *p == 0) {
        return;
    }
    if part.content_disposition().is_some_and(|d| d.ctype().eq_ignore_ascii_case("attachment")) {
        return;
    }
    let (main, sub) = part.content_type().map_or(("text".to_string(), "plain".to_string()), |c| {
        (c.ctype().to_ascii_lowercase(), c.subtype().unwrap_or_default().to_ascii_lowercase())
    });
    if main == "text" {
        let prio = match sub.as_str() {
            "plain" => 0,
            "html" => 1,
            _ => return,
        };
        if best.as_ref().is_none_or(|(p, _)| prio < *p) {
            *best = Some((prio, part));
        }
        return;
    }
    if main != "multipart" || !matches!(part.kind(), PartKind::Multipart) {
        return;
    }
    if sub != "related" {
        for c in part.children() {
            find_body(c, best);
        }
        return;
    }
    let start = part.content_type().and_then(|c| c.attribute("start").map(String::from));
    let mut kids = part.children();
    let pick = match start {
        Some(s) => part.children().find(|c| c.content_id().is_some_and(|id| id == s.trim_matches(['<', '>']))),
        None => None,
    };
    if let Some(c) = pick.or_else(|| kids.next()) {
        find_body(c, best);
    }
}

/// `binascii.a2b_qp`: `=XX` bytes and soft line breaks; trailing spaces stay, as in Python.
pub fn a2b_qp(data: &[u8]) -> Vec<u8> {
    let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let (mut out, mut i) = (Vec::with_capacity(data.len()), 0);
    while i < data.len() {
        if data[i] != b'=' {
            out.push(data[i]);
            i += 1;
            continue;
        }
        i += 1;
        if i >= data.len() {
            break;
        }
        match data[i] {
            b'\n' | b'\r' => {
                while i < data.len() && data[i] != b'\n' {
                    i += 1;
                }
                i += 1;
            }
            b'=' => {
                out.push(b'=');
                i += 1;
            }
            c => match (hex(c), data.get(i + 1).copied().and_then(hex)) {
                (Some(h), Some(l)) => {
                    out.push(h << 4 | l);
                    i += 2;
                }
                _ => out.push(b'='),
            },
        }
    }
    out
}

/// `part.get_content()` for a text part: Python decodes quoted-printable itself and reads a part
/// without a charset as ASCII (other bytes become U+FFFD).
fn py_text(part: &MessagePart) -> String {
    let charset = part.content_type().and_then(|c| c.attribute("charset").map(|s| s.to_ascii_lowercase()));
    let qp = part.content_transfer_encoding().is_some_and(|e| e.trim().eq_ignore_ascii_case("quoted-printable"));
    let bytes = if qp { a2b_qp(part.raw_body()) } else { part.decoded().into_owned() };
    match charset.as_deref() {
        Some("utf-8" | "utf8") => String::from_utf8_lossy(&bytes).replace("\r\n", "\n"),
        None | Some("us-ascii" | "ascii") => {
            bytes.iter().map(|&b| if b < 0x80 { b as char } else { '\u{FFFD}' }).collect::<String>().replace("\r\n", "\n")
        }
        Some("iso-8859-1" | "latin-1" | "latin1") => bytes.iter().map(|&b| b as char).collect::<String>().replace("\r\n", "\n"),
        _ => part.text().map(|t| t.into_owned()).unwrap_or_default(),
    }
}

/// The new text of a reply: the plain part (or html with tags out), quoted history cut off.
pub fn plain(raw: &[u8]) -> String {
    let Some(msg) = MessageParser::new().parse(raw) else { return String::new() };
    let mut best = None;
    find_body(msg.root_part(), &mut best);
    let Some((prio, part)) = best else { return String::new() };
    let mut text = py_text(&part);
    if prio == 1 {
        text = drop_tags(&text, " ");
    }
    let cut = QUOTED.find(&text).map_or(text.as_str(), |m| &text[..m.start()]);
    let kept: Vec<&str> = crate::support::splitlines(cut).into_iter().filter(|l| !l.starts_with('>')).collect();
    crate::support::take_chars(kept.join("\n").trim(), 3000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heads_and_addresses() {
        let h = Head::parse(b"From: \"Sarah Lee\" <Sarah@Acme.com>\r\nSubject: =?utf-8?q?Hello_there?=\r\nReferences: <a@x>\r\n <b@x>\r\n\r\n");
        assert_eq!(h.sender(), "sarah@acme.com");
        assert_eq!(h.subject(), "Hello there");
        assert_eq!(h.get("references"), Some("<a@x> <b@x>"));
        assert_eq!(h.get("in-reply-to"), None);
        assert_eq!(parseaddr("bob@x.com"), "bob@x.com");
    }

    #[test]
    fn reply_text_without_history() {
        let raw = b"Content-Type: multipart/alternative; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nYes, interested.\r\n\r\nOn Mon, 1 Dec 2026 at 10:00, Shabeeb wrote:\r\n> old\r\n--b\r\nContent-Type: text/html\r\n\r\n<p>Yes</p>\r\n--b--\r\n";
        assert_eq!(plain(raw), "Yes, interested.");
    }
}
