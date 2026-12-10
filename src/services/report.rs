//! Turns the FETCH step's report into ranked, scored job blocks for the notifiers.
//! A block starts with a `FRESH MATCH` line, then the title, the job link and the stats line.

use std::sync::LazyLock;

use chrono::{DateTime, Utc};
use regex::Regex;
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::{
    models::{JobFacts, Score},
    services::{
        patterns::proposals_upper,
        prefilter::age_minutes,
        scoring::{Semantic, score_job},
    },
    support::{fmt_g, py_str, round0, take_chars},
};

static DESC_START: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^JOB DESCRIPTION\s*\n").unwrap());
static DESC_END: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^(?:SCREENING QUESTIONS|RELEVANT PAST WORK|PROPOSAL [ABC]:)").unwrap());
static FACTS_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^JOB_FACTS:\s*(\{.*\})\s*$").unwrap());
static JOB_LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"jobs/~02(\d{19})").unwrap());

#[derive(Serialize)]
pub struct Ranked {
    pub block: String,
    pub score: Score,
}

/// Title plus description, and the facts JSON.
pub fn scoring_input(block: &str) -> (String, JobFacts) {
    let lines: Vec<&str> = block.lines().collect();
    let title = lines.get(1).copied().unwrap_or_default();
    let description = DESC_START.find(block).map_or("", |m| {
        let end = DESC_END.find_at(block, m.end()).map_or(block.len(), |e| e.start());
        &block[m.end()..end]
    });
    let facts = FACTS_LINE
        .captures(block)
        .and_then(|m| serde_json::from_str::<Value>(&m[1]).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    (format!("{title}\n{description}"), JobFacts(facts))
}

/// Lines 3 to 7 of a block carry the experience level.
pub fn level_line(block: &str) -> String {
    block.lines().skip(2).take(5).collect::<Vec<_>>().join("\n")
}

/// The LIST step already saw the proposal count and post time; use them when FETCH left them empty.
pub fn fill_from_listing(mut facts: JobFacts, listing: &Map<String, Value>, job_id: &str, now: DateTime<Utc>) -> JobFacts {
    let Some(c) = listing.get(job_id).and_then(Value::as_object) else {
        return facts;
    };
    let empty = |f: &JobFacts, k: &str| f.raw(k).is_none_or(Value::is_null);
    if empty(&facts, "proposals_max")
        && let Some(n) = proposals_upper(&py_str(c.get("proposals")))
    {
        facts.set("proposals_max", json!(n));
    }
    let published = c.get("published").filter(|p| !p.is_null() && p.as_str() != Some(""));
    if empty(&facts, "age_minutes")
        && let Some(age) = published.and_then(|p| age_minutes(Some(p), now))
    {
        facts.set("age_minutes", json!(round0(age)));
    }
    facts
}

/// The score card printed under the job link.
pub fn card(score: &Score) -> String {
    let mut lines = vec![format!(
        "SCORE: {}/100 · {:?} — {}",
        fmt_g(score.total),
        score.grade,
        score.grade.label()
    )];
    let pairs: Vec<String> = score
        .criteria
        .iter()
        .map(|(n, c)| format!("{n} {}/{}{}", fmt_g(c.score), c.max, if c.unknown { " (?)" } else { "" }))
        .collect();
    lines.push(pairs[..3].join(" · "));
    lines.push(pairs[3..].join(" · "));
    lines.push(format!("Strong point: {}", take_chars(&score.strong_point, 180)));
    if !score.emails.is_empty() {
        lines.push(format!(
            "⚠️ EMAIL IN POST: {} | possible scam. Do not email: contacting off Upwork before a contract breaks Upwork rules.",
            score.emails.join(", ")
        ));
    }
    lines.push(format!(
        "Concerns: {}",
        if score.concerns.is_empty() {
            "No flags in available data".into()
        } else {
            score.concerns.join("; ")
        }
    ));
    if !score.unknown.is_empty() {
        lines.push(format!("Unknown (neutral credit): {}", score.unknown.join("; ")));
    }
    lines.push(format!("Score v{}: local estimate, not a hiring probability.", score.version));
    lines.join("\n")
}

/// Everything a scoring run needs besides the report.
pub struct Context<'a> {
    pub catalog: Option<&'a str>,
    pub listing: &'a Map<String, Value>,
    pub semantic: Option<&'a Semantic<'a>>,
    pub now: DateTime<Utc>,
}

/// Scores one block and puts the card right after its first three lines (title and link stay put).
pub fn score_block(block: &str, ctx: &Context) -> (String, Score) {
    let (text, mut facts) = scoring_input(block);
    if let Some(m) = JOB_LINK.captures(block) {
        facts = fill_from_listing(facts, ctx.listing, &m[1], ctx.now);
    }
    let score = score_job(&text, &facts, ctx.catalog, &level_line(block), ctx.semantic);
    let lines: Vec<&str> = block.trim().lines().collect();
    let (head, rest) = lines.split_at(lines.len().min(3));
    (format!("{}\n{}\n{}\n", head.join("\n"), card(&score), rest.join("\n")), score)
}

