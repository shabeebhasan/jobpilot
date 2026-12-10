//! The job block the Discord bot keeps per thread: a FRESH MATCH report section plus the saved
//! drafts, screening answers and bid. Pure text functions, ported from `discord_bot.py`, so the
//! Rust bot reads and writes `state/discord-threads.json` exactly as the Python bot did.

use std::{collections::HashSet, sync::LazyLock};

use regex::{Captures, Regex};
use serde_json::{Map, Value};

use crate::support::{first_chars, py_str};

fn re(p: &str) -> Regex {
    Regex::new(p).unwrap()
}

static PROPOSAL: LazyLock<Regex> = LazyLock::new(|| re(r"(?ms)^(PROPOSAL ([ABC]):[^\n]*)\s*\n```[^\n]*\n(.*?)\n```"));
static SUMMARY_END: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^PROPOSAL [ABC]:|^```"));
static SCREENING_HEAD: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^SCREENING ANSWERS\s*\n"));
static QUESTION: LazyLock<Regex> = LazyLock::new(|| re(r"(?ms)^Q:\s*(.+?)\nA:\s*"));
static JOB_FACTS_LINE: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^JOB_FACTS:.*\n?"));
static DRAFT_REQUEST: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?i)\b(?:proposal|draft)\b.*\b(?:likh\w*|bana\w*|bna\w*|write|generate|create)\b|",
        r"\b(?:write|generate|create|likh\w*|bana\w*|bna\w*)\b.*\b(?:proposal|draft)\b"
    ))
});
static SUBMIT_WORD: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\b(submit|send|bhej\w*|apply)\b"));
static PASTE_HEAD: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^(?:cover letter|proposal|draft|preview)(?:\s+[AB])?\s*:$"));
static PASTE_REF: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\b(proposal|draft|cover|yeh|is|this)\b"));
static PASTE_LETTER: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\b(?:proposal|draft|preview)\s+([AB])\b"));
static PASTE_LABEL: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^(?:cover letter|proposal)\s*:\s*\n"));
static BID_LINE: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^APPLICATION BID:.*\n?"));
static JOB_ID: LazyLock<Regex> = LazyLock::new(|| re(r"upwork\.com/jobs/~(\d+)"));
pub static JOB_URL: LazyLock<Regex> = LazyLock::new(|| re(r"https://www\.upwork\.com/jobs/~\w+"));
static JOB_LINK: LazyLock<Regex> = LazyLock::new(|| re(r"https://www\.upwork\.com/jobs/[^\s)>]+"));

/// Python `str.strip()` (whitespace both ends).
fn strip(s: &str) -> &str {
    s.trim()
}

/// Is `pos` at the start of a line (what `^` means under `(?m)`)?
fn line_start(text: &str, pos: usize) -> bool {
    pos == 0 || text.as_bytes()[pos - 1] == b'\n'
}

/// Pieces of at most `n` characters, cut at a newline in the second half when there is one.
pub fn chunks(text: &str, n: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest: Vec<char> = text.chars().collect();
    while rest.len() > n {
        let cut = rest[..n].iter().rposition(|&c| c == '\n').filter(|&c| c > n / 2).unwrap_or(n);
        out.push(rest[..cut].iter().collect());
        let skip = rest[cut..].iter().take_while(|&&c| c == '\n').count();
        rest.drain(..cut + skip);
    }
    let last: String = rest.into_iter().collect();
    if !last.trim().is_empty() {
        out.push(last);
    }
    out
}

/// Every position where a line starts with `marker`.
fn line_starts_with(text: &str, marker: &str) -> Vec<usize> {
    text.match_indices(marker)
        .map(|(i, _)| i)
        .filter(|&i| line_start(text, i))
        .collect()
}

/// The FRESH MATCH sections of a report.
pub fn split_jobs(report: &str) -> Vec<&str> {
    let starts = line_starts_with(report, "FRESH MATCH");
    starts
        .iter()
        .enumerate()
        .map(|(k, &s)| &report[s..starts.get(k + 1).copied().unwrap_or(report.len())])
        .collect()
}

/// The summary (text before the first proposal) and the latest draft for each of A, B, C.
pub fn parse_job(block: &str) -> (String, Vec<(String, String)>) {
    let end = SUMMARY_END.find(block).map_or(block.len(), |m| m.start());
    let summary = strip(&block[..end]).to_string();
    let mut latest: Vec<(String, String, String)> = Vec::new();
    for c in PROPOSAL.captures_iter(block) {
        let (label, letter, draft) = (strip(&c[1]).to_string(), c[2].to_string(), strip(&c[3]).to_string());
        match latest.iter_mut().find(|(l, _, _)| *l == letter) {
            Some(slot) => *slot = (letter, label, draft),
            None => latest.push((letter, label, draft)),
        }
    }
    let drafts = ["A", "B", "C"]
        .iter()
        .filter_map(|l| {
            latest
                .iter()
                .find(|(x, _, _)| x == l)
                .map(|(_, label, d)| (label.clone(), d.clone()))
        })
        .collect();
    (summary, drafts)
}

/// Where a section that runs "until a line starting with --- or the end" stops.
fn section_end(text: &str, from: usize) -> usize {
    line_starts_with(&text[from..], "---")
        .into_iter()
        .map(|i| i + from)
        .find(|&i| line_start(text, i))
        .unwrap_or(text.len())
}

/// The span `(?ms)^SCREENING ANSWERS\s*\n(.*?)(?=^---|\Z)` matches, with its body start.
fn screening_span(block: &str, from: usize) -> Option<(usize, usize, usize)> {
    let head = SCREENING_HEAD.find_at(block, from)?;
    let end = section_end(block, head.end());
    Some((head.start(), head.end(), end))
}

/// The reviewed question and answer pairs, so Send submits the text he saw.
pub fn screening_answers(block: &str) -> Vec<(String, String)> {
    let Some((_, start, end)) = screening_span(block, 0) else {
        return Vec::new();
    };
    let body = &block[start..end];
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(c) = QUESTION.captures_at(body, pos) {
        let whole = c.get(0).unwrap();
        let s = whole.end();
        let answer_end = if s < body.len() {
            // lazy answer: up to the next line starting with "Q:" (at least one character), else the end
            let next = line_starts_with(&body[s..], "Q:")
                .into_iter()
                .map(|i| i + s)
                .find(|&i| i > s && line_start(body, i))
                .unwrap_or(body.len());
            Some((s, next))
        } else {
            // the answer's whitespace ran to the end: the regex gives one character back
            let ws = &body[body[..s].rfind("A:").map_or(s, |i| i + 2)..s];
            ws.chars().last().map(|ch| (s - ch.len_utf8(), s))
        };
        match answer_end {
            Some((a, b)) => {
                out.push((strip(&c[1]).to_string(), strip(&body[a..b]).to_string()));
                pos = b;
            }
            None => pos = whole.start() + body[whole.start()..].chars().next().map_or(1, char::len_utf8),
        }
        if pos >= body.len() {
            break;
        }
    }
    out
}

/// The job card for the channel: stats in full, description cut short.
pub fn head_text(summary: &str) -> String {
    let summary = JOB_FACTS_LINE.replace_all(summary, "").into_owned();
    let Some((top, rest)) = summary.split_once("JOB DESCRIPTION") else {
        return first_chars(&summary, 1800).to_string();
    };
    let (desc, tail) = match rest.split_once("RELEVANT PAST WORK") {
        Some((d, t)) => (d, Some(t)),
        None => (rest, None),
    };
    let desc = strip(desc);
    let more = if desc.chars().count() > 500 { "..." } else { "" };
    let tail = tail.map_or(String::new(), |t| format!("\n\nRELEVANT PAST WORK{t}"));
    let text = format!("{top}JOB DESCRIPTION\n{}{more}{tail}", first_chars(desc, 500));
    first_chars(&text, 1800).to_string()
}

pub fn is_draft_request(text: &str) -> bool {
    DRAFT_REQUEST.is_match(text)
}

/// A cover letter he pasted under a first-line command: (letter, text, submit now?).
pub fn pasted_proposal(text: &str) -> Result<Option<(String, String, bool)>, String> {
    let Some((first, body)) = strip(text).split_once('\n') else {
        return Ok(None);
    };
    let submit = SUBMIT_WORD.is_match(first);
    if !(PASTE_HEAD.is_match(strip(first)) || (submit && PASTE_REF.is_match(first))) {
        return Ok(None);
    }
    let letter = PASTE_LETTER.captures(first).map_or("A".to_string(), |c| c[1].to_uppercase());
    let mut body = PASTE_LABEL.replace(strip(body), "").into_owned();
    if body.starts_with("```\n") && body.ends_with("```") {
        body = strip(&body[4..body.len() - 3]).to_string();
    }
    let n = body.chars().count();
    if !(1..=5000).contains(&n) || body.contains("```") {
        return Err("Proposal 1–5000 characters ka ho aur ek plain-text cover letter paste karein.".into());
    }
    Ok(Some((letter, body, submit)))
}

