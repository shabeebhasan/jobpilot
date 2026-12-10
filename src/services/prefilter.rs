//! Free, local filter between the cheap LIST step and the expensive FETCH step of a scan.
//! Drops, with no LLM tokens: jobs already seen, too old, too crowded, from outside the allowed
//! countries, clearly unrelated, or far from his skills by meaning.

use std::path::Path;

use chrono::{DateTime, FixedOffset, NaiveDateTime, Utc};
use serde_json::{Map, Value, json};

use crate::{
    config::{Config, SEMANTIC_MIN},
    error::AppResult,
    models::{Candidate, candidate::parse_listing},
    repositories::{StateStore, state_store},
    services::{
        patterns::{self, ALLOWED_COUNTRIES, ASIA, KEYWORDS, NUMBERS, STILL_DEV, UNRELATED},
        semantic::{Embedder, similarity_to},
    },
    support::{py_str, take_chars},
};

/// The settings the prefilter reads.
#[derive(Clone, Debug)]
pub struct Rules {
    pub max_age_min: f64,
    pub max_proposals: i64,
    pub min_proposals: i64,
    pub require_metadata: bool,
    pub country_filter: bool,
    pub proposal_filter: bool,
    pub outside_asia: bool,
    pub fetch_limit: usize,
}

impl From<&Config> for Rules {
    fn from(c: &Config) -> Self {
        Self {
            max_age_min: c.max_age_min,
            max_proposals: c.max_proposals,
            min_proposals: c.min_proposals,
            require_metadata: c.require_metadata,
            country_filter: c.country_filter,
            proposal_filter: c.proposal_filter,
            outside_asia: c.outside_asia,
            fetch_limit: c.fetch_limit,
        }
    }
}

/// One looked-at candidate: `reason` is None when it is kept.
#[derive(Clone, Debug)]
pub struct Verdict {
    pub candidate: Candidate,
    pub id: String,
    pub reason: Option<String>,
}

/// Python's `datetime.fromisoformat` for the timestamps Upwork and the archive use.
pub fn parse_iso(s: &str) -> Option<DateTime<FixedOffset>> {
    let s = s.trim().replace('Z', "+00:00");
    DateTime::parse_from_rfc3339(&s)
        .or_else(|_| DateTime::parse_from_str(&s, "%Y-%m-%dT%H:%M:%S%.f%:z"))
        .or_else(|_| DateTime::parse_from_str(&s, "%Y-%m-%d %H:%M:%S%.f%:z"))
        .or_else(|_| DateTime::parse_from_str(&s, "%Y-%m-%dT%H:%M%:z"))
        .ok()
}

/// Minutes since a job was posted; a time without a zone is read as UTC.
pub fn age_minutes(published: Option<&Value>, now: DateTime<Utc>) -> Option<f64> {
    let s = py_str(published);
    let t = parse_iso(&s).map(|t| t.with_timezone(&Utc)).or_else(|| {
        ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M", "%Y-%m-%d"]
            .iter()
            .find_map(|f| NaiveDateTime::parse_from_str(s.trim(), f).ok())
            .map(|n| n.and_utc())
    })?;
    Some((now - t).num_milliseconds() as f64 / 60_000.0)
}

/// Strict mode: the proposal band must be known and inside min..max.
pub fn proposal_band_ok(value: Option<&Value>, rules: &Rules) -> bool {
    let text = py_str(value).to_lowercase();
    let nums: Vec<i64> = NUMBERS.find_iter(&text).filter_map(|m| m.as_str().parse().ok()).collect();
    if nums.is_empty() || ["+", "fewer", "less", "more"].iter().any(|w| text.contains(w)) {
        return false;
    }
    let (lo, hi) = (*nums.iter().min().unwrap(), *nums.iter().max().unwrap());
    rules.min_proposals <= lo && hi <= rules.max_proposals
}

