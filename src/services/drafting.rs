//! Proposal drafts (was `draft_codex.py`): picks the catalog projects that fit a job, honours a
//! client's "start your proposal with X", asks ChatGPT or Claude for drafts A and B, and remembers
//! which projects were cited so the next job leans on other ones.
//! Nothing here submits anything: drafts go to Shabeeb, who sends them himself.

use std::{collections::HashSet, sync::LazyLock};

use chrono::Utc;
use regex::Regex;

use crate::{
    config::Config,
    repositories::StateStore,
    services::{
        agent::Backend,
        catalog,
        llm::{TextError, TextModel},
        llm_limits,
        semantic::{Embedder, dot},
    },
    support::{first_chars, take_chars},
};

static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[a-z][a-z0-9+.#-]{2,}").unwrap());
static FITS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"fits:\s*(.+)").unwrap());
static LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"link:\s*(\S+)").unwrap());
static TITLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Z]\d+\.\s*(.+?)(?:\(|$)").unwrap());
static OPENING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)(?:start|begin|open)\s+(?:your\s+|the\s+)?(?:proposal|application|cover\s+letter|bid|reply|response|message)?\s*",
        r"(?:with|by\s+(?:writing|saying|typing))\s+(?:the\s+(?:word|words|phrase|text|code)\s+)?",
        "(?:[\"“‘']([^\"”’'\\n]{2,40})[\"”’']|([^\\n.,;:!?]{2,60}))"
    ))
    .unwrap()
});
static STOP_AFTER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\s+(?:so|to|because|in|if|and|then|at|when|as|this|that|for|or|please|otherwise)\b.*$").unwrap()
});
static NOT_KEYWORD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)^(?:a|an|the|your|you|us|me|our|my|we|it|why|how|what|which|some|brief|short|intro|introduc\w*|",
        r"describ\w*|explain\w*|tell|summar\w*|example|link|relevant|past|previous|similar|experience|portfolio|",
        r"immediately|asap|today|tomorrow|next|small|one|two|three|\d+)\b"
    ))
    .unwrap()
});
static ADDRESSED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"proposal|application|cover letter|bid|reply|response|message|the word|the phrase|the code").unwrap()
});
static READ_TEST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"\b(?:you(?:'ve| have)? read|read (?:this|the|my|it|all|whole|carefully|through)|know you|human|bots?|spam|",
        r"real person|filter|ai[- ]generated|copy[- ]?paste)\b"
    ))
    .unwrap()
});
static DRAFT_BODY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)(PROPOSAL [AB]:[^\n]*\n\s*```\n?)(.*?)```").unwrap());
static PROPOSAL_HEAD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^PROPOSAL [ABC]:").unwrap());

const STOP: &str = "the and for with that this from your you are our not but can will have has into out any all its their them than then more most also just like need want looking work project build built new use using make get";
const RECENT_KEEP: usize = 24;
const CANDIDATES: usize = 6;

fn words(text: &str) -> HashSet<&str> {
    WORD.find_iter(text).map(|m| m.as_str()).collect()
}

/// `re.search(r"(?<![a-z0-9])" + re.escape(term) + r"(?![a-z0-9])", job)`
fn whole_phrase(job: &str, term: &str) -> bool {
    let edge = |c: Option<char>| c.is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    let mut from = 0;
    while let Some(i) = job[from..].find(term).map(|i| i + from) {
        let end = i + term.len();
        if !edge(job[..i].chars().next_back()) && !edge(job[end..].chars().next()) {
            return true;
        }
        from = i + job[i..].chars().next().map_or(1, char::len_utf8);
    }
    false
}

/// The word or phrase the client told applicants to start with ("start your proposal with sofo ios").
pub fn client_opening(job_text: &str) -> String {
    for m in OPENING.captures_iter(job_text) {
        let quoted = m.get(1).map(|g| g.as_str());
        let bare = m.get(2).map(|g| g.as_str());
        let phrase = match quoted {
            Some(q) => q.trim().to_string(),
            None => STOP_AFTER.replace_all(bare.unwrap_or_default(), "").trim().to_string(),
        };
        if phrase.is_empty() || NOT_KEYWORD.is_match(&phrase) || (quoted.is_none() && phrase.split_whitespace().count() > 4) {
            continue; // "start with us next week" / "start with a short intro" are not keyword tests
        }
        if quoted.is_none() {
            // an unquoted phrase counts only when it is clearly addressed to applicants
            let said = m[0].to_lowercase();
            let start2 = job_text[..m.get(2).map_or(0, |g| g.start())].chars().count();
            let after = start2 + phrase.chars().count();
            let near: String = job_text.chars().skip(after).take(80).collect::<String>().to_lowercase();
            if !(ADDRESSED.is_match(&said) || READ_TEST.is_match(&near)) {
                continue; // "start with React Native" is a project plan, not a keyword test
            }
        }
        return phrase;
    }
    String::new()
}

/// Make sure the draft literally starts with the client's phrase.
pub fn enforce_opening(draft: &str, phrase: &str) -> String {
    let lead = draft.trim_start();
    if phrase.is_empty() || lead.to_lowercase().starts_with(&phrase.to_lowercase()) {
        return draft.to_string();
    }
    format!("{phrase} {lead}")
}

/// Catalog ids a draft cites, by link or by title.
pub fn cited_ids(entries: &[(String, String)], draft: &str) -> Vec<String> {
    let lower = draft.to_lowercase();
    entries
        .iter()
        .filter(|(_, body)| {
            let by_link = LINK
                .captures(body)
                .is_some_and(|l| draft.contains(l[1].trim_end_matches('/')));
            let first = body.split('\n').next().unwrap_or_default();
            let by_title = TITLE.captures(first).is_some_and(|t| {
                let title = t[1].trim();
                title.chars().count() > 12 && lower.contains(first_chars(&title.to_lowercase(), 24))
            });
            by_link || by_title
        })
        .map(|(id, _)| id.clone())
        .collect()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub score: f64,
    pub id: String,
    pub body: String,
}

pub struct Drafter<'a> {
    pub config: &'a Config,
    pub store: StateStore,
    pub model: &'a dyn TextModel,
    pub embedder: Option<&'a dyn Embedder>,
    /// catalog entries and, with the model, their unit vectors
    entries: Vec<(String, String)>,
    vectors: Vec<Vec<f32>>,
}