fn draft_pattern(letter: &str) -> Regex {
    re(&format!(r"(?ms)^(PROPOSAL {letter}:[^\n]*\s*\n```[^\n]*\n).*?(\n```)"))
}

/// Puts `cover` in place of every saved draft `letter`; false when there is none.
fn replace_draft(block: &str, letter: &str, cover: &str) -> Option<String> {
    let p = draft_pattern(letter);
    p.is_match(block).then(|| {
        p.replace_all(block, |c: &Captures| format!("{}{cover}{}", &c[1], &c[2]))
            .into_owned()
    })
}

/// Saves his pasted cover letter as draft `letter`, adding the section when it is missing.
pub fn save_pasted_proposal(block: &str, letter: &str, cover: &str) -> String {
    if let Some(updated) = replace_draft(block, letter, cover) {
        return updated;
    }
    let section = format!("PROPOSAL {letter}: Owner supplied\n```\n{cover}\n```\n\n");
    match block.find("SCREENING ANSWERS") {
        Some(pos) => format!("{}\n\n{section}{}", block[..pos].trim_end(), &block[pos..]),
        None => format!("{}\n\n{section}", block.trim_end()),
    }
}

/// Job ids (19 digits) the way `upwork\.com/jobs/~(?:02)?(\d{19})(?!\d)` finds them.
pub fn job_ids(text: &str) -> Vec<String> {
    JOB_ID
        .captures_iter(text)
        .filter_map(|c| {
            let run = &c[1];
            let n = run.chars().count();
            if n == 21 && run.starts_with("02") {
                Some(run[2..].to_string())
            } else if n == 19 {
                Some(run.to_string())
            } else {
                None
            }
        })
        .collect()
}

