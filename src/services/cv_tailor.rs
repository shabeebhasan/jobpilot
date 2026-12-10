//! A CV built for one job (was `cv_tailor.py`, Dec 2026). The job's words pick the closest role, the
//! projects that match go first, and the skills the job names lead the skills line. Everything comes
//! from the site's audited `roles.json`, so a tailored CV can only select and reorder true claims.
//! A model may write the headline and summary; code checks that every number and tech word in them is
//! in his facts, else the closest role's own headline and summary are used.

use std::{
    path::{Path, PathBuf},
    sync::LazyLock,
    time::Duration,
};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::{
    services::{cv_pdf, llm::TextModel},
    support::{PY_SPACE, first_chars, py_json},
};

pub const FILENAME: &str = "Shabeeb_Hasan_Resume.pdf";
pub const MAX_PROJECTS: usize = 5;
pub const MAX_SKILLS: usize = 14;

/// (title, dates, body, body when the job has no use for the first part, keep-if pattern).
pub type ExperienceEntry = (&'static str, &'static str, &'static str, Option<&'static str>, Option<&'static str>);

/// CV rules (4 Dec 2026): no personal fields, no experience the job has no use for.
pub const EXPERIENCE: [ExperienceEntry; 5] = [
    (
        "Independent Software Engineer and Consultant",
        "Nov 2015 - present",
        "Client delivery across AI applications, web and mobile products. 133 completed contracts; 71% from repeat clients. Requirements, engineering, testing and handover.",
        None,
        None,
    ),
    ("Artificial Intelligence Researcher, Regex.", "Apr 2026 - present", "Applied AI research, model evaluation and validation.", None, None),
    ("Founder and Software Engineer, Baydot", "Jan 2016 - present", "Software services and own product development; AI consulting since 2020.", None, None),
    (
        "Software Developer, Dis-Connect, Germany",
        "Nov 2024 - Jul 2026",
        "PHP/Yii2 and SAP integration; Expo emotion-analysis application and FastAPI/Celery LoRA training pipelines.",
        Some("Expo emotion-analysis application and FastAPI/Celery LoRA training pipelines."),
        Some(r"\bphp\b|yii|\bsap\b|\berp\b"),
    ),
    (
        "Software Developer, Synapse Consulting",
        "Jan 2014 - Mar 2016",
        "Web, mobile and desktop application delivery for agency clients.",
        Some(""),
        Some(r"agency|desktop|wordpress|\bphp\b|web develop|mobile|full[- ]?stack|front[- ]?end"),
    ),
];

pub static PERSONAL_FIELDS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)marital|married|date of birth|\bdob\b|religion|caste|hobb|interests:|cnic|national id|passport no|\bmatric|intermediate \(|higher secondary|secondary school|ssc\b|hsc\b|father'?s name|gender").unwrap()
});