impl<'a> Drafter<'a> {
    pub fn new(config: &'a Config, model: &'a dyn TextModel, embedder: Option<&'a dyn Embedder>) -> Self {
        let entries = catalog::entries(&std::fs::read_to_string(&config.catalog).unwrap_or_default());
        let vectors = match embedder {
            Some(e) if !entries.is_empty() => {
                e.embed(&entries.iter().map(|(_, b)| catalog::embedding_text(b)).collect::<Vec<_>>())
            }
            _ => Vec::new(),
        };
        Self {
            config,
            store: StateStore::new(&config.state_dir),
            model,
            embedder,
            entries,
            vectors,
        }
    }

    pub fn entries(&self) -> &[(String, String)] {
        &self.entries
    }

    fn log(&self, msg: &str) {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.store.path("watcher.log"))
        {
            let _ = writeln!(f, "{} codex: {msg}", Utc::now().format("%Y-%m-%dT%H:%M:%SZ"));
        }
    }

    fn recent_ids(&self) -> Vec<String> {
        let text = std::fs::read_to_string(self.store.path("recent_citations.txt")).unwrap_or_default();
        let all: Vec<String> = text.split_whitespace().map(String::from).collect();
        all[all.len().saturating_sub(RECENT_KEEP)..].to_vec()
    }

    /// {entry id: similarity} from the local embedding model; empty without it.
    pub fn semantic_scores(&self, job_text: &str) -> Vec<(String, f64)> {
        let Some(e) = self.embedder else { return Vec::new() };
        if self.vectors.is_empty() {
            return Vec::new();
        }
        let q = &e.embed(&[take_chars(job_text, 4000)])[0];
        self.entries
            .iter()
            .zip(&self.vectors)
            .map(|((id, _), v)| (id.clone(), dot(v, q) as f64))
            .collect()
    }

    /// Catalog entries ranked by fit to THIS job. Recently cited ones lose a little, only enough
    /// to break near ties: a weaker example never beats the real best match.
    pub fn pick_candidates(&self, job_text: &str, k: usize) -> Vec<Candidate> {
        let job = job_text.to_lowercase();
        let stop: HashSet<&str> = STOP.split(' ').collect();
        let job_words: HashSet<&str> = words(&job).into_iter().filter(|w| !stop.contains(w)).collect();
        let recent = self.recent_ids();
        let sem = self.semantic_scores(job_text);
        let floor = if sem.is_empty() {
            0.0
        } else {
            let mut v: Vec<f64> = sem.iter().map(|(_, s)| *s).collect();
            v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            v[v.len() / 2]
        };
        let mut scored: Vec<Candidate> = self
            .entries
            .iter()
            .map(|(id, body)| {
                let terms: Vec<String> = FITS
                    .captures(body)
                    .map(|f| f[1].split(',').map(|t| t.trim().to_lowercase()).collect())
                    .unwrap_or_default();
                let mut score = 0.0;
                for t in &terms {
                    if !t.is_empty() && whole_phrase(&job, t) {
                        score += 3.0;
                    } else {
                        score += 0.7 * words(t).intersection(&job_words).count() as f64;
                    }
                }
                let head = body.split('\n').next().unwrap_or_default().to_lowercase();
                score += 0.5 * words(&head).intersection(&job_words).count() as f64;
                let s = sem.iter().find(|(e, _)| e == id).map_or(floor, |(_, s)| *s);
                score += 12.0 * (s - floor).max(0.0);
                if body.contains("link:") {
                    score += 1.0; // a link the client can open beats a description
                }
                for (age, rid) in recent.iter().rev().enumerate() {
                    if rid == id {
                        score -= 0.6 * (1.0 - age as f64 / (recent.len() + 1) as f64);
                    }
                }
                Candidate {
                    score,
                    id: id.clone(),
                    body: body.clone(),
                }
            })
            .collect();
        scored.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
        scored.truncate(k);
        scored
    }

    fn record_citations(&self, draft: &str) {
        let hit = cited_ids(&self.entries, draft);
        if !hit.is_empty() {
            let _ = crate::repositories::state_store::append_lines(&self.store.path("recent_citations.txt"), &hit);
        }
    }

    pub fn prompt(&self, job_block: &str) -> (String, String) {
        let template = std::fs::read_to_string(self.config.watcher_dir.join("prompt-draft.md")).unwrap_or_default();
        let cands = self.pick_candidates(job_block, CANDIDATES);
        let catalog = format!(
            "Candidates for THIS job, best fit first. Cite the closest match; use a different one in B only if it fits as well. Do not cite anything outside this list.\n\n{}",
            cands.iter().map(|c| c.body.as_str()).collect::<Vec<_>>().join("\n\n")
        );
        self.log(&format!(
            "candidates: {}",
            cands
                .iter()
                .map(|c| format!("{}({:.1})", c.id, c.score))
                .collect::<Vec<_>>()
                .join(", ")
        ));
        let opening = client_opening(job_block);
        let instruction = if opening.is_empty() {
            String::new()
        } else {
            format!("  THIS CLIENT ASKED: start the proposal with \"{opening}\". Both drafts begin with exactly \"{opening}\".")
        };
        let prompt = template
            .replace("__CLIENT_INSTRUCTION__", &instruction)
            .replace("__CATALOG__", catalog.trim())
            .replace("__JOB_BLOCK__", job_block.trim());
        (prompt, opening)
    }

    /// Drafts A and B for one job. DRAFT_BACKEND picks who writes first; on a usage limit the other one does.
    pub fn draft(&self, job_block: &str) -> Option<String> {
        let (prompt, opening) = self.prompt(job_block);
        let first = Backend::parse(&self.config.var("DRAFT_BACKEND", "codex"));
        let second = if first == Backend::Codex {
            Backend::Claude
        } else {
            Backend::Codex
        };
        for backend in [first, second] {
            match self.model.draft(backend, &prompt) {
                Err(TextError::Limit(text)) => {
                    let _ = llm_limits::mark(&self.store, backend.as_str(), &text);
                    self.log(&format!("{} usage limit; trying the other backend", backend.as_str()));
                }
                Err(TextError::Failed(why)) => {
                    self.log(&format!("{} draft failed: {}", backend.as_str(), why));
                    return None;
                }
                Ok(text) if !text.contains("PROPOSAL A") => {
                    self.log(&format!("no PROPOSAL A in {} output", backend.as_str()));
                    return None;
                }
                Ok(text) => {
                    self.record_citations(&text);
                    if backend == Backend::Claude {
                        self.log(&format!(
                            "drafted on {}",
                            self.config
                                .var("DRAFT_MODEL", &self.config.var("WATCHER_MODEL", "claude-sonnet-5"))
                        ));
                    }
                    if opening.is_empty() {
                        return Some(text);
                    }
                    return Some(
                        DRAFT_BODY
                            .replace_all(&text, |c: &regex::Captures| {
                                format!("{}{}```", &c[1], enforce_opening(&c[2], &opening))
                            })
                            .into_owned(),
                    );
                }
            }
        }
        None
    }

    /// Fill a scan report in place: drafts under every FRESH MATCH block (replacing any the scan wrote).
    pub fn draft_report(&self, report: &str) -> String {
        if !report.contains("FRESH MATCH") {
            return report.to_string();
        }
        let mut out = String::new();
        let mut n = 0;
        for part in split_before_matches(report) {
            if !part.starts_with("FRESH MATCH") {
                out.push_str(part);
                continue;
            }
            n += 1;
            let (job, sep_rest) = match part.find("\n---") {
                Some(i) => (&part[..i], &part[i..]),
                None => (part, ""),
            };
            let job = PROPOSAL_HEAD.find(job).map_or(job, |m| &job[..m.start()]).trim_end();
            match self.draft(job) {
                Some(drafts) => {
                    self.log(&format!("drafted job {n}"));
                    out.push_str(&format!("{job}\n\n{drafts}\n{sep_rest}"));
                }
                None => out.push_str(&format!(
                    "{job}\n\nDRAFTS FAILED — retry the ChatGPT draft when available.\n{sep_rest}"
                )),
            }
        }
        out
    }
}

