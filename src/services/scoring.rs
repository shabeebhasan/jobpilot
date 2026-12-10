//! Local, versioned job ranking. No model API calls; unknown facts get a neutral third of the points.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::{
    config::{EMBED_CHARS, SCORE_VERSION},
    models::{Criterion, Grade, JobFacts, Project, Score, facts::show},
    services::{
        catalog,
        patterns::SKILLS_PROFILE,
        semantic::{Embedder, dot, similarity_to},
    },
    support::{fmt_g, round1, take_chars},
};

pub const WEIGHTS: [(&str, u32); 7] = [
    ("Skills", 30),
    ("Proof", 20),
    ("Budget", 15),
    ("Competition", 15),
    ("Client", 10),
    ("Clarity", 5),
    ("Level", 5),
];

fn re(p: &str) -> Regex {
    Regex::new(p).expect("valid pattern")
}

static SKILLS: LazyLock<Vec<(&str, Regex)>> = LazyLock::new(|| {
    [
        ("Python", r"\b(python|fastapi|django|flask)\b"),
        (
            "Go",
            r"\b(golang|go (?:backend|developer|engineer|api|microservices?)|gin|echo framework)\b",
        ),
        (
            "AI agents / RAG",
            r"\b(llm|rag|openai|chatbot|langchain|ai agents?|agentic)\b",
        ),
        ("Generative images", r"\b(stable diffusion|comfyui|lora|virtual try.on)\b"),
        ("Web frontend", r"\b(react|next\.?js|typescript)\b"),
        ("Node backend", r"\b(node\.?js|express\.?js|nestjs|mern)\b"),
        ("Data stores", r"\b(postgres(?:ql)?|supabase|redis|mongodb|dynamodb)\b"),
        ("Mobile", r"\b(react native|ios|android|swift|kotlin)\b"),
        ("PHP", r"\b(laravel|php|yii)\b"),
        ("Cloud", r"\b(aws|docker|lambda|devops|gcp)\b"),
        (
            "Integrations",
            r"\b(stripe|hubspot|zoho|mailerlite|api integration|webhooks?)\b",
        ),
        ("Documents", r"\b(ocr|document ai|google vision|document extraction)\b"),
        ("Video", r"\b(ffmpeg|mediacodec|video processing|video compression)\b"),
        ("ML / data", r"\b(machine learning|pandas|scikit.learn|data science|etl)\b"),
        (
            "Product builds",
            r"\b(saas|web app(?:lication)?|full.?stack|mvp|chatbot|automation|ai (?:assistant|integration|tool)s?)\b",
        ),
    ]
    .into_iter()
    .map(|(n, p)| (n, re(&format!("(?i){p}"))))
    .collect()
});

/// Work that is not coding, even when the post mentions an app or a stack.
static NON_CODING: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?i)\b(wire ?frames?|requirement specifications?|mock-?ups?|figma design|logo|branding|",
        r"data entry|virtual assistant|research paper|thesis|study design|biostatistic|econometric|",
        r"annotat|audio transcri|transcri(?:ption|ber)s? (?:job|work|service)|voice ?over|copywrit|content writ|manual test(?:er|ing)? only|consultation call)"
    ))
});
static DEV_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)\b(develop|build|implement|integrat|code|coding|engineer|program|deploy|fix|debug|automat|api)\w*")
});
/// Theme and site-builder work is not his core, even when PHP is mentioned.
static CMS_ONLY: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)\b(joomla|wordpress|wix|squarespace|webflow|drupal|shopify theme|elementor|divi|jotform|airtable|zapier|glide|softr|bubble\.io)\b",
    )
});
static LEVEL: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\b(expert|intermediate|entry)\b"));

// Contact details in a post are shown only as a warning, never used to contact a client off Upwork.
const TLD: &str = r"(?:com|net|org|io|co|ai|dev|app|us|uk|ca|au|de|me|info|biz)";
static PLAIN_EMAIL: LazyLock<Regex> =
    LazyLock::new(|| re(&format!(r"(?i)[a-z0-9][a-z0-9._%+-]*@[a-z0-9-]+(?:\.[a-z0-9-]+)*\.{TLD}\b")));