/// Words a job uses for a skill -> the spelling his facts use, in Python's dict order.
pub const ALIASES: &[(&str, &str)] = &[
    ("postgres", "PostgreSQL"), ("postgresql", "PostgreSQL"), ("django rest framework", "Django/DRF"), ("drf", "Django/DRF"),
    ("nextjs", "Next.js"), ("next.js", "Next.js"), ("node", "Node.js"), ("nodejs", "Node.js"), ("node.js", "Node.js"),
    ("react native", "React Native"), ("react", "React"), ("typescript", "TypeScript"), ("ts", "TypeScript"),
    ("llm", "LLM"), ("llms", "LLM"), ("large language model", "LLM"), ("genai", "LLM"), ("generative ai", "LLM"),
    ("rag", "RAG"), ("retrieval", "RAG"), ("embeddings", "OpenAI embeddings"), ("vector", "RAG"),
    ("ocr", "OCR"), ("computer vision", "OpenCV"), ("opencv", "OpenCV"), ("aws", "AWS"), ("lambda", "AWS Lambda"),
    ("gcp", "GCP"), ("google cloud", "GCP"), ("docker", "Docker"), ("celery", "Celery"), ("stripe", "Stripe"),
    ("twilio", "Twilio"), ("elevenlabs", "ElevenLabs"), ("vapi", "Vapi"), ("voice", "Voice AI"), ("telephony", "Twilio"),
    ("sms", "SMS"), ("webhook", "Webhooks"), ("webhooks", "Webhooks"), ("rest api", "REST APIs"), ("restful", "REST APIs"), ("api", "API integration"),
    ("apis", "API integration"), ("integration", "API integration"), ("integrations", "API integration"),
    ("python", "Python"), ("fastapi", "FastAPI"), ("django", "Django"), ("flask", "Flask"), ("laravel", "Laravel"),
    ("php", "PHP"), ("supabase", "Supabase"), ("bullmq", "BullMQ"), ("redis", "Redis"),
    ("expo", "Expo"), ("ios", "iOS"), ("android", "Android"), ("mapbox", "Mapbox"), ("tensorflow", "TensorFlow"),
    ("scikit-learn", "scikit-learn"), ("sklearn", "scikit-learn"), ("machine learning", "scikit-learn"),
    ("stable diffusion", "Stable Diffusion"), ("lora", "LoRA"), ("comfyui", "ComfyUI"), ("golang", "Go"),
    ("testing", "Testing"), ("tests", "Testing"), ("pytest", "Testing"), ("healthcare", "healthcare"), ("clinic", "healthcare"),
    ("medical", "healthcare"), ("patient", "healthcare"), ("saas", "SaaS"), ("payments", "Stripe"), ("billing", "Stripe"),
    ("agent", "agents"), ("agents", "agents"), ("agentic", "agents"), ("openai", "OpenAI"), ("document", "Document processing"),
    ("documents", "Document processing"), ("kubernetes", "Kubernetes"), ("k8s", "Kubernetes"), ("java", "Java"), ("kotlin", "Kotlin"), ("swift", "Swift"),
    ("rust", "Rust"), ("c#", "C#"), (".net", ".NET"), ("ruby", "Ruby"), ("rails", "Rails"), ("vue", "Vue"), ("angular", "Angular"),
    ("terraform", "Terraform"), ("azure", "Azure"), ("snowflake", "Snowflake"), ("spark", "Spark"), ("airflow", "Airflow"),
    ("odoo", "Odoo"), ("salesforce", "Salesforce"), ("hubspot", "HubSpot"), ("graphql", "GraphQL"), ("mongodb", "MongoDB"),
];

pub const EDUCATION: &str = "PhD Computer Science, University of Karachi - in progress.<br/>MPhil Computer Science, University of Karachi, 2019-2021; probabilistic ML research.<br/>MS Computer Science, IBA Karachi, 2017-2018. BS Software Engineering, University of Karachi, 2012-2015.";

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Project {
    pub title: String,
    pub kind: String,
    pub text: String,
    pub url: String,
    #[serde(default)]
    pub role: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Role {
    pub id: String,
    pub title: String,
    pub summary: String,
    pub skills: Vec<String>,
    pub projects: Vec<Project>,
    #[serde(default)]
    pub keywords: Vec<String>,
}

pub struct Facts {
    pub roles: Vec<Role>,
    pub projects: Vec<Project>,
    pub skills: Vec<String>,
}

pub fn load_facts(path: &Path) -> Result<Facts, String> {
    let roles: Vec<Role> = serde_json::from_slice(&std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?)
        .map_err(|e| e.to_string())?;
    let (mut projects, mut skills) = (Vec::<Project>::new(), Vec::<String>::new());
    for r in &roles {
        for p in &r.projects {
            if !projects.iter().any(|q| q.title == p.title) {
                projects.push(Project { role: r.id.clone(), ..p.clone() });
            }
        }
    }
    for r in &roles {
        for s in &r.skills {
            if !skills.contains(s) {
                skills.push(s.clone());
            }
        }
    }
    Ok(Facts { roles, projects, skills })
}

/// Python's `\w` on str: letters, digits, underscore.
fn word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Non-overlapping matches of `term` in `low` with `(?<![\w.])term(?![\w])`; both already lowercased.
fn count_bounded(term: &str, low: &str) -> usize {
    if term.is_empty() {
        return 0;
    }
    let (t, s): (Vec<char>, Vec<char>) = (term.chars().collect(), low.chars().collect());
    let (mut i, mut n) = (0, 0);
    while i + t.len() <= s.len() {
        if s[i..i + t.len()] == t[..]
            && (i == 0 || !(word_char(s[i - 1]) || s[i - 1] == '.'))
            && s.get(i + t.len()).is_none_or(|c| !word_char(*c))
        {
            n += 1;
            i += t.len();
        } else {
            i += 1;
        }
    }
    n
}

/// `_has`: the term appears in the text as a whole word.
pub fn has(term: &str, text: &str) -> bool {
    count_bounded(&term.to_lowercase(), &text.to_lowercase()) > 0
}

/// The skills a job asks for, in his facts' spelling, most mentioned first.
pub fn job_terms(job_text: &str) -> Vec<String> {
    static GO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bGo\b").unwrap());
    static NOT_LANG: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(&format!(r"^{PY_SPACE}+(?:to|live|ahead|through|beyond|from|with)\b")).unwrap());
    let low = job_text.to_lowercase();
    let mut counts: Vec<(String, usize)> = Vec::new();
    let mut add = |canon: &str, n: usize| match counts.iter_mut().find(|(c, _)| c == canon) {
        Some((_, k)) => *k += n,
        None => counts.push((canon.to_string(), n)),
    };
    for (word, canon) in ALIASES {
        let n = count_bounded(word, &low);
        if n > 0 {
            add(canon, n);
        }
    }
    // "Go" the language only with a capital G and not as the verb ("go live")
    let go = GO.find_iter(job_text).filter(|m| !NOT_LANG.is_match(&job_text[m.end()..])).count();
    if go > 0 {
        add("Go", go);
    }
    counts.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    counts.into_iter().map(|(t, _)| t).collect()
}