fn rule_reason(
    c: &Candidate,
    id: &str,
    text: &str,
    seen: &std::collections::HashSet<String>,
    now: DateTime<Utc>,
    rules: &Rules,
) -> Option<String> {
    let country = c.country();
    let age = age_minutes(c.get("published"), now);
    let unknown_country = ["", "null", "none", "unknown", "?"].contains(&country.as_str());
    if id.is_empty() {
        Some("no id".into())
    } else if seen.contains(id) {
        Some("seen".into())
    } else if rules.require_metadata && age.is_none_or(|a| a < 0.0) {
        Some("unknown or future posting time".into())
    } else if rules.proposal_filter && rules.require_metadata && !proposal_band_ok(c.get("proposals"), rules) {
        Some("proposal count outside requested range or unknown".into())
    } else if let Some(a) = age.filter(|a| *a > rules.max_age_min) {
        Some(format!("{a:.0} min old"))
    } else if rules.proposal_filter
        && patterns::proposals_upper(&py_str(c.get("proposals"))).is_some_and(|n| n > rules.max_proposals)
    {
        Some(format!("{} proposals", py_str(c.get("proposals"))))
    } else if rules.outside_asia && (ASIA.contains(country.as_str()) || unknown_country) {
        Some("Asian or unknown client location (saved in archive)".into())
    } else if rules.country_filter
        && !country.is_empty()
        && !["null", "none", "unknown"].contains(&country.as_str())
        && !ALLOWED_COUNTRIES.contains(country.as_str())
    {
        Some(format!("country {country}"))
    } else if UNRELATED.is_match(text) && !STILL_DEV.is_match(text) {
        Some("unrelated work".into())
    } else {
        None
    }
}

/// Judges every candidate. Rules first; the survivors are then compared by meaning.
pub fn decide(
    cands: Vec<Candidate>,
    seen: &std::collections::HashSet<String>,
    now: DateTime<Utc>,
    rules: &Rules,
    embedder: Option<&dyn Embedder>,
) -> Vec<Verdict> {
    let mut rows = Vec::with_capacity(cands.len());
    let mut texts = Vec::with_capacity(cands.len());
    for c in cands {
        let id = c.job_id();
        let text = format!("{}. {}", c.title(), c.text("snippet"));
        let reason = rule_reason(&c, &id, &text, seen, now, rules);
        rows.push(Verdict {
            candidate: c,
            id,
            reason,
        });
        texts.push(text);
    }
    let pending: Vec<usize> = (0..rows.len()).filter(|i| rows[*i].reason.is_none()).collect();
    if let (false, Some(model)) = (pending.is_empty(), embedder) {
        let sims = similarity_to(
            model,
            patterns::SKILLS_PROFILE,
            &pending.iter().map(|i| texts[*i].clone()).collect::<Vec<_>>(),
        );
        for (i, sim) in pending.into_iter().zip(sims) {
            if sim < SEMANTIC_MIN && !KEYWORDS.is_match(&texts[i]) {
                rows[i].reason = Some(format!("far from skills ({sim:.2})"));
            }
        }
    }
    rows
}

/// What one prefilter run prints: survivors for the FETCH step, and a summary for the log.
pub struct Outcome {
    pub survivors: Vec<String>,
    pub summary: String,
}