static SPELLED_EMAIL: LazyLock<Regex> = LazyLock::new(|| {
    re(&format!(
        r"(?i)\b[a-z0-9][a-z0-9._-]*\s*(?:\[at\]|\(at\)|\s+at\s+)\s*[a-z0-9-]+\s*(?:\[dot\]|\(dot\)|\s+dot\s+)\s*{TLD}\b"
    ))
});
static PLACEHOLDER: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)@(?:domain|example|email|yourdomain|yourcompany|company|test|mail)\.(?:com|net|org)$"));
static AT: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\s*(?:\[at\]|\(at\)|\s+at\s+)\s*"));
static DOT: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\s*(?:\[dot\]|\(dot\)|\s+dot\s+)\s*"));

/// Matches of `PLAIN_EMAIL` that do not start right after a word character, `.` or `@`
/// (Python's `(?<![\w.@])`, which the regex crate has no lookbehind for).
fn plain_emails(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(m) = PLAIN_EMAIL.find_at(text, at) {
        let before = text[..m.start()].chars().next_back();
        if before.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '.' || c == '@') {
            at = m.start() + text[m.start()..].chars().next().map_or(1, char::len_utf8);
        } else {
            out.push(m.as_str());
            at = m.end();
        }
    }
    out
}

/// Email addresses written in the post, plain or spelled out. Placeholders do not count.
pub fn emails_in(text: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let spelled: Vec<&str> = SPELLED_EMAIL.find_iter(text).map(|m| m.as_str()).collect();
    for raw in plain_emails(text).into_iter().chain(spelled) {
        let clean = DOT
            .replace_all(&AT.replace_all(raw, "@"), ".")
            .replace(' ', "")
            .to_lowercase();
        if !PLACEHOLDER.is_match(&clean) && !found.contains(&clean) {
            found.push(clean);
        }
    }
    found
}

/// Meaning match against his profile and against each catalog entry.
pub struct Semantic<'a> {
    pub embedder: &'a dyn Embedder,
    /// Unit vectors of the catalog entries.
    pub catalog: Vec<Vec<f32>>,
}

impl<'a> Semantic<'a> {
    pub fn new(embedder: &'a dyn Embedder, catalog_text: Option<&str>) -> Self {
        let texts: Vec<String> = catalog_text
            .map(|t| catalog::entries(t).iter().map(|(_, e)| catalog::embedding_text(e)).collect())
            .unwrap_or_default();
        let catalog = if texts.is_empty() {
            Vec::new()
        } else {
            embedder.embed(&texts)
        };
        Self { embedder, catalog }
    }

    /// (profile similarity, best catalog similarity).
    pub fn fit(&self, text: &str) -> (f64, Option<f64>) {
        let t = take_chars(text, EMBED_CHARS);
        let prof = similarity_to(self.embedder, SKILLS_PROFILE, std::slice::from_ref(&t))[0] as f64;
        let q = &self.embedder.embed(std::slice::from_ref(&t))[0];
        let cat = self
            .catalog
            .iter()
            .map(|v| dot(v, q) as f64)
            .fold(None, |m: Option<f64>, s| Some(m.map_or(s, |m| m.max(s))));
        (prof, cat)
    }
}

fn scale(value: Option<f64>, low: f64, high: f64, points: f64) -> f64 {
    value.map_or(0.0, |v| ((v - low) / (high - low) * points).clamp(0.0, points))
}