fn score_role(role: &Role, job_text: &str, terms: &[String]) -> usize {
    let low = job_text.to_lowercase();
    let kw = role.keywords.iter().filter(|k| low.contains(&k.to_lowercase())).count() * 2;
    kw + terms.iter().filter(|t| role.skills.iter().any(|sk| has(t, sk) || has(sk, t))).count()
}

pub struct Selection {
    pub role: Role,
    pub projects: Vec<Project>,
    pub skills: Vec<String>,
    pub terms: Vec<String>,
    pub covered: Vec<String>,
    pub gaps: Vec<String>,
    pub fact_text: String,
}

/// Deterministic selection: best role, projects and skills for this job. No model involved.
pub fn pick(job_title: &str, job_text: &str, facts: &Facts) -> Selection {
    let full = format!("{job_title}\n{job_title}\n{job_text}"); // the title counts twice
    let terms = job_terms(&full);
    let mut ranked: Vec<&Role> = facts.roles.iter().collect();
    ranked.sort_by_key(|r| std::cmp::Reverse(score_role(r, &full, &terms)));
    let best = ranked[0];
    let rank = |id: &str| ranked.iter().position(|r| r.id == id).unwrap_or(0);
    let p_score = |p: &Project| {
        let text = format!("{} {} {}", p.title, p.kind, p.text);
        let hits = terms.iter().filter(|t| has(t, &text)).count();
        let bonus = if p.role == best.id { 3.0 } else { (2.0 - rank(&p.role) as f64).max(0.0) };
        let kind = p.kind.to_lowercase();
        let own = if kind.contains("own product") || kind.contains("baydot build") { -0.5 } else { 0.0 };
        hits as f64 * 2.0 + bonus + own
    };
    let mut scored: Vec<(f64, &Project)> = facts.projects.iter().map(|p| (p_score(p), p)).collect();
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let chosen: Vec<Project> = scored.iter().take(MAX_PROJECTS).map(|(_, p)| (*p).clone()).collect();

    let mut fact_parts: Vec<String> = facts.skills.clone();
    fact_parts.extend(facts.projects.iter().map(|p| format!("{} {}", p.title, p.text)));
    let fact_text = fact_parts.join(" ").to_lowercase();
    let lead: Vec<&String> =
        facts.skills.iter().filter(|s| terms.iter().any(|t| has(t, s) || s.to_lowercase() == t.to_lowercase())).collect();
    let rest: Vec<&String> = best.skills.iter().filter(|s| !lead.contains(s)).collect();
    let filler: Vec<&String> =
        ranked.iter().skip(1).take(2).flat_map(|r| r.skills.iter()).filter(|s| !lead.contains(s) && !rest.contains(s)).collect();
    let mut line: Vec<String> = Vec::new();
    let mut seen: Vec<&String> = Vec::new();
    for s in lead.iter().chain(&rest).chain(&filler) {
        if seen.contains(s) {
            continue;
        }
        seen.push(s);
        if s.starts_with("LLM ") && line.iter().any(|x| x.starts_with("LLM ")) {
            continue; // "LLM applications" and "LLM integration" say the same thing
        }
        line.push((*s).clone());
    }
    line.truncate(MAX_SKILLS);
    let covered: Vec<String> =
        terms.iter().filter(|t| has(t, &fact_text) || facts.skills.iter().any(|s| has(t, s))).cloned().collect();
    let gaps = terms.iter().filter(|t| !covered.contains(t)).cloned().collect();
    Selection { role: best.clone(), projects: chosen, skills: line, terms, covered, gaps, fact_text }
}