/// `re.split(r"(?m)^(?=FRESH MATCH\s*$)", text)`: cut before every FRESH MATCH line; a match at
/// the very start leaves an empty first piece, as in Python.
fn split_before_matches(text: &str) -> Vec<&str> {
    let mut cuts = vec![0];
    let mut pos = 0;
    for line in text.split_inclusive('\n') {
        if line.strip_prefix("FRESH MATCH").is_some_and(|r| r.trim().is_empty()) {
            cuts.push(pos);
        }
        pos += line.len();
    }
    cuts.push(text.len());
    cuts.windows(2).map(|w| &text[w[0]..w[1]]).collect()
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn openings() {
        assert_eq!(
            client_opening("Please start your proposal with sofo ios so I know you read this."),
            "sofo ios"
        );
        assert_eq!(client_opening("Begin your application with \"banana\"."), "banana");
        assert_eq!(client_opening("We will start with React Native and move on."), "");
        assert_eq!(client_opening("Start with a short intro about yourself"), "");
        assert_eq!(enforce_opening("  We fixed it", "banana"), "banana We fixed it");
        assert_eq!(enforce_opening("Banana, we fixed it", "banana"), "Banana, we fixed it");
    }

    #[test]
    fn python_test_cases() {
        // test_client_opening.py
        for (text, phrase) in [
            ("Please start with sofo ios so I know you read this.", "sofo ios"),
            ("Start your proposal with \"BLUE MANGO\".", "BLUE MANGO"),
            ("Begin your application with the word pineapple.", "pineapple"),
            ("Open your cover letter with 'RAG2026'", "RAG2026"),
            ("Start with BLUEBIRD to prove you are not a bot", "BLUEBIRD"),
        ] {
            assert_eq!(client_opening(text), phrase, "{text}");
        }
        for text in [
            "We want to start with React Native for both apps.",
            "We will start with the MVP",
            "Can you start with us next week",
            "start your proposal with a short intro about you",
            "We start with design then we read reviews",
        ] {
            assert_eq!(client_opening(text), "", "{text}");
        }
        assert_eq!(enforce_opening("Your reports...", "sofo ios"), "sofo ios Your reports...");
        assert_eq!(
            enforce_opening("Sofo ios. Your reports", "sofo ios"),
            "Sofo ios. Your reports"
        );
    }

    #[test]
    fn phrase_boundaries() {
        assert!(whole_phrase("we use react native daily", "react native"));
        assert!(!whole_phrase("preact", "react"));
        assert!(whole_phrase("preact or react", "react"));
    }

    #[test]
    fn split_like_python() {
        assert_eq!(
            split_before_matches("FRESH MATCH\na\nFRESH MATCH\nb\n"),
            vec!["", "FRESH MATCH\na\n", "FRESH MATCH\nb\n"]
        );
        assert_eq!(split_before_matches("x\nFRESH MATCH\na"), vec!["x\n", "FRESH MATCH\na"]);
    }

    struct Fake(std::sync::Mutex<Vec<Backend>>, Result<String, TextError>);
    impl TextModel for Fake {
        fn draft(&self, b: Backend, _: &str) -> Result<String, TextError> {
            self.0.lock().unwrap().push(b);
            if b == Backend::Codex {
                Err(TextError::Limit("usage limit reached".into()))
            } else {
                self.1.clone()
            }
        }
        fn text(&self, _: &str, _: std::time::Duration) -> Result<String, String> {
            Err("unused".into())
        }
    }

    fn setup() -> (tempfile::TempDir, Config) {
        let dir = tempfile::tempdir().unwrap();
        let w = dir.path();
        std::fs::create_dir_all(w.join("state")).unwrap();
        std::fs::create_dir_all(w.join("profile")).unwrap();
        std::fs::write(
            w.join("prompt-draft.md"),
            "__CLIENT_INSTRUCTION__\n__CATALOG__\n__JOB_BLOCK__",
        )
        .unwrap();
        std::fs::write(
            w.join("profile/17-project-catalog.md"),
            "# Catalog\nA1. SaaS dashboard for clinics (2025)\nfits: django, react, saas\nlink: https://x.dev/a1/\n\nB2. Voice agent\nfits: twilio, voice agent\n",
        )
        .unwrap();
        let config = Config::from_map(&Default::default(), w.to_path_buf(), "");
        (dir, config)
    }

    #[test]
    fn ranking_and_citations() {
        let (_d, config) = setup();
        let fake = Fake(std::sync::Mutex::default(), Err(TextError::Failed("x".into())));
        let d = Drafter::new(&config, &fake, None);
        let c = d.pick_candidates("Need a Django + React SaaS admin", 6);
        assert_eq!(c[0].id, "A1");
        assert!(c[0].score > c[1].score);
        assert_eq!(cited_ids(d.entries(), "see https://x.dev/a1 for proof"), vec!["A1"]);
        assert_eq!(cited_ids(d.entries(), "my saas dashboard for clinics"), vec!["A1"]);
    }

    #[test]
    fn falls_back_on_a_limit_and_enforces_the_opening() {
        let (_d, config) = setup();
        let out = "PROPOSAL A:\n```\nWe fixed https://x.dev/a1/\n```\nPROPOSAL B:\n```\nOther\n```".to_string();
        let fake = Fake(std::sync::Mutex::default(), Ok(out));
        let d = Drafter::new(&config, &fake, None);
        let text = d.draft("FRESH MATCH\nJob\nStart your proposal with \"kiwi\".").unwrap();
        assert_eq!(*fake.0.lock().unwrap(), vec![Backend::Codex, Backend::Claude]);
        assert!(text.contains("```\nkiwi We fixed") && text.contains("```\nkiwi Other"));
        assert!(d.store.cooldown_until("codex") > 0.0, "codex marked as resting");
        assert_eq!(d.recent_ids(), vec!["A1"]);
        let report = d.draft_report("FRESH MATCH\nJob one\nPROPOSAL A:\nold\n---\ntail\n");
        assert!(report.starts_with("FRESH MATCH\nJob one\n\nPROPOSAL A:"), "{report}");
        assert!(report.ends_with("\n---\ntail\n") && !report.contains("old"));
    }
}