fn is_fresh_match(line: &str) -> bool {
    line.trim_end() == "FRESH MATCH"
}

pub fn has_matches(report: &str) -> bool {
    report.lines().any(is_fresh_match)
}

/// The report cut before every `FRESH MATCH` line; only the parts that are blocks.
pub fn blocks(report: &str) -> Vec<&str> {
    let mut starts: Vec<usize> = Vec::new();
    let mut pos = 0;
    for line in report.split_inclusive('\n') {
        if is_fresh_match(line.trim_end_matches(['\n', '\r'])) {
            starts.push(pos);
        }
        pos += line.len();
    }
    starts
        .iter()
        .enumerate()
        .map(|(i, s)| &report[*s..starts.get(i + 1).copied().unwrap_or(report.len())])
        .collect()
}

/// Blocks ranked by score; those under `min` are left out of the output (all are in `ranked`).
pub fn score_report(report: &str, ctx: &Context, min: f64) -> (String, Vec<Ranked>) {
    let mut ranked: Vec<Ranked> = blocks(report)
        .into_iter()
        .map(|b| {
            let (block, score) = score_block(b, ctx);
            Ranked { block, score }
        })
        .collect();
    ranked.sort_by(|a, b| b.score.total.partial_cmp(&a.score.total).unwrap_or(std::cmp::Ordering::Equal));
    let delivered: Vec<&str> = ranked
        .iter()
        .filter(|r| r.score.total >= min)
        .map(|r| r.block.as_str())
        .collect();
    let out = if delivered.is_empty() {
        "No fresh jobs\nAll relevant candidates scored below 50/100.\n".to_string()
    } else {
        delivered.join("\n")
    };
    (out, ranked)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "Django React Supabase SaaS dashboard. Deliver an admin dashboard. Use Django and React. Tests must pass.";

    fn block(job: &str, facts: Value) -> String {
        format!(
            "FRESH MATCH\nJob {job}\nhttps://www.upwork.com/jobs/~02{job}\nJOB_FACTS: {facts}\nJOB DESCRIPTION\n{TEXT}\nSCREENING QUESTIONS\nNone\n"
        )
    }

    fn good() -> Value {
        json!({"budget_type": "hourly", "currency": "USD", "hourly_max": 40, "proposals_max": 5, "interviews": 0, "invites": 0,
               "client_rating": 4.9, "client_spend": 5000, "client_contracts": 12, "hire_rate": 0.8, "payment_verified": true,
               "deliverables": ["Deliver an admin dashboard."], "constraints": ["Use Django and React."], "acceptance_criteria": ["Tests must pass."]})
    }

    fn ctx(listing: &Map<String, Value>) -> Context<'_> {
        Context {
            catalog: Some(""),
            listing,
            semantic: None,
            now: Utc::now(),
        }
    }

    #[test]
    fn input_takes_title_description_and_facts() {
        let (text, facts) = scoring_input(&block("2106999999999999001", good()));
        assert_eq!(text, format!("Job 2106999999999999001\n{TEXT}\n"));
        assert_eq!(facts.repr("currency"), "USD");
    }

    #[test]
    fn report_is_ranked_and_cards_follow_the_link() {
        let listing = Map::new();
        let weak = json!({"budget_type": "hourly", "currency": "USD", "hourly_max": 10});
        let report = format!(
            "header line\n{}{}",
            block("2106999999999999002", weak),
            block("2106999999999999001", good())
        );
        let (out, ranked) = score_report(&report, &ctx(&listing), 50.0);
        assert_eq!(ranked.len(), 2);
        assert!(ranked[0].score.total > ranked[1].score.total);
        assert!(
            out.starts_with("FRESH MATCH\nJob 2106999999999999001\nhttps://www.upwork.com/jobs/~022106999999999999001\nSCORE: ")
        );
        assert!(!out.contains("header line"));
    }

    #[test]
    fn nothing_above_the_bar() {
        let listing = Map::new();
        let (out, _) = score_report(&block("2106999999999999002", json!({})), &ctx(&listing), 99.0);
        assert_eq!(out, "No fresh jobs\nAll relevant candidates scored below 50/100.\n");
    }

    #[test]
    fn listing_fills_missing_competition() {
        let listing: Map<String, Value> = serde_json::from_value(
            json!({"2106999999999999003": {"proposals": "20 to 50", "published": Utc::now().to_rfc3339()}}),
        )
        .unwrap();
        let (_, score) = score_block(&block("2106999999999999003", json!({"currency": "USD"})), &ctx(&listing));
        assert!(score.criterion("Competition").reason.starts_with("Proposals upper bound 50;"));
    }
}
