//! Reviewer for the auto-apply runs (was `review_agent.py`, 24 Oct 2026). Gives a model the new
//! runs, the AI answers each form got and his profile, and posts its report. It only reports; it
//! changes nothing.

use std::{collections::HashSet, path::Path, time::Duration};

use serde_json::{Map, Value};

use crate::{
    services::{
        founders::{Notify, rows_of},
        llm::TextModel,
    },
    support::{first_chars, py_json, py_str},
};

/// `form_ai.FACTS`: the profile files the reviewer checks answers against.
pub const FACTS: [&str; 5] = [
    "profile/site-summary-llms.txt",
    "profile/14-portfolio-items.md",
    "profile/portfolio-links.md",
    "profile/15-shabeeb-voice.md",
    "profile/upwork-overview-final.txt",
];

/// The runs not reviewed yet, each with its form log's AI answers and last errors.
pub fn new_runs(state: &Path) -> Vec<Map<String, Value>> {
    let seen: HashSet<String> = std::fs::read_to_string(state.join("review-seen.txt"))
        .unwrap_or_default()
        .split_whitespace()
        .map(String::from)
        .collect();
    rows_of(&state.join("auto-runner.jsonl"))
        .into_iter()
        .filter(|r| !seen.contains(&py_str(r.get("id"))) && !py_str(r.get("outcome")).starts_with("filtered"))
        .map(|mut r| {
            if let Ok(text) = std::fs::read_to_string(state.join(format!("ff-{}.log", py_str(r.get("id"))))) {
                let ai: Vec<Value> = text
                    .lines()
                    .filter(|l| l.starts_with("AI "))
                    .map(|l| l.chars().skip(3).take(2997).collect::<String>().into())
                    .collect();
                let errs: Vec<&str> = text.lines().filter(|l| l.contains("Error")).collect();
                let errors: Vec<Value> = errs[errs.len().saturating_sub(3)..].iter().map(|l| first_chars(l, 200).into()).collect();
                r.insert("ai".into(), Value::Array(ai));
                r.insert("errors".into(), Value::Array(errors));
            }
            r
        })
        .collect()
}

pub fn prompt(watcher: &Path, new: &[Map<String, Value>]) -> String {
    let facts: Vec<String> = FACTS
        .iter()
        .filter_map(|f| std::fs::read_to_string(watcher.join(f)).ok())
        .map(|t| t.chars().take(12000).collect())
        .collect();
    let runs = py_json(&Value::Array(new.iter().cloned().map(Value::Object).collect()));
    format!(
        "You review job applications that a bot submitted for Shabeeb Hasan (Karachi, Pakistan; remote
contractor; not authorized to work in the US/UK/EU/Canada; gender male; USD 3,000/month).
Check each item below and report problems only, most serious first:
1. Any answer claiming something not supported by his profile (employer, years, degree, skill, metric).
2. Any untrue eligibility answer (work authorization, residence, relocation, on-site, clearance, language).
3. Jobs applied that he clearly does not fit, or good fits that were skipped or failed.
4. Duplicates, emails to a wrong company, and bugs (timeouts, errors, 'no confirmation', captcha stops).
5. Essay quality: generic, AI-sounding, or wrong company name.
Then give counts: submitted, emailed, skipped (not eligible), stopped (captcha/required), errors.
Write in short Roman Urdu for Shabeeb, quoting the job title for each problem. If all is fine, say so in one line.

=== HIS PROFILE ===
{}

=== RUNS ===
{}",
        facts.join("\n\n"),
        first_chars(&runs, 60000)
    )
}

/// One review: report to `state/review.md` and the apply channel, then mark the runs seen.
pub fn run(watcher: &Path, model: &dyn TextModel, channel: &dyn Notify) -> Result<(), String> {
    let state = watcher.join("state");
    let new = new_runs(&state);
    if new.is_empty() {
        println!("nothing new");
        return Ok(());
    }
    let report = model.text(&prompt(watcher, &new), Duration::from_secs(600))?.trim().to_string();
    std::fs::write(state.join("review.md"), format!("# Review {}\n\n{report}\n", chrono::Local::now().format("%F %R")))
        .map_err(|e| e.to_string())?;
    let chars: Vec<char> = report.chars().collect();
    for i in (0..chars.len().min(5700)).step_by(1900) {
        let part: String = chars[i..(i + 1900).min(chars.len())].iter().collect();
        channel.note(&format!("{}{part}", if i == 0 { "🔎 **Auto-apply review**\n" } else { "" }));
    }
    let ids: Vec<String> = new.iter().map(|r| py_str(r.get("id"))).collect();
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(state.join("review-seen.txt")).map_err(|e| e.to_string())?;
    writeln!(f, "{}", ids.join("\n")).map_err(|e| e.to_string())?;
    println!("{}", first_chars(&report, 500));
    Ok(())
}
