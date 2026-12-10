//! Remembers when Claude or ChatGPT (Codex) hit a usage limit, so the next step tries the other one.
//! State: `state/llm-cooldown.json` as `{"codex": <unix time it frees up>, "claude": ...}`.

use std::sync::LazyLock;

use chrono::{DateTime, Duration, Local, NaiveDateTime, TimeZone, Timelike};
use regex::Regex;
use serde_json::{Map, Value};

use crate::{error::AppResult, repositories::StateStore};

static LIMIT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)session limit|usage ?limit|usageLimitExceeded|hit your limit|limit reached|rate.?limit|",
        r"out of (?:extra )?usage|quota exceeded|credit balance is too low"
    ))
    .unwrap()
});
static DATED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"try again at\s+([A-Z][a-z]{2})[a-z]*\.?\s+(\d{1,2})(?:st|nd|rd|th)?,?\s+(\d{4})\s+(\d{1,2}):(\d{2})\s*([AaPp][Mm])",
    )
    .unwrap()
});
static CLOCK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:try again at|resets?(?: at)?)\s+(\d{1,2})(?::(\d{2}))?\s*([AaPp][Mm])?").unwrap());

const FILE: &str = "llm-cooldown.json";

pub fn is_limit(text: &str) -> bool {
    !text.is_empty() && LIMIT.is_match(text)
}

/// When a limit frees up: "try again at Jan 4th, 2027 1:24 AM" -> that time; "try again at 10:15 PM"
/// -> that time today or tomorrow; otherwise two hours from now.
pub fn until_from(text: &str, now: DateTime<Local>) -> f64 {
    if let Some(d) = DATED.captures(text) {
        let stamp = format!("{} {} {} {}:{} {}", &d[1], &d[2], &d[3], &d[4], &d[5], d[6].to_uppercase());
        if let Some(t) = NaiveDateTime::parse_from_str(&stamp, "%b %d %Y %I:%M %p")
            .ok()
            .and_then(|n| Local.from_local_datetime(&n).earliest())
        {
            return t.timestamp() as f64;
        }
    }
    if let Some(m) = CLOCK.captures(text) {
        let mut h: u32 = m[1].parse().unwrap_or(0);
        let mi: u32 = m.get(2).map_or(0, |x| x.as_str().parse().unwrap_or(0));
        if let Some(ampm) = m.get(3) {
            h = h % 12 + if ampm.as_str().eq_ignore_ascii_case("pm") { 12 } else { 0 };
        }
        let t = now
            .with_hour(h % 24)
            .and_then(|t| t.with_minute(mi))
            .and_then(|t| t.with_second(0))
            .and_then(|t| t.with_nanosecond(0));
        if let Some(mut t) = t {
            if t <= now {
                t += Duration::days(1);
            }
            return t.timestamp() as f64;
        }
    }
    (now + Duration::hours(2)).timestamp() as f64
}

pub fn mark(store: &StateStore, backend: &str, text: &str) -> AppResult<()> {
    let mut d: Map<String, Value> = store.read_or_default(FILE);
    d.insert(backend.into(), Value::from(until_from(text, Local::now())));
    store.write_json(FILE, &d)
}

pub fn available(store: &StateStore, backend: &str) -> bool {
    store.cooldown_until(backend) <= Local::now().timestamp() as f64
}

/// Preferred backend first unless it is cooling down; the other one is the fallback.
pub fn order(store: &StateStore, preferred: &str) -> [String; 2] {
    let other = if preferred == "codex" { "claude" } else { "codex" };
    if available(store, preferred) || !available(store, other) {
        [preferred.into(), other.into()]
    } else {
        [other.into(), preferred.into()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(h: u32, m: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 12, 9, h, m, 0).unwrap()
    }

    #[test]
    fn limit_texts() {
        assert!(is_limit("Claude AI usage limit reached|1767"));
        assert!(is_limit("You've hit your limit"));
        assert!(!is_limit("all good"));
    }

    #[test]
    fn reset_times() {
        let now = at(20, 0);
        assert_eq!(until_from("try again at 10:15 PM", now), at(22, 15).timestamp() as f64);
        assert_eq!(
            until_from("resets 7pm", now),
            (at(19, 0) + Duration::days(1)).timestamp() as f64
        );
        let dated = Local.with_ymd_and_hms(2027, 1, 4, 1, 24, 0).unwrap().timestamp() as f64;
        assert_eq!(until_from("try again at Jan 4th, 2027 1:24 AM", now), dated);
        assert_eq!(until_from("nothing", now), (now + Duration::hours(2)).timestamp() as f64);
    }

    #[test]
    fn order_skips_a_cooling_backend() {
        let dir = tempfile::tempdir().unwrap();
        let s = StateStore::new(dir.path());
        assert_eq!(order(&s, "claude"), ["claude", "codex"]);
        mark(&s, "claude", "try again at Jan 4th, 2099 1:24 AM").unwrap();
        assert_eq!(order(&s, "claude"), ["codex", "claude"]);
    }
}