/// Experience lines for this job: roles and clauses it has no use for are dropped (CV rule 8).
pub fn experience_for(job_text: &str) -> Vec<(String, String, String)> {
    EXPERIENCE
        .iter()
        .filter_map(|(title, dates, body, short, keep_if)| {
            let mut body = *body;
            if let Some(pat) = keep_if
                && !Regex::new(&format!("(?i){pat}")).unwrap().is_match(job_text)
            {
                match short {
                    Some(s) if !s.is_empty() => body = s,
                    _ => return None,
                }
            }
            Some((title.to_string(), dates.to_string(), body.to_string()))
        })
        .collect()
}

const PROMPT: &str = r#"Write the headline and summary for Shabeeb Hasan's CV for the job below.

Rules:
- Use ONLY the facts given. Do not add a skill, tool, employer, number or domain that is not in FACTS.
- headline: the role he is applying as, at most 7 words, no "|", no company name.
- summary: 2 sentences, at most 55 words, first person implied (no "I"), plain and specific: what he
  builds and the 1 or 2 facts most relevant to this job. No buzzwords ("passionate", "results-driven",
  "cutting-edge", "seasoned"). No em dashes.
- If the job asks for something he lacks, do not mention it.
- If the job text starts with COMPANY RESEARCH, aim the summary at the problem it names: his most relevant
  fact as proof he can solve that kind of problem (no company name, still only facts from FACTS).
Return JSON only: {"headline": "...", "summary": "..."}

=== JOB: {title} ===
{job}

=== FACTS ===
Closest role: {role_title}. {role_summary}
Skills: {skills}
Projects:
{projects}
Experience: 12+ years; 133 completed client contracts, 71% from repeat clients; Karachi, Pakistan, remote.
"#;

static BANNED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)passionate|results-driven|cutting-edge|seasoned|rockstar|ninja|world-class|—|–").unwrap());

/// Code check of the model's text: short, no banned words, every number and tech term in his facts.
pub fn valid_copy(headline: &str, summary: &str, sel: &Selection) -> bool {
    static NUM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d+").unwrap());
    if headline.is_empty() || summary.is_empty() || headline.split_whitespace().count() > 8 || summary.split_whitespace().count() > 70 {
        return false;
    }
    let both = format!("{headline}{summary}");
    if BANNED.is_match(&both) || headline.contains('|') {
        return false;
    }
    let mut allowed: Vec<&str> = NUM.find_iter(&sel.fact_text).map(|m| m.as_str()).collect();
    allowed.extend(["12", "133", "71"]);
    if NUM.find_iter(&both).any(|m| !allowed.contains(&m.as_str())) {
        return false;
    }
    let spaced = format!("{headline} {summary}");
    !ALIASES
        .iter()
        .any(|(word, canon)| has(word, &spaced) && word.chars().count() > 2 && !(has(word, &sel.fact_text) || has(canon, &sel.fact_text)))
}