/// Ids in a block's header (before its description), used to skip jobs already posted.
pub fn header_ids(block: &str) -> HashSet<String> {
    job_ids(block.split("JOB DESCRIPTION").next().unwrap_or_default())
        .into_iter()
        .collect()
}

/// `f"{d.get(key, default)}"`.
fn field(d: &Map<String, Value>, key: &str, default: &str) -> String {
    d.get(key).map_or(default.to_string(), |v| py_str(Some(v)))
}

/// A job read through the Upwork tools, written as a FRESH MATCH block.
pub fn job_block_text(url: &str, j: &Map<String, Value>) -> String {
    let questions: Vec<String> = match j.get("screening_questions") {
        Some(Value::Array(a)) => a.iter().map(|x| format!("- {}", py_str(Some(x)))).collect(),
        Some(Value::String(s)) => s.chars().map(|x| format!("- {x}")).collect(),
        _ => Vec::new(),
    };
    let q = if questions.is_empty() {
        "None listed".to_string()
    } else {
        questions.join("\n")
    };
    let facts = match j.get("facts") {
        Some(v) if truthy(v) => v.clone(),
        _ => Value::Object(Map::new()),
    };
    let facts = crate::support::ascii_only(&crate::support::py_json(&facts));
    format!(
        "FRESH MATCH\nJob Title: {}\n{url}\nJOB_FACTS: {facts}\n{} · {} proposals · {} connects · {} · {}\n{}\n\nJOB DESCRIPTION\n{}\n\nSCREENING QUESTIONS\n{q}\n",
        field(j, "title", ""),
        field(j, "budget_line", ""),
        field(j, "proposals", ""),
        field(j, "connects", ""),
        field(j, "experience", ""),
        field(j, "country", ""),
        field(j, "client_line", ""),
        field(j, "description", ""),
    )
}

/// Python truthiness of a JSON value.
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// The last `RESULT_JSON: {...}` line of a model answer, as `run_claude` reads it.
pub fn result_json(out: &str) -> Value {
    static RESULT: LazyLock<Regex> = LazyLock::new(|| re(r"RESULT_JSON:\s*(\{.*\})"));
    let Some(last) = RESULT.captures_iter(out).last() else {
        let tail: String = {
            let t = out.trim();
            let n = t.chars().count();
            t.chars().skip(n.saturating_sub(400)).collect()
        };
        return serde_json::json!({"ok": false, "error": format!("no result: {tail}")});
    };
    serde_json::from_str(&last[1]).unwrap_or_else(|e| serde_json::json!({"ok": false, "error": format!("bad json: {e}")}))
}