/// Same contract as `prefilter.py <list-output> <seen-file> <checked-file>`.
pub fn run(
    listing: &Path,
    seen_file: &Path,
    checked_file: &Path,
    rules: &Rules,
    embedder: Option<&dyn Embedder>,
    now: DateTime<Utc>,
) -> AppResult<Outcome> {
    let seen = state_store::read_ids(&[seen_file, checked_file]);
    let cands = parse_listing(&std::fs::read_to_string(listing)?);
    let listed = cands.len();
    // first verdict per id wins, in listing order
    let mut unique: Vec<Verdict> = Vec::new();
    for v in decide(cands, &seen, now, rules, embedder) {
        if !unique.iter().any(|u| u.id == v.id) {
            unique.push(v);
        }
    }
    let mut keep: Vec<&Verdict> = unique.iter().filter(|v| v.reason.is_none()).collect();
    if rules.fetch_limit > 0 {
        keep.truncate(rules.fetch_limit);
    }

    // the scorer reads proposal counts and post times from here when the FETCH step leaves them empty
    let store = StateStore::new(checked_file.parent().unwrap_or(Path::new(".")));
    let mut known: Map<String, Value> = store.candidate_facts();
    for v in unique.iter().filter(|v| !v.id.is_empty()) {
        let c = &v.candidate;
        known.insert(v.id.clone(), json!({"proposals": c.get("proposals").cloned().unwrap_or(Value::Null), "published": c.get("published").cloned().unwrap_or(Value::Null)}));
    }
    store.save_candidate_facts(known)?;

    // every kept candidate is remembered, so a job the FETCH step drops is not fetched again
    let new: Vec<String> = keep
        .iter()
        .filter(|v| !v.id.is_empty() && !seen.contains(&v.id))
        .map(|v| v.id.clone())
        .collect();
    state_store::append_lines(checked_file, &new)?;

    let survivors = keep
        .iter()
        .map(|v| {
            let c = &v.candidate;
            let country = c.text_or_empty("country");
            format!(
                "- id {} | {} | {} | {}",
                v.id,
                c.text_or_empty("url"),
                c.title(),
                if country.is_empty() { "?".into() } else { country }
            )
        })
        .collect();
    let dropped: Vec<String> = unique
        .iter()
        .filter_map(|v| {
            v.reason
                .as_ref()
                .map(|r| format!("{} ({r})", take_chars(&v.candidate.title(), 50)))
        })
        .collect();
    let dropped = take_chars(&dropped.join("; "), 600);
    let summary = format!(
        "prefilter: {listed} listed, {} kept, dropped: {}",
        keep.len(),
        if dropped.is_empty() { "none" } else { &dropped }
    );
    Ok(Outcome { survivors, summary })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;
    use std::collections::HashSet;

    fn rules() -> Rules {
        Rules::from(&Config::for_dir("/tmp/none".into()))
    }

    fn cand(i: u32, title: &str, country: Option<&str>, minutes: i64, snippet: &str) -> Candidate {
        let published = (Utc::now() - Duration::minutes(minutes)).to_rfc3339();
        Candidate(serde_json::from_value(json!({"id": format!("21069999999999990{i:02}"), "title": title, "country": country, "snippet": snippet, "published": published})).unwrap())
    }

    fn reasons(c: Vec<Candidate>, seen: &[&str], r: &Rules) -> std::collections::HashMap<String, Option<String>> {
        let seen: HashSet<String> = seen.iter().map(|s| s.to_string()).collect();
        decide(c, &seen, Utc::now(), r, None)
            .into_iter()
            .map(|v| (v.candidate.title(), v.reason))
            .collect()
    }

    #[test]
    fn keeps_relevant_fresh_allowed_job() {
        let r = reasons(
            vec![cand(
                1,
                "Uber-like ride booking app",
                Some("United States"),
                10,
                "customers and drivers, payments",
            )],
            &[],
            &rules(),
        );
        assert_eq!(r["Uber-like ride booking app"], None);
    }

    #[test]
    fn drops_old_seen_country_and_unrelated() {
        let r = reasons(
            vec![
                cand(2, "RAG chatbot", Some("United States"), 50, ""),
                cand(3, "Next.js dashboard", Some("India"), 10, ""),
                cand(4, "Voice over artist for ads", Some("United States"), 10, ""),
                cand(5, "Seen job", Some("United States"), 10, ""),
            ],
            &["2106999999999999005"],
            &rules(),
        );
        assert!(r["RAG chatbot"].as_deref().unwrap().contains("min old"));
        assert!(r["Next.js dashboard"].as_deref().unwrap().contains("country"));
        assert_eq!(r["Voice over artist for ads"].as_deref(), Some("unrelated work"));
        assert_eq!(r["Seen job"].as_deref(), Some("seen"));
    }

    #[test]
    fn unknown_country_is_kept() {
        let r = reasons(vec![cand(6, "Django API developer", None, 10, "")], &[], &rules());
        assert_eq!(r["Django API developer"], None);
    }

    #[test]
    fn strict_metadata_and_proposal_boundaries() {
        let r = Rules {
            require_metadata: true,
            min_proposals: 10,
            max_proposals: 15,
            max_age_min: 1440.0,
            country_filter: false,
            ..rules()
        };
        for (count, keep) in [
            (Some("10 to 15"), true),
            (Some("10"), true),
            (Some("15"), true),
            (Some("5 to 10"), false),
            (Some("15 to 20"), false),
            (Some("Fewer than 5"), false),
            (None, false),
        ] {
            let mut c = cand(8, "Python backend", Some("Pakistan"), 960, "");
            c.0.insert("proposals".into(), count.map_or(Value::Null, |s| json!(s)));
            let reason = decide(vec![c], &HashSet::new(), Utc::now(), &r, None).remove(0).reason;
            assert_eq!(reason.is_none(), keep, "{count:?} {reason:?}");
        }
        let mut c = cand(9, "Python API", Some("United States"), 1441, "");
        c.0.insert("proposals".into(), json!("10 to 15"));
        assert!(
            decide(vec![c.clone()], &HashSet::new(), Utc::now(), &r, None)[0]
                .reason
                .as_deref()
                .unwrap()
                .contains("min old")
        );
        c.0.insert("published".into(), Value::Null);
        assert_eq!(
            decide(vec![c], &HashSet::new(), Utc::now(), &r, None)[0].reason.as_deref(),
            Some("unknown or future posting time")
        );
    }

    struct Far;
    impl Embedder for Far {
        fn embed(&self, texts: &[String]) -> Vec<Vec<f32>> {
            texts
                .iter()
                .enumerate()
                .map(|(i, _)| if i == 0 { vec![1.0, 0.0] } else { vec![0.0, 1.0] })
                .collect()
        }
    }

    #[test]
    fn far_by_meaning_only_without_keywords() {
        let seen = HashSet::new();
        let v = decide(
            vec![
                cand(1, "Knitting pattern help", Some("US"), 5, ""),
                cand(2, "Python scraper", Some("US"), 5, ""),
            ],
            &seen,
            Utc::now(),
            &rules(),
            Some(&Far),
        );
        assert_eq!(v[0].reason.as_deref(), Some("far from skills (0.00)"));
        assert_eq!(v[1].reason, None);
    }

    #[test]
    fn run_writes_facts_and_checked_ids() {
        let dir = tempfile::tempdir().unwrap();
        let p = |n: &str| dir.path().join(n);
        let now = Utc::now();
        let fresh = (now - Duration::minutes(5)).to_rfc3339();
        std::fs::write(p("list.md"), format!("CANDIDATE {{\"id\":\"2106999999999999001\",\"url\":\"https://u/1\",\"title\":\"Python API\",\"country\":\"United States\",\"published\":\"{fresh}\",\"proposals\":\"5 to 10\"}}\nCANDIDATE {{\"id\":\"2106999999999999002\",\"title\":\"Logo design\",\"published\":\"{fresh}\"}}\n")).unwrap();
        let out = run(&p("list.md"), &p("seen.txt"), &p("checked.txt"), &rules(), None, now).unwrap();
        assert_eq!(
            out.survivors,
            ["- id 2106999999999999001 | https://u/1 | Python API | United States"]
        );
        assert!(
            out.summary
                .starts_with("prefilter: 2 listed, 1 kept, dropped: Logo design (unrelated work)")
        );
        assert_eq!(std::fs::read_to_string(p("checked.txt")).unwrap(), "2106999999999999001\n");
        let facts: Map<String, Value> =
            serde_json::from_str(&std::fs::read_to_string(p("candidate-facts.json")).unwrap()).unwrap();
        assert_eq!(facts["2106999999999999001"]["proposals"], "5 to 10");
        // a second run sees it as already checked
        let again = run(&p("list.md"), &p("seen.txt"), &p("checked.txt"), &rules(), None, now).unwrap();
        assert!(again.survivors.is_empty());
    }
}