pub fn copy_prompt(job_title: &str, job_text: &str, sel: &Selection) -> String {
    let projects: Vec<String> = sel.projects.iter().map(|p| format!("- {} ({}): {}", p.title, p.kind, p.text)).collect();
    crate::support::fill(
        PROMPT,
        &[
            ("title", job_title),
            ("job", first_chars(job_text, 3500)),
            ("role_title", &sel.role.title),
            ("role_summary", &sel.role.summary),
            ("skills", &sel.skills.join(", ")),
            ("projects", &projects.join("\n")),
        ],
    )
}

/// (headline, summary, "model" | "role").
pub fn write_copy(job_title: &str, job_text: &str, sel: &Selection, model: Option<&dyn TextModel>) -> (String, String, &'static str) {
    static OBJ: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)\{.*\}").unwrap());
    let fallback = (sel.role.title.clone(), sel.role.summary.clone(), "role");
    let Some(model) = model else { return fallback };
    let Ok(out) = model.text(&copy_prompt(job_title, job_text, sel), Duration::from_secs(180)) else { return fallback };
    let Some(Ok(Value::Object(d))) = OBJ.find(&out).map(|m| serde_json::from_str::<Value>(m.as_str())) else { return fallback };
    let (Some(h), Some(s)) = (
        d.get("headline").map_or(Some(""), Value::as_str),
        d.get("summary").map_or(Some(""), Value::as_str),
    ) else {
        return fallback;
    };
    let (h, s) = (h.trim(), s.trim());
    if valid_copy(h, s, sel) { (h.to_string(), s.to_string(), "model") } else { fallback }
}

/// `_key`: a folder name for one job.
pub fn key(s: &str) -> String {
    static NON: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^a-z0-9]+").unwrap());
    let low = if s.is_empty() { "job".to_string() } else { s.to_lowercase() };
    let k = NON.replace_all(&low, "-").trim_matches('-').to_string();
    let k = first_chars(&k, 60).to_string();
    if k.is_empty() { "job".into() } else { k }
}

pub struct Tailor<'a> {
    pub roles_file: PathBuf,
    pub out_dir: PathBuf,
    pub model: Option<&'a dyn TextModel>,
}