/// A saved edit's outcome: what to show him and the new block.
pub struct Edit {
    pub display: String,
    pub updated: String,
}

/// Applies the editor's RESULT_JSON to the saved block. `review(draft)` returns the reviewer's
/// verdict ("unknown" stops the edit) and its fixed draft, if any.
pub fn apply_edit(
    block: &str,
    result: &Map<String, Value>,
    mut review: impl FnMut(&str) -> (String, String),
) -> Result<Edit, String> {
    let mut updated = block.to_string();
    let message = match result.get("message") {
        Some(v) if truthy(v) => py_str(Some(v)),
        _ => String::new(),
    };
    let mut display = vec![message];
    if let Some(Value::Object(drafts)) = result.get("drafts") {
        for (letter, draft) in drafts {
            let draft = match draft {
                Value::String(s) if ["A", "B", "C"].contains(&letter.as_str()) && (1..=5000).contains(&s.chars().count()) => s,
                _ => return Err("Invalid edited draft; original retained.".into()),
            };
            let (verdict, fixed) = review(draft);
            if verdict == "unknown" {
                return Err("Reviewer unavailable; original draft retained.".into());
            }
            let draft = if fixed.is_empty() { draft.as_str() } else { fixed.as_str() };
            updated = replace_draft(&updated, letter, strip(draft)).ok_or(format!("Draft {letter} not found."))?;
            display.push(format!("**Saved draft {letter}**\n```\n{}\n```", strip(draft)));
        }
    }
    match result.get("answers") {
        None | Some(Value::Null) => {}
        Some(Value::Array(answers)) => {
            let mut pairs = Vec::new();
            for a in answers {
                let (Some(q), Some(ans)) = (a.get("question"), a.get("answer")) else {
                    return Err("Invalid screening answers; original retained.".into());
                };
                if !a.is_object() || !truthy(q) || !truthy(ans) {
                    return Err("Invalid screening answers; original retained.".into());
                }
                pairs.push(format!("Q: {}\nA: {}", py_str(Some(q)), py_str(Some(ans))));
            }
            let text = pairs.join("\n\n");
            updated = remove_screening(&updated);
            updated = format!("{}\n\nSCREENING ANSWERS\n{text}\n", updated.trim_end());
            display.push(format!("**Saved screening answers**\n{text}"));
        }
        Some(_) => return Err("Invalid screening answers; original retained.".into()),
    }
    match result.get("charged_amount") {
        None | Some(Value::Null) => {}
        Some(Value::Number(n)) if n.as_f64().is_some_and(|b| b > 0.0 && b < 10_000_000.0) => {
            let bid = crate::support::py_number(n);
            updated = BID_LINE.replace_all(&updated, "").into_owned();
            updated = updated.replacen("FRESH MATCH\n", &format!("FRESH MATCH\nAPPLICATION BID: {bid} USD\n"), 1);
            display.push(format!("**Saved bid: ${bid}**"));
        }
        Some(_) => return Err("Invalid bid; original retained.".into()),
    }
    if updated != block {
        display.push("Purana preview ab valid nahi. Updated draft ka naya Preview A/B banayein.".into());
    }
    Ok(Edit {
        display: display.join("\n\n"),
        updated,
    })
}

/// Drops every SCREENING ANSWERS section (header through the next `---` line or the end).
fn remove_screening(block: &str) -> String {
    let mut out = String::new();
    let mut pos = 0;
    while let Some((start, _, end)) = screening_span(block, pos) {
        out.push_str(&block[pos..start]);
        pos = end;
        if end == block.len() {
            break;
        }
    }
    out.push_str(&block[pos..]);
    out
}

/// The Upwork job link in a block, if any.
pub fn job_link(block: &str) -> String {
    JOB_LINK.find(block).map_or(String::new(), |m| m.as_str().to_string())
}

