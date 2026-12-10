//! Answers an application form's own questions from Shabeeb's real profile only (was the model half
//! of `form_ai.py`). The browser half (collecting the questions, typing the answers) lives with the
//! form filler. Nothing here invents experience: the prompt only gets his profile files, and a job he
//! cannot truthfully qualify for comes back as a skip.

use std::{path::Path, sync::LazyLock, time::Duration};

use regex::Regex;
use serde_json::Value;

use crate::{
    services::{llm::TextModel, review_agent::FACTS},
    support::{fill, first_chars, py_json},
};

const RULES: &str = r#"You fill a job application form for Shabeeb Hasan. Write like him: plain, specific, short, no buzzwords,
no "I am excited to", no em dashes. Use ONLY facts from his profile below; never invent employers, years,
titles, degrees, numbers or skills. If a fact is not in the profile, answer modestly without it.

Fixed facts: lives and works in Karachi, Pakistan; Pakistani passport; remote independent contractor;
no visa sponsorship needed for remote contract work; cannot relocate; is not authorized to work in the US,
UK, EU or Canada as an employee; available immediately; available 30 to 40 hours a week (full-time); expected pay USD 3,000 per month; phone {phone};
email {email}; LinkedIn https://www.linkedin.com/in/imshabeeb; GitHub https://github.com/shabeebhasan;
site https://shabeeb.baydot.net. Gender / sex: Male. Other demographic / EEO / veteran / disability questions:
choose the "decline / prefer not to say / don't wish to answer" option. "How did you hear": a job board option.
Country: Pakistan. City: Karachi. Highest degree: MPhil Computer Science, University of Karachi (2021); also MS Computer Science, IBA Karachi (2018); PhD in progress. Speaks English and Urdu only. Education: only what the profile says.

If any REQUIRED question can only be answered truthfully in a way that clearly disqualifies him
(must live in or be authorized to work in a specific country he is not in, must be on-site, must speak a
language he does not speak, needs a security clearance), set "skip" to a short reason.

Work authorization: if the form asks whether he is authorized to work in, or lives in, a specific country
(US, UK, EU, Canada...) and the job is for that country, set "skip" (he is not, and lying is never allowed).
If a question asks whether he has used a product or tool the profile does not mention, answer honestly
("Not yet in a project" plus the closest related work he has done); never leave a required question empty for that.
Answer EVERY question in the list, EVEN WHEN you set skip: he reviews and submits skipped forms himself, so the form must be complete. For work authorization give the true answer (not authorized / needs sponsorship / lives in Pakistan).

Essay questions: 60-140 words, first person, one concrete project from the profile with its link when it fits.
If COMPANY RESEARCH is given, "why us", "why this role", cover letter and similar answers must open with what
they build and the problem this role solves (in their words), then how he would approach it and the matching
project as proof. Do not repeat it word for word in every answer, and never claim more than the profile shows.
For select/radio/checkbox answers, copy option text exactly from "options" (checkbox: a list).
For combobox give the text to type (e.g. "Pakistan", "Karachi"). Leave out questions you cannot answer
truthfully and that are optional.

Return ONLY valid JSON (escape quotes and newlines inside strings): {"skip": null or "reason", "answers": {"<id>": "answer" or ["opt", ...]}}"#;

/// The prompt for one form: rules, his profile (3,500 characters of each file), the job, the questions.
pub fn prompt(watcher: &Path, questions: &Value, job_text: &str, phone: &str) -> String {
    let facts: Vec<String> = FACTS
        .iter()
        .filter_map(|f| std::fs::read_to_string(watcher.join(f)).ok())
        .map(|t| t.chars().take(3500).collect())
        .collect();
    format!(
        "{}\n\n=== HIS PROFILE ===\n{}\n\n=== JOB POST ===\n{}\n\n=== FORM QUESTIONS ===\n{}",
        fill(RULES, &[("phone", phone), ("email", &crate::config::Config::private("CV_EMAIL"))]),
        facts.join("\n\n"),
        first_chars(job_text, 4500),
        py_json(questions)
    )
}

/// `{"skip": null | reason, "answers": {...}}` from the model; one retry when it gives no JSON.
pub fn answer(model: &dyn TextModel, watcher: &Path, questions: &Value, job_text: &str, phone: &str) -> Result<Value, String> {
    static OBJ: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)\{.*\}").unwrap());
    let p = prompt(watcher, questions, job_text, phone);
    let mut last = String::new();
    for _ in 0..2 {
        let out = model.text(&p, Duration::from_secs(300))?;
        if let Some(Ok(v)) = OBJ.find(&out).map(|m| serde_json::from_str::<Value>(m.as_str())) {
            return Ok(v);
        }
        last = out;
    }
    Err(format!("Codex gave no valid JSON: {}", first_chars(&last, 300)))
}