impl Tailor<'_> {
    /// Builds the CV PDF for one job: (path, report).
    pub fn tailor(&self, job_title: &str, job_text: &str, job_key: Option<&str>) -> Result<(PathBuf, Map<String, Value>), String> {
        let facts = load_facts(&self.roles_file)?;
        let sel = pick(job_title, job_text, &facts);
        let (headline, summary, source) = write_copy(job_title, job_text, &sel, self.model);
        let folder = self.out_dir.join(key(job_key.unwrap_or(job_title)));
        std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        let path = folder.join(FILENAME);
        let exp = experience_for(&format!("{job_title}\n{job_text}"));
        let (kept, text) = cv_pdf::render(&path, &headline, &summary, &sel.skills, &sel.projects, &exp, EDUCATION)?;
        let bad: std::collections::BTreeSet<String> = PERSONAL_FIELDS.find_iter(&text).map(|m| m.as_str().to_string()).collect();
        if !bad.is_empty() {
            return Err(format!("CV rules broken in {}: {bad:?}", path.display()));
        }
        let report = json!({
            "headline": headline, "summary": summary, "copy_from": source, "closest_role": sel.role.id,
            "projects": kept.iter().map(|p| p.title.clone()).collect::<Vec<_>>(), "skills": sel.skills,
            "job_terms": sel.terms, "covered": sel.covered, "gaps": sel.gaps,
        });
        let pretty = {
            let mut out = Vec::new();
            let mut ser = serde_json::Serializer::with_formatter(&mut out, serde_json::ser::PrettyFormatter::with_indent(b" "));
            serde::Serialize::serialize(&report, &mut ser).map_err(|e| e.to_string())?;
            String::from_utf8(out).map_err(|e| e.to_string())?
        };
        std::fs::write(folder.join("report.json"), pretty).map_err(|e| e.to_string())?;
        Ok((path, report.as_object().cloned().unwrap_or_default()))
    }

    /// Builds the CV for an applymail draft and attaches it (PATCH cv_path). Never fails: a failed
    /// tailoring leaves the draft's own CV in place. Returns a short note for the log.
    pub fn for_draft(&self, applymail: &str, token: &str, draft_id: &str, extra_text: &str, title: Option<&str>) -> String {
        let client = reqwest::blocking::Client::new();
        let run = || -> Result<String, String> {
            let d: Value = client
                .get(format!("{applymail}/drafts/{draft_id}"))
                .header("X-Api-Token", token)
                .timeout(Duration::from_secs(30))
                .send()
                .and_then(|r| r.json())
                .map_err(|e| format!("RequestException: {}", first_chars(&e.to_string(), 80)))?;
            let job = d.get("job").filter(|j| j.is_object()).cloned().unwrap_or(json!({}));
            let s = |v: Option<&Value>| v.and_then(Value::as_str).unwrap_or_default().to_string();
            let role = Some(s(job.get("role"))).filter(|r| !r.is_empty()).or(title.map(String::from)).unwrap_or_default();
            let list = |k: &str| job.get(k).and_then(Value::as_array).map_or(String::new(), |a| {
                a.iter().map(|x| x.as_str().unwrap_or_default()).collect::<Vec<_>>().join(" ")
            });
            // extra_text first: it starts with the company research the summary writer must see
            let parts = [extra_text.to_string(), s(d.get("post_text")), s(job.get("summary")), list("skills"), list("requirements")];
            let text = parts.iter().filter(|x| !x.is_empty()).cloned().collect::<Vec<_>>().join("\n");
            let (path, rep) = self.tailor(&role, &text, Some(&format!("{draft_id}-{role}")))?;
            let covered: Vec<String> =
                rep["covered"].as_array().into_iter().flatten().take(6).filter_map(|x| x.as_str().map(String::from)).collect();
            let covered = if covered.is_empty() { "general".to_string() } else { covered.join(", ") };
            let reason = format!("built for this job ({}; covers {covered})", rep["closest_role"].as_str().unwrap_or_default());
            let r = client
                .patch(format!("{applymail}/drafts/{draft_id}"))
                .header("X-Api-Token", token)
                .json(&json!({"cv_path": path.to_string_lossy(), "cv_reason": reason}))
                .timeout(Duration::from_secs(30))
                .send()
                .map_err(|e| format!("RequestException: {}", first_chars(&e.to_string(), 80)))?;
            if !r.status().is_success() {
                let code = r.status().as_u16();
                return Ok(format!("CV kept ({code} {})", first_chars(&r.text().unwrap_or_default(), 80)));
            }
            let gaps: Vec<&str> = rep["gaps"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            Ok(if gaps.is_empty() { "CV tailored".into() } else { format!("CV tailored; gaps {}", gaps.join(", ")) })
        };
        run().unwrap_or_else(|e| format!("CV kept ({e})"))
    }
}

/// The selection as JSON, for parity checks against the Python builder.
pub fn selection_json(sel: &Selection) -> String {
    py_json(&json!({
        "role": sel.role.id, "projects": sel.projects.iter().map(|p| p.title.clone()).collect::<Vec<_>>(),
        "skills": sel.skills, "terms": sel.terms, "covered": sel.covered, "gaps": sel.gaps,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_word_matching() {
        assert!(has("React", "react, node"));
        assert!(!has("react", "reactive"));
        assert!(!has("net", "asp.net"));
        assert!(has(".net", "c# and .net"));
        assert_eq!(count_bounded("api", "api apis api."), 2);
        assert_eq!(job_terms("Go developer, go live soon. Go to market. Python, python."), ["Python", "Go"]);
        assert_eq!(key("Senior AI / ML Engineer!!"), "senior-ai-ml-engineer");
        assert_eq!(key(""), "job");
    }

    #[test]
    fn experience_drops_unused_roles() {
        let titles: Vec<String> = experience_for("python backend").into_iter().map(|e| e.0).collect();
        assert_eq!(titles.len(), 4);
        assert!(experience_for("PHP and SAP")[3].2.starts_with("PHP/Yii2"));
    }
}