/// The saved draft for `letter`.
pub fn cover_for(block: &str, letter: &str) -> String {
    let prefix = format!("PROPOSAL {letter}");
    parse_job(block)
        .1
        .into_iter()
        .find(|(l, _)| l.starts_with(&prefix))
        .map(|(_, d)| d)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLOCK: &str = "FRESH MATCH\nJob Title: X\nhttps://www.upwork.com/jobs/~021234567890123456789\nJOB_FACTS: {}\nstats\n\nJOB DESCRIPTION\nBuild it\n\nPROPOSAL A: short\n```text\nold a\n```\n\nPROPOSAL B: long\n```\nold b\n```\nSCREENING ANSWERS\nQ: Why you?\nA: Because.\nQ: When?\nA: Now\n---\nend\n";

    #[test]
    fn chunks_cut_at_newlines() {
        let text = format!("{}\n{}", "a".repeat(15), "b".repeat(15));
        assert_eq!(chunks(&text, 20), vec!["a".repeat(15), "b".repeat(15)]);
        assert_eq!(
            chunks(&"x".repeat(25), 10),
            vec!["x".repeat(10), "x".repeat(10), "x".repeat(5)]
        );
        assert!(chunks("  \n", 10).is_empty());
    }

    #[test]
    fn parses_summary_drafts_and_answers() {
        let (summary, drafts) = parse_job(BLOCK);
        assert!(summary.ends_with("Build it"));
        assert_eq!(
            drafts,
            vec![
                ("PROPOSAL A: short".to_string(), "old a".to_string()),
                ("PROPOSAL B: long".to_string(), "old b".to_string())
            ]
        );
        assert_eq!(
            screening_answers(BLOCK),
            vec![
                ("Why you?".to_string(), "Because.".to_string()),
                ("When?".to_string(), "Now".to_string())
            ]
        );
        assert_eq!(job_ids(BLOCK), vec!["1234567890123456789"]);
        assert_eq!(job_link(BLOCK), "https://www.upwork.com/jobs/~021234567890123456789");
    }

    #[test]
    fn pasted_cover_is_kept_verbatim() {
        let (letter, text, submit) = pasted_proposal("submit this proposal B\n```\nMy cover\n```")
            .unwrap()
            .unwrap();
        assert_eq!((letter.as_str(), text.as_str(), submit), ("B", "My cover", true));
        assert!(pasted_proposal("just a question").unwrap().is_none());
        assert!(pasted_proposal("proposal:\n```\na\n```\n```").is_err());
        let saved = save_pasted_proposal(BLOCK, "A", "new a");
        assert_eq!(cover_for(&saved, "A"), "new a");
        let added = save_pasted_proposal("FRESH MATCH\nx\nSCREENING ANSWERS\nQ: a\nA: b", "C", "c text");
        assert!(added.contains("x\n\nPROPOSAL C: Owner supplied\n```\nc text\n```\n\nSCREENING ANSWERS"));
    }

    #[test]
    fn edit_saves_draft_answers_and_bid() {
        let result: Map<String, Value> = serde_json::from_str(
            r#"{"ok":true,"message":"updated","drafts":{"A":"new cover"},"answers":[{"question":"q","answer":"a"}],"charged_amount":35}"#,
        )
        .unwrap();
        let edit = apply_edit(BLOCK, &result, |_| ("pass".into(), String::new())).unwrap();
        assert_eq!(cover_for(&edit.updated, "A"), "new cover");
        assert_eq!(screening_answers(&edit.updated), vec![("q".to_string(), "a".to_string())]);
        assert!(edit.updated.starts_with("FRESH MATCH\nAPPLICATION BID: 35 USD\n"));
        assert!(edit.updated.contains("---\nend"));
        let failed = apply_edit(BLOCK, &result, |_| ("unknown".into(), String::new()));
        assert!(failed.is_err());
    }

    #[test]
    fn head_text_shortens_the_description() {
        let summary = format!(
            "FRESH MATCH\nJOB_FACTS: {{}}\nT\nJOB DESCRIPTION\n{}\nRELEVANT PAST WORK\nP",
            "d".repeat(600)
        );
        let head = head_text(&summary);
        assert!(!head.contains("JOB_FACTS"));
        assert!(head.contains(&format!("{}...\n\nRELEVANT PAST WORK\nP", "d".repeat(500))));
    }

    #[test]
    fn result_json_reads_the_last_line() {
        assert_eq!(
            result_json("x\nRESULT_JSON: {\"ok\":true}\nRESULT_JSON: {\"ok\":false}")["ok"],
            false
        );
        assert!(
            result_json("nothing")["error"]
                .as_str()
                .unwrap()
                .starts_with("no result: nothing")
        );
    }
}