#[derive(Default)]
struct Sheet {
    criteria: Vec<(&'static str, Criterion)>,
    unknown: Vec<String>,
    concerns: Vec<String>,
}

impl Sheet {
    fn add(&mut self, name: &'static str, points: f64, reason: String, missing: bool) {
        let max = WEIGHTS.iter().find(|(n, _)| *n == name).expect("weight").1;
        let score = if missing {
            round1(max as f64 / 3.0)
        } else {
            round1(points.clamp(0.0, max as f64))
        };
        self.criteria.push((
            name,
            Criterion {
                score,
                max,
                reason,
                unknown: missing,
            },
        ));
        if missing {
            self.unknown.push(name.to_string());
        }
    }
}

fn first_threshold(value: f64, table: &[(f64, f64)]) -> f64 {
    table.iter().find(|(t, _)| value >= *t).map_or(0.0, |(_, p)| *p)
}

/// Scores one job. `catalog` is the catalog text (None when it cannot be read).
pub fn score_job(text: &str, facts: &JobFacts, catalog: Option<&str>, level_text: &str, semantic: Option<&Semantic>) -> Score {
    let mut s = Sheet::default();
    let matched: Vec<&str> = SKILLS.iter().filter(|(_, p)| p.is_match(text)).map(|(n, _)| *n).collect();
    let title = text.split('\n').next().unwrap_or_default();
    let title_match = SKILLS.iter().any(|(_, p)| p.is_match(title));
    let (prof, cat) = semantic.map_or((None, None), |sm| {
        let (p, c) = sm.fit(text);
        (Some(p), c)
    });

    // Skills: keywords 20, meaning 10 (0.30 = unrelated work, 0.60 = his core work)
    let keyword: f64 = (([0.0_f64, 11.0, 15.0, 18.0, 20.0][matched.len().min(4)])
        + if title_match && !matched.is_empty() { 2.0 } else { 0.0 })
    .min(20.0);
    let mut skills = match prof {
        None => keyword * 1.5,
        Some(p) => keyword + scale(Some(p), 0.30, 0.60, 10.0),
    };
    let non_coding = NON_CODING.is_match(text) && !DEV_WORDS.is_match(title);
    let cms = CMS_ONLY.is_match(title);
    if cms {
        skills *= 0.6;
        s.concerns
            .push("CMS / site-builder job: check it is real development work".into());
    }
    if non_coding {
        skills *= 0.5;
        s.concerns
            .push("Looks like non-coding work (design, research, data entry)".into());
    }
    let mut why = format!(
        "{}{}",
        if title_match { "Direct title match: " } else { "" },
        matched.join(", ")
    );
    if why.is_empty() {
        why = "No supported skill keywords found".into();
    }
    if let Some(p) = prof {
        why += &format!("; meaning match {p:.2}");
    }
    s.add("Skills", skills, why, false);

    // Proof: a past project with the same tags, and how close the closest one is in meaning
    let projects = catalog.map(|c| catalog::matching_projects(text, c));
    match &projects {
        None => s.add("Proof", 0.0, "Catalog unavailable; unknown".into(), true),
        Some(p) => {
            let count = p.first().map_or(0, |x| x.matches.len()).min(3);
            let mut proof = match cat {
                None => [0.0, 10.0, 16.0, 20.0][count],
                Some(c) => [0.0, 6.0, 9.0, 10.0][count] + scale(Some(c), 0.38, 0.58, 10.0),
            };
            if non_coding {
                proof *= 0.5;
            }
            if cms {
                proof *= 0.6;
            }
            let mut why = p.first().map_or_else(
                || "No direct catalog tag match".to_string(),
                |x| format!("{}: {}", x.id, x.title),
            );
            if let Some(c) = cat {
                why += &format!("; closest past work {c:.2}");
            }
            s.add("Proof", proof, why, false);
        }
    }

    // Budget
    let (rate, fixed) = (facts.number("hourly_max"), facts.number("fixed_budget"));
    if !facts.str_eq("currency", "USD") {
        s.add("Budget", 0.0, "USD budget unavailable; unknown".into(), true);
    } else if let (true, Some(r)) = (facts.str_eq("budget_type", "hourly"), rate.as_ref().map(|r| r.v)) {
        s.add(
            "Budget",
            first_threshold(r, &[(30.0, 15.0), (25.0, 12.0), (20.0, 9.0), (15.0, 6.0), (0.01, 3.0)]),
            format!("Posted upper rate ${}/hr; target $30/hr", fmt_g(r)),
            false,
        );
    } else if let (true, Some(f)) = (facts.str_eq("budget_type", "fixed"), fixed.as_ref().map(|f| f.v)) {
        s.add(
            "Budget",
            first_threshold(
                f,
                &[
                    (3000.0, 15.0),
                    (1000.0, 12.0),
                    (500.0, 10.0),
                    (100.0, 7.0),
                    (50.0, 5.0),
                    (0.01, 2.0),
                ],
            ),
            format!("${} fixed; amount proxy only, effort not estimated", fmt_g(f)),
            false,
        );
        s.concerns.push("Fixed budget needs a scope check".into());
    } else {
        s.add("Budget", 0.0, "Budget unavailable; unknown".into(), true);
    }

    // Competition
    let (proposals, interviews, invites) = (
        facts.number("proposals_max"),
        facts.number("interviews"),
        facts.number("invites"),
    );
    let base = proposals.as_ref().map_or(5.0, |p| {
        [(5.0, 10.0), (10.0, 8.0), (20.0, 6.0), (50.0, 3.0)]
            .iter()
            .find(|(m, _)| p.v <= *m)
            .map_or(0.0, |(_, pt)| *pt)
    });
    let interview_points = interviews.as_ref().map_or(1.5, |i| {
        if i.v == 0.0 {
            3.0
        } else if i.v == 1.0 {
            1.0
        } else {
            0.0
        }
    });
    let invite_points = invites.as_ref().map_or(1.0, |i| {
        if i.v <= 3.0 {
            2.0
        } else if i.v <= 10.0 {
            1.0
        } else {
            0.0
        }
    });
    let absent: Vec<&str> = [("proposals", &proposals), ("interviews", &interviews), ("invites", &invites)]
        .iter()
        .filter(|(_, v)| v.is_none())
        .map(|(n, _)| *n)
        .collect();
    let mut why = format!(
        "Proposals upper bound {}; interviews {}; invites {}",
        show(&proposals),
        show(&interviews),
        show(&invites)
    );
    if !absent.is_empty() {
        why += &format!("; unknown components: {}", absent.join(", "));
    }
    s.add("Competition", base + interview_points + invite_points, why, absent.len() == 3);
    if !absent.is_empty() && absent.len() < 3 {
        s.unknown.push(format!("Competition: {}", absent.join(", ")));
    }
    if proposals.as_ref().is_some_and(|p| p.v >= 20.0) {
        s.concerns.push("20+ competing proposals".into());
    }
    if let Some(i) = interviews.as_ref().filter(|i| i.v != 0.0) {
        s.concerns.push(format!("{} interview(s) already underway", fmt_g(i.v)));
    }

    // Client
    let (rating, spend, contracts) = (
        facts.number("client_rating"),
        facts.number("client_spend"),
        facts.number("client_contracts"),
    );
    let hire = facts.number("hire_rate").filter(|h| h.v <= 1.0);
    let verified = facts.raw("payment_verified").and_then(Value::as_bool);
    if contracts.as_ref().is_some_and(|c| c.v == 0.0) {
        s.add("Client", 5.0, "New client: neutral 5/10, not rejected".into(), false);
        s.concerns.push("New client; no hiring history".into());
    } else {
        let mut points = match verified {
            None => 1.0,
            Some(true) => 2.0,
            Some(false) => 0.0,
        };
        points += rating
            .as_ref()
            .map_or(1.5, |r| first_threshold(r.v, &[(4.8, 3.0), (4.5, 2.0), (4.0, 1.0)]));
        points += hire
            .as_ref()
            .map_or(1.5, |h| first_threshold(h.v, &[(0.7, 3.0), (0.5, 2.0), (0.25, 1.0)]));
        points += spend
            .as_ref()
            .map_or(1.0, |sp| first_threshold(sp.v, &[(1000.0, 2.0), (100.0, 1.0)]));
        let missing: Vec<&str> = [
            ("rating", rating.is_none()),
            ("spend", spend.is_none()),
            ("hire rate", hire.is_none()),
            ("payment verification", verified.is_none()),
        ]
        .iter()
        .filter(|(_, m)| *m)
        .map(|(n, _)| *n)
        .collect();
        let mut why = format!(
            "Rating {}; spend {}; hire rate {}; payment verified {}",
            show(&rating),
            show(&spend),
            show(&hire),
            facts.repr("payment_verified")
        );
        if !missing.is_empty() {
            why += &format!("; unknown: {}", missing.join(", "));
        }
        s.add("Client", points, why, missing.len() == 4);
        if !missing.is_empty() && missing.len() < 4 {
            s.unknown.push(format!("Client: {}", missing.join(", ")));
        }
        if spend.as_ref().is_some_and(|sp| sp.v < 1000.0) {
            s.concerns.push("Limited client spending history".into());
        }
    }
    if verified == Some(false) {
        s.concerns.push("Payment method unverified".into());
    }

    // Clarity: only snippets that really appear in the post count
    let (mut clarity, mut clarity_unknown) = (0.0, Vec::new());
    let low = text.to_lowercase();
    for (field, weight) in [("deliverables", 2.0), ("constraints", 2.0), ("acceptance_criteria", 1.0)] {
        match facts.raw(field) {
            Some(Value::Array(items)) => {
                if items.iter().any(|i| {
                    i.as_str()
                        .is_some_and(|s| s.trim().chars().count() >= 8 && low.contains(&s.to_lowercase()))
                }) {
                    clarity += weight;
                }
            }
            _ => {
                clarity += weight / 2.0;
                clarity_unknown.push(field);
            }
        }
    }
    s.add(
        "Clarity",
        clarity,
        "Verbatim evidence for deliverables / constraints / acceptance checks".into(),
        clarity_unknown.len() == 3,
    );
    if !clarity_unknown.is_empty() && clarity_unknown.len() < 3 {
        s.unknown.push(format!("Clarity: {}", clarity_unknown.join(", ")));
    }

    // Level
    let level = LEVEL.captures(level_text).map(|m| m[1].to_lowercase());
    let points = match level.as_deref() {
        Some("expert") => 5.0,
        Some("intermediate") => 4.0,
        Some("entry") => 1.0,
        _ => 0.0,
    };
    let why = level.as_ref().map_or_else(
        || "Experience level unknown".to_string(),
        |l| format!("Experience level: {l}"),
    );
    s.add("Level", points, why, level.is_none());
    if level.as_deref() == Some("entry") {
        s.concerns.push("Entry-level job: usually low budget".into());
    }

    let mut total = round1(s.criteria.iter().map(|(_, c)| c.score).sum());

    // A tiny budget, an email in the post, a crowded post or a client who rarely hires caps the grade.
    let hourly = facts.str_eq("budget_type", "hourly");
    let fixed_type = facts.str_eq("budget_type", "fixed");
    let fv = fixed.as_ref().map(|f| f.v);
    let rv = rate.as_ref().map(|r| r.v);
    let mut cap: Option<(f64, String)> = None;
    if (fixed_type && fv.is_some_and(|f| f <= 20.0)) || (hourly && rv.is_some_and(|r| r <= 8.0)) {
        cap = Some((
            54.9,
            "Budget looks like a placeholder ($20 or less): capped at C, ask the real budget".into(),
        ));
    } else if (fixed_type && fv.is_some_and(|f| f < 100.0)) || (hourly && rv.is_some_and(|r| r < 15.0)) {
        cap = Some((64.9, "Small budget: capped at C".into()));
    }
    let emails = emails_in(text);
    if !emails.is_empty() && cap.as_ref().is_none_or(|(c, _)| *c > 54.9) {
        cap = Some((
            54.9,
            "Email address in the post: often a scam or an off-Upwork lure, capped at C".into(),
        ));
    }
    if cap.is_none() {
        if let Some(p) = proposals.as_ref().filter(|p| p.v > 15.0) {
            cap = Some((
                54.9,
                format!("{} proposals already: most are never opened, capped at C", fmt_g(p.v)),
            ));
        } else if let (Some(h), true) = (
            hire.as_ref().filter(|h| h.v < 0.5),
            contracts.as_ref().is_some_and(|c| c.v != 0.0),
        ) {
            cap = Some((54.9, format!("Client hires from {:.0}% of posts: capped at C", h.v * 100.0)));
        }
    }
    match cap {
        Some((c, why)) if total > c => {
            // stay under the cap but keep the order: a strong crowded job still ranks above a weak one
            total = round1(c.min(c - 10.0 + total / 10.0));
            s.concerns.push(why);
        }
        _ if !emails.is_empty() => s
            .concerns
            .push("Email address in the post: often a scam or an off-Upwork lure".into()),
        _ => {}
    }

    let strongest = s
        .criteria
        .iter()
        .map(|(_, c)| if c.unknown { -1.0 } else { c.score / c.max as f64 })
        .enumerate()
        .fold((0, f64::NEG_INFINITY), |best, (i, v)| if v > best.1 { (i, v) } else { best })
        .0;
    let projects: Vec<Project> = projects.unwrap_or_default();
    if projects.is_empty() {
        s.concerns.push("Exact portfolio proof needs checking".into());
    }
    Score {
        version: SCORE_VERSION,
        total,
        grade: Grade::from_total(total),
        strong_point: s.criteria[strongest].1.reason.clone(),
        criteria: s.criteria,
        unknown: s.unknown,
        concerns: s.concerns,
        projects: projects.into_iter().take(2).collect(),
        emails,
        method: "Local keyword/catalog ranking; not a probability of winning",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const TEXT: &str = "Django React Supabase SaaS dashboard. Deliver an admin dashboard. Use Django and React. Tests must pass.";

    fn facts() -> JobFacts {
        JobFacts(
            serde_json::from_value(json!({"budget_type": "hourly", "currency": "USD", "hourly_max": 40,
                "proposals_max": 5, "interviews": 0, "invites": 0, "client_rating": 4.9,
                "client_spend": 5000, "client_contracts": 12, "hire_rate": 0.8,
                "payment_verified": true, "age_minutes": 3,
                "deliverables": ["Deliver an admin dashboard."], "constraints": ["Use Django and React."],
                "acceptance_criteria": ["Tests must pass."]}))
            .unwrap(),
        )
    }

    fn with(pairs: Value) -> JobFacts {
        let mut f = facts();
        for (k, v) in pairs.as_object().unwrap() {
            f.set(k, v.clone());
        }
        f
    }

    fn score(text: &str, f: &JobFacts) -> Score {
        score_job(
            text,
            f,
            Some("A1. SaaS dashboard\nfits: django, react, supabase, saas\n"),
            "",
            None,
        )
    }

    #[test]
    fn weights_total_and_breakdown() {
        assert_eq!(WEIGHTS.iter().map(|(_, w)| w).sum::<u32>(), 100);
        let r = score(TEXT, &facts());
        assert_eq!(r.total, round1(r.criteria.iter().map(|(_, c)| c.score).sum()));
        assert_eq!(r.grade, Grade::A);
        assert!(r.criteria.iter().all(|(_, c)| 0.0 <= c.score && c.score <= c.max as f64));
    }

    #[test]
    fn new_client_still_qualifies() {
        let r = score(
            TEXT,
            &with(json!({"client_contracts": 0, "client_spend": 0, "client_rating": null, "hire_rate": null})),
        );
        assert_eq!(r.criterion("Client").score, 5.0);
        assert!(r.total >= 65.0);
    }

    #[test]
    fn crowded_post_capped_at_c() {
        let r = score(TEXT, &with(json!({"proposals_max": 50, "interviews": 1})));
        assert!(r.total <= 54.9);
        assert!(r.concerns.contains(&"20+ competing proposals".to_string()));
    }

    #[test]
    fn capped_jobs_keep_their_order() {
        let strong = score(TEXT, &with(json!({"proposals_max": 51})));
        let weak = score(
            TEXT,
            &with(json!({"proposals_max": 51, "hourly_max": 16, "client_rating": 4.1, "deliverables": [], "constraints": []})),
        );
        assert!(strong.total <= 54.9);
        assert!(strong.total > weak.total);
        assert_eq!(strong.grade, Grade::C);
    }

    #[test]
    fn email_in_post_is_flagged_and_capped() {
        assert_eq!(emails_in("Send CV to Jobs.Team@Acme.io today"), ["jobs.team@acme.io"]);
        assert_eq!(emails_in("reach me: john [at] gmail [dot] com"), ["john@gmail.com"]);
        assert_eq!(emails_in("write to sara at outlook dot com"), ["sara@outlook.com"]);
        assert!(emails_in("Meet at home. Build a React app.").is_empty());
        assert!(emails_in("info@domain.com").is_empty());
        let r = score(&format!("{TEXT} Email your resume to hr@acme-jobs.com"), &facts());
        assert!(r.total <= 54.9);
        assert_eq!(r.emails, ["hr@acme-jobs.com"]);
        assert!(score(TEXT, &facts()).emails.is_empty());
    }

    #[test]
    fn low_hire_rate_capped_at_c() {
        assert!(score(TEXT, &with(json!({"hire_rate": 0.3, "client_contracts": 8}))).total <= 54.9);
    }

    #[test]
    fn unknown_is_neutral_and_labelled() {
        let r = score(TEXT, &JobFacts::default());
        for name in ["Budget", "Competition", "Client", "Clarity", "Level"] {
            let c = r.criterion(name);
            assert!(c.unknown, "{name}");
            assert_eq!(c.score, round1(c.max as f64 / 3.0));
        }
        let a = score(TEXT, &with(json!({"client_spend": 0}))).criterion("Client").score;
        let b = score(TEXT, &with(json!({"client_spend": null}))).criterion("Client").score;
        assert_ne!(a, b);
    }

    #[test]
    fn no_fabricated_clarity_evidence() {
        let r = score(
            TEXT,
            &with(json!({"deliverables": ["Fabricated delivery"], "constraints": [], "acceptance_criteria": []})),
        );
        assert_eq!(r.criterion("Clarity").score, 0.0);
    }
}
