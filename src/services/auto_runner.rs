//! Apply to new jobs on the Jobs Board, one at a time (was `auto_runner.py`, 24 Oct 2026).
//!
//! Form jobs: find the posting on the company's own Greenhouse / Lever / Ashby board, then run the
//! form filler with --submit (answers from his profile, skips jobs he is not eligible for, never
//! solves captchas). Email jobs: send the applymail draft. Every outcome goes to
//! `state/auto-runner.jsonl` for the reviewer.
//!
//! Never: Pakistani companies, Upwork, Fiverr, LinkedIn job pages. At most PER_RUN per run.

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    process::{Command, Stdio},
    sync::{LazyLock, Mutex},
    time::Duration,
};

use regex::Regex;
use serde_json::{Map, Value, json};

use crate::{
    services::{
        company_brief::{self, Researcher},
        founders::{append_row, rows_of, s},
        web::Http,
    },
    support::{drop_tags, first_chars, py_str, sequence_ratio, squeeze},
};

pub const BOARD: &str = "http://127.0.0.1:8097";
pub const PER_RUN: usize = 12;
pub const OPEN: usize = 3;
pub const EMAILS_PER_DAY: usize = 5;

pub static BAD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)pakistan|karachi|lahore|islamabad|\.pk\b|upwork|fiverr|linkedin\.com/jobs").unwrap());
pub static OFF_PROFILE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)marketer|marketing|android|c\+\+|\bios engineer|french|german|spanish|accounting|\bsales\b|\bgtm\b|segment lead|data entry|recruiter|designer|legal|nurse|teacher|working student|intern\b|apprentice|ai trainer|talent network|contributor network|beta tester|lao\b|latvian|kyrgyz|dutch|italian|portuguese|polish|japanese|korean|chinese|turkish").unwrap()
});
static BAD_TO: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(privacy|dpo|gdpr|legal|security|abuse|press|media|billing|support|help|noreply|no-reply|donotreply|from|test|example|[\w.+-]*accommodat[\w.+-]*|accessibility|ada|eeo)@|\.(gov|mil)(\.\w+)?$|@(example\.com|eeoc\.gov)$|faryalzhr17@").unwrap()
});
static ROLE_OK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(engineer|developer|programmer)\b").unwrap());
static STACK_OK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(full[- ]?stack|back[- ]?end|front[- ]?end|software|python|django|fastapi|react|next\.?js|node|typescript|javascript|laravel|php|ai|llm|ml|machine learning|genai|agent\w*|rag|mobile|react native|expo|product|integrations?|api|platform|healthcare|health|voice|applied)\b").unwrap()
});
// Python had `java\b(?!script)`: after `\b` the next character is never a letter, so the lookahead
// never fired.
static ROLE_BAD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(account executive|sales|specialist|scientist|research|annotat\w*|training|trainer|evaluat\w*|tutor|devops|sre|site reliability|security|offensive|data engineer|analytics|bi\b|architect|manager|director|head of|lead bioinformatics|qa\b|test engineer|support|java\b|\.net|c#|golang|go engineer|rust|scala|salesforce|sap|embedded|firmware|hardware|network|infrastructure|gpu|compute|national|citizen|deutsch|german|value engineer|consultant|data platform|quality engineering|ranking|recommendation|ads|multilingual)\b").unwrap()
});
static REGION_BAD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\((?:usa?|u\.s\.|uk|emea|eu|europe|canada|latam|brazil|mexico|india|germany|spain|france|australia|na|north america|americas)\)|\b(latam|brazil|mexico|españa|remoto|us only|usa only|uk only|eu only|europe only|canada only|us/canada|na/latam)\b|[-–] (?:canada|uk|usa|us|europe|emea)\b|[,-] (?:al|ca|ny|tx|chicago)\b").unwrap()
});
pub static REGION_OK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)anywhere|worldwide|global|asia|apac|pakistan|timezone[- ]flexible").unwrap());
static ELSEWHERE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?i)(?:must|need to|required to) (?:be )?(?:located|based|reside|live){S}+in{S}+(?:the{S}+)?(?:uk|united kingdom|eu|europe|european union|canada|germany|latam|latin america|brazil|india|spain|france|australia|cet|est|pst)|right to work in (?:the{S}+)?(?:uk|eu|europe|canada|germany)|\b(?:uk|eu|canada|german|saudi){S}+(?:nationals?|residents?|citizens?) only",
        S = crate::support::PY_SPACE
    ))
    .unwrap()
});
/// Postings that only hire inside the US. Python used `(?!\w)` after the country; here that spot
/// consumes one character (`la1`/`la2`), which is cut off the reported text again.
static US_ONLY: LazyLock<Regex> = LazyLock::new(|| {
    let s = crate::support::PY_SPACE;
    let us = format!(r"(?:the{s}+)?(?:us|u\.s\.|usa|u\.s\.a\.|united states)");
    Regex::new(&format!(
        r"(?i)\b{us}{s}+citizen|\bcitizens?{s}+of{s}+{us}(?:(?P<la1>\W)|$)|\bus{s}+persons?\b|security{s}+clearance|public{s}+trust|green{s}+card|\b(?:reside|live|located|based|be){s}+(?:with)?in{s}+{us}(?:(?P<la2>\W)|$)|\b{us}[- ]based{s}+(?:only|candidates|applicants)|remote{s}*\({s}*{us}{s}*\)|\b{us}[- ]only\b|\bopen{s}+(?:only{s}+)?to{s}+{us}{s}+residents|authori[sz]ed{s}+to{s}+work{s}+in{s}+{us}|\bw-?2{s}+only|performed{s}+within{s}+{us}"
    ))
    .unwrap()
});
static ATS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"https?://(?:jobs\.ashbyhq\.com|jobs\.lever\.co|(?:job-)?boards(?:\.eu)?\.greenhouse\.io)/[^\s"'<>\\]+"#).unwrap()
});
static ATS_JOB: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"https?://(?:jobs\.ashbyhq\.com|jobs\.lever\.co|(?:job-)?boards(?:\.eu)?\.greenhouse\.io)/\S+").unwrap()
});
static MAILTO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"mailto:([\w.+-]+@[\w-]+\.[\w.-]+)").unwrap());
static GH_JID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"gh_jid=(\d+)").unwrap());

/// "" when the title is one of his roles, else the reason it is not.
pub fn role_fit(title: &str) -> String {
    if let Some(m) = ROLE_BAD.find(title) {
        return format!("role not his ({})", m.as_str());
    }
    if !(ROLE_OK.is_match(title) && STACK_OK.is_match(title)) {
        return "not an engineering role in his stack".into();
    }
    if let Some(m) = REGION_BAD.find(title)
        && !REGION_OK.is_match(title)
    {
        return format!("region-locked ({})", m.as_str());
    }
    String::new()
}

/// The US-only phrase in a posting, or "".
pub fn us_only(text: &str) -> String {
    let Some(c) = US_ONLY.captures(text) else { return String::new() };
    let all = c.get(0).unwrap().as_str();
    let extra = c.name("la1").or_else(|| c.name("la2")).map_or(0, |m| m.as_str().len());
    all[..all.len() - extra].to_string()
}

pub fn elsewhere(page: &str) -> Option<String> {
    ELSEWHERE.find(page).map(|m| m.as_str().to_string())
}

pub fn norm(s: &str) -> String {
    s.to_lowercase().chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit()).collect()
}

/// 'Role · Company (City)' or 'Company: Role' -> (role, company).
pub fn split_title(t: &str) -> (Option<String>, Option<String>) {
    static PAREN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)[\s\x1c-\x1f]*\(.*").unwrap());
    let t = t.replace("&amp;", "&");
    if let Some((role, rest)) = t.split_once(" · ") {
        return (Some(role.trim().into()), Some(PAREN.replace(rest, "").trim().into()));
    }
    if let Some((comp, role)) = t.split_once(": ") {
        return (Some(role.trim().into()), Some(comp.trim().into()));
    }
    (None, None)
}

/// Board names a company is likely to use: 'Acme AI, Inc.' -> acmeai, acme, acme-ai.
pub fn slugs(comp: &str) -> Vec<String> {
    static SUFFIX: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\b(inc|llc|ltd|gmbh|corp|co|technologies|labs?|hq)\b\.?").unwrap());
    static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[a-z0-9]+").unwrap());
    let c = SUFFIX.replace_all(&comp.to_lowercase(), "").into_owned();
    let words: Vec<&str> = WORD.find_iter(&c).map(|m| m.as_str()).collect();
    let mut out = vec![norm(comp), words.concat(), words.join("-")];
    out.extend(words.first().map(|w| w.to_string()));
    let mut seen = Vec::new();
    for x in out {
        if !x.is_empty() && !seen.contains(&x) {
            seen.push(x);
        }
    }
    seen
}

pub fn clean_role(t: &str) -> String {
    static NOISE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\(.*?\)|\[.*?\]|-[\s\x1c-\x1f]*remote.*$").unwrap());
    norm(&NOISE.replace_all(t, ""))
}

/// The posting key: one application per company + role.
pub fn job_key(title: &str) -> String {
    let (r, c) = split_title(title);
    norm(&format!("{} {}", r.unwrap_or_default(), c.unwrap_or_default()))
}

/// The side effects of a run, real or fake.
pub trait Runner {
    /// GET as JSON when the request was ok, else None.
    fn get_json(&self, url: &str) -> Option<Value>;
    /// The page as text (tags out, spaces squeezed), "" when it did not open.
    fn page_text(&self, url: &str) -> String;
    /// (ATS form link, apply email) found on an aggregator page.
    fn page_links(&self, url: &str) -> (Option<String>, Option<String>);
    /// Board status and note for a job.
    fn mark(&self, id: &str, status: &str, note: &str);
    /// Send the applymail draft: "sent" or "not sent: ...".
    fn send_email(&self, id: &str) -> String;
    /// Build the CV for a draft; a short note.
    fn cv_for_draft(&self, id: &str, text: &str, title: &str) -> String;
    /// Run the form filler; its RESULT/SKIP line.
    fn run_form(&self, id: &str, url: &str, brief: &str) -> String;
    fn jobs(&self) -> Result<Vec<Map<String, Value>>, String>;
}

pub struct AutoRunner<'a> {
    pub log: PathBuf,
    pub runner: &'a dyn Runner,
    /// None in a dry run: no model calls, no cache writes
    pub researcher: Option<&'a Researcher<'a>>,
    boards: Mutex<HashMap<String, Vec<(String, String)>>>,
}

impl<'a> AutoRunner<'a> {
    pub fn new(log: PathBuf, runner: &'a dyn Runner, researcher: Option<&'a Researcher<'a>>) -> Self {
        Self { log, runner, researcher, boards: Mutex::default() }
    }

    fn board_jobs(&self, comp: &str) -> Vec<(String, String)> {
        let key = norm(comp);
        if let Some(v) = self.boards.lock().unwrap().get(&key) {
            return v.clone();
        }
        let mut out = Vec::new();
        for s in slugs(comp) {
            if let Some(a) = self.runner.get_json(&format!("https://api.ashbyhq.com/posting-api/job-board/{s}")) {
                for x in a.get("jobs").and_then(Value::as_array).into_iter().flatten() {
                    out.push((py_str(x.get("title")), py_str(x.get("jobUrl"))));
                }
            }
            if let Some(g) = self.runner.get_json(&format!("https://boards-api.greenhouse.io/v1/boards/{s}/jobs")) {
                for x in g.get("jobs").and_then(Value::as_array).into_iter().flatten() {
                    let abs = py_str(x.get("absolute_url"));
                    let url = if abs.contains("greenhouse.io") {
                        abs
                    } else {
                        format!("https://job-boards.greenhouse.io/embed/job_app?for={s}&token={}", py_str(x.get("id")))
                    };
                    out.push((py_str(x.get("title")), url));
                }
            }
            if let Some(Value::Array(lv)) = self.runner.get_json(&format!("https://api.lever.co/v0/postings/{s}?mode=json")) {
                for x in lv {
                    out.push((py_str(x.get("text")), py_str(x.get("hostedUrl"))));
                }
            }
            if !out.is_empty() {
                break;
            }
        }
        self.boards.lock().unwrap().insert(key, out.clone());
        out
    }

    /// Greenhouse's own hosted form for a job a company's career site wraps.
    fn greenhouse_embed(&self, url: &str, comp: &str) -> Option<String> {
        let jid = GH_JID.captures(url)?[1].to_string();
        static HOST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(www|careers|jobs)\.").unwrap());
        let no_scheme = url.trim_start_matches("https://").trim_start_matches("http://");
        let host = HOST.replace(no_scheme.split('/').next().unwrap_or_default(), "").split('.').next().unwrap_or_default().to_string();
        let mut names = slugs(comp);
        names.push(host);
        names.into_iter().find_map(|s| {
            self.runner
                .get_json(&format!("https://boards-api.greenhouse.io/v1/boards/{s}/jobs/{jid}"))
                .map(|_| format!("https://job-boards.greenhouse.io/embed/job_app?for={s}&token={jid}"))
        })
    }

    pub fn form_url(&self, job: &Map<String, Value>) -> Option<String> {
        let url = s(job, "url");
        if let Some(m) = ATS_JOB.find(url) {
            return Some(m.as_str().to_string());
        }
        let (role, comp) = split_title(s(job, "title"));
        if let Some(e) = self.greenhouse_embed(url, comp.as_deref().unwrap_or_default()) {
            return Some(e);
        }
        let mut link = self.runner.page_links(url).0;
        if let Some(l) = link.clone().filter(|l| l.contains("gh_jid=")) {
            link = Some(self.greenhouse_embed(&l, comp.as_deref().unwrap_or_default()).unwrap_or(l));
        }
        if link.is_some() || comp.is_none() {
            return link;
        }
        let want = clean_role(&role.unwrap_or_default());
        let mut best = (0.0, None);
        for (t, u) in self.board_jobs(comp.as_deref().unwrap_or_default()) {
            // max() over (ratio, url) tuples: on equal ratios the larger url wins
            let r = sequence_ratio(&want, &clean_role(&t));
            if r > best.0 || (r == best.0 && best.1.as_ref().is_none_or(|b| &u > b)) {
                best = (r, Some(u));
            }
        }
        if best.0 >= 0.8 { best.1 } else { None }
    }

    fn rows(&self) -> Vec<Map<String, Value>> {
        rows_of(&self.log)
    }

    fn sent_today(&self) -> usize {
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        let at = format!("\"at\": \"{today}");
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .filter(|l| l.contains("\"outcome\": \"sent\"") && l.contains(&at))
            .count()
    }

    fn record(&self, mut row: Value) {
        row["at"] = crate::services::founders::now().into();
        let _ = append_row(&self.log, &row);
    }

    pub fn run(&self) -> Result<usize, String> {
        let jobs = self.runner.jobs()?;
        let rows = self.rows();
        let seen_ids: HashSet<String> = rows.iter().map(|r| py_str(r.get("id"))).collect();
        let mut seen_urls: HashSet<String> = rows.iter().filter_map(|r| r.get("url").and_then(Value::as_str).filter(|u| !u.is_empty()).map(String::from)).collect();
        let mut applied: HashSet<String> = jobs
            .iter()
            .filter(|j| matches!(s(j, "status"), "applied" | "emailed" | "sent"))
            .map(|j| job_key(s(j, "title")))
            .collect();
        let mut n = 0;
        for job in &jobs {
            if n >= PER_RUN {
                break;
            }
            let id = py_str(job.get("id"));
            if s(job, "status") != "new" || seen_ids.contains(&id) {
                continue;
            }
            let title_v = job.get("title").cloned().unwrap_or(Value::Null);
            let title = s(job, "title");
            let key = job_key(title);
            if !key.is_empty() && applied.contains(&key) {
                self.record(json!({"id": id, "title": title_v, "outcome": "already applied to this company and role"}));
                self.runner.mark(&id, "skipped", "Already applied (same company and role)");
                continue;
            }
            let url = s(job, "url");
            if BAD.is_match(&format!("{} {}", py_str(job.get("title")), py_str(job.get("url")))) || OFF_PROFILE.is_match(title) {
                self.record(json!({"id": id, "title": title_v, "outcome": "filtered: off-profile or excluded"}));
                continue;
            }
            let why = role_fit(title);
            if !why.is_empty() {
                self.record(json!({"id": id, "title": title_v, "outcome": format!("filtered: {why}")}));
                self.runner.mark(&id, "skipped", first_chars(&why, 200));
                continue;
            }
            let page = self.runner.page_text(url);
            if let Some(far) = elsewhere(&page)
                && !REGION_OK.is_match(&page)
            {
                self.record(json!({"id": id, "title": title_v, "outcome": format!("filtered: location ({far})")}));
                self.runner.mark(&id, "skipped", first_chars(&format!("Location: {far}"), 200));
                continue;
            }
            let hit = us_only(&format!("{} {page}", py_str(job.get("title"))));
            if !hit.is_empty() {
                self.record(json!({"id": id, "title": title_v, "outcome": format!("filtered: US only ({hit})")}));
                self.runner.mark(&id, "skipped", first_chars(&format!("US only: {hit}"), 200));
                continue;
            }
            // what the company builds and the problem this role solves; CV and form answers use it
            let comp = split_title(title).1.unwrap_or_default();
            let brief = company_brief::as_text(self.researcher.and_then(|r| r.research(&comp, &page, url, None)).as_ref());
            let to = s(job, "to").to_string();
            let to = if !to.is_empty() && BAD_TO.is_match(to.trim()) { String::new() } else { to };
            if !to.is_empty() {
                if self.sent_today() >= EMAILS_PER_DAY {
                    continue;
                }
                let cv = self.runner.cv_for_draft(&id, &format!("{brief}\n{page}"), title);
                let res = self.runner.send_email(&id);
                applied.insert(key);
                self.record(json!({"id": id, "title": title_v, "kind": "email", "to": to, "outcome": res, "cv": cv}));
                n += 1;
                continue;
            }
            let Some(form) = self.form_url(job) else {
                self.record(json!({"id": id, "title": title_v, "outcome": "no company form found"}));
                self.runner.mark(&id, "skipped", "No company form or email found");
                continue;
            };
            if seen_urls.contains(&form) {
                self.record(json!({"id": id, "title": title_v, "url": form, "outcome": "duplicate posting"}));
                self.runner.mark(&id, "skipped", "Duplicate of a posting already handled");
                continue;
            }
            seen_urls.insert(form.clone());
            let cv = self.runner.cv_for_draft(&id, &format!("{brief}\n{page}"), title);
            let res = self.runner.run_form(&id, &form, &brief);
            if res.starts_with("RESULT submitted") {
                applied.insert(key);
            }
            self.record(json!({"id": id, "title": title_v, "kind": "form", "url": form, "outcome": res, "cv": cv}));
            n += 1;
        }
        println!("{} handled {n}", chrono::Local::now().format("%F %R"));
        Ok(n)
    }
}

/// The real board, applymail, web and form filler.
pub struct LiveRunner<'a> {
    pub http: &'a dyn Http,
    pub client: reqwest::blocking::Client,
    pub applymail: String,
    pub applymail_token: String,
    pub apply_channel: String,
    pub watcher_dir: PathBuf,
    /// builds the CV for each application; None keeps the draft's own CV
    pub cv: Option<&'a crate::services::cv_tailor::Tailor<'a>>,
}

impl Runner for LiveRunner<'_> {
    fn get_json(&self, url: &str) -> Option<Value> {
        let r = self.http.get(url, Duration::from_secs(15)).ok()?;
        if r.ok() { r.json().ok() } else { None }
    }

    fn page_text(&self, url: &str) -> String {
        match self.http.get(url, Duration::from_secs(15)) {
            Ok(r) if r.ok() => squeeze(&drop_tags(&r.text(), " ")),
            _ => String::new(),
        }
    }

    fn page_links(&self, url: &str) -> (Option<String>, Option<String>) {
        let Ok(r) = self.http.get(url, Duration::from_secs(20)) else { return (None, None) };
        let text = r.text();
        let m = ATS.find(&r.url).or_else(|| ATS.find(&text)).map(|m| m.as_str().replace("&amp;", "&"));
        let mail = MAILTO.captures(&text).map(|c| c[1].to_string());
        let link = m.filter(|l| l.trim_end_matches('/').matches('/').count() >= 4);
        (link, mail)
    }

    fn mark(&self, id: &str, status: &str, note: &str) {
        let _ = self
            .client
            .post(format!("{BOARD}/api/jobs/{id}"))
            .header("Origin", BOARD)
            .json(&json!({"status": status, "note": first_chars(note, 200)}))
            .timeout(Duration::from_secs(10))
            .send();
    }

    fn send_email(&self, id: &str) -> String {
        let r = self
            .client
            .post(format!("{}/drafts/{id}/send", self.applymail))
            .header("X-Api-Token", &self.applymail_token)
            .json(&json!({"confirm": id}))
            .timeout(Duration::from_secs(120))
            .send();
        match r {
            Err(e) => format!("not sent: {}", first_chars(&e.to_string(), 150)),
            Ok(r) => {
                let ok = r.status().is_success();
                let status = r.status().as_u16();
                let is_json = r.headers().get("content-type").and_then(|v| v.to_str().ok()).is_some_and(|c| c.starts_with("application/json"));
                let body: Value = if is_json { r.json().unwrap_or(json!({})) } else { json!({}) };
                if ok {
                    "sent".into()
                } else {
                    let err = body.get("error").filter(|e| !matches!(e, Value::Null | Value::Bool(false)) && e.as_str() != Some(""));
                    format!("not sent: {}", first_chars(&err.map_or(status.to_string(), |e| py_str(Some(e))), 150))
                }
            }
        }
    }

    fn cv_for_draft(&self, id: &str, text: &str, title: &str) -> String {
        match self.cv {
            Some(t) => t.for_draft(&self.applymail, &self.applymail_token, id, text, Some(title)),
            None => "CV kept (no CV builder)".into(),
        }
    }

    /// Starts the form filler and moves on once it prints its result; the browser window stays open
    /// for Shabeeb. At most OPEN windows at a time on this 8 GB Mac.
    fn run_form(&self, id: &str, url: &str, brief: &str) -> String {
        loop {
            let out = Command::new("pgrep").args(["-f", "form_fill.py"]).output().map(|o| o.stdout).unwrap_or_default();
            if String::from_utf8_lossy(&out).lines().filter(|l| !l.trim().is_empty()).count() < OPEN {
                break;
            }
            std::thread::sleep(Duration::from_secs(20));
        }
        let logf = self.watcher_dir.join(format!("state/ff-{id}.log"));
        let Ok(out) = std::fs::File::create(&logf) else { return "no result (see log)".into() };
        let err = out.try_clone().ok();
        let mut cmd = Command::new("/usr/local/bin/python3");
        cmd.arg("-u")
            .arg(self.watcher_dir.join("form_fill.py"))
            .args([id, &self.apply_channel, "--submit"])
            .current_dir(&self.watcher_dir)
            .env("FF_URL", url)
            .env("FF_BRIEF", brief)
            .stdin(Stdio::null())
            .stdout(out)
            .stderr(err.map_or(Stdio::null(), Stdio::from));
        // its own session, as Python's start_new_session: the window outlives this run
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
        let Ok(mut child) = cmd.spawn() else { return "no result (see log)".into() };
        for _ in 0..25 * 12 {
            std::thread::sleep(Duration::from_secs(5));
            let text = std::fs::read_to_string(&logf).unwrap_or_default();
            let lines: Vec<&str> = text.lines().collect();
            let res = lines.iter().rev().find(|l| l.starts_with("RESULT")).copied().unwrap_or("");
            let skip = lines.iter().find(|l| l.starts_with("SKIP")).copied().unwrap_or("");
            if !res.is_empty() || child.try_wait().ok().flatten().is_some() {
                let pick = [skip, res].into_iter().find(|x| !x.is_empty()).unwrap_or("no result (see log)");
                return first_chars(pick, 300).to_string();
            }
        }
        "timed out".into()
    }

    fn jobs(&self) -> Result<Vec<Map<String, Value>>, String> {
        let v: Value = self
            .client
            .get(format!("{BOARD}/api/jobs"))
            .timeout(Duration::from_secs(20))
            .send()
            .and_then(|r| r.json())
            .map_err(|e| e.to_string())?;
        let list = match v {
            Value::Object(mut m) => m.remove("jobs").unwrap_or(Value::Object(m)),
            other => other,
        };
        Ok(list.as_array().cloned().unwrap_or_default().into_iter().filter_map(|j| j.as_object().cloned()).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_match_python() {
        assert_eq!(role_fit("Senior Python Engineer"), "");
        assert_eq!(role_fit("Sales Engineer"), "role not his (Sales)");
        assert_eq!(role_fit("Product Designer"), "not an engineering role in his stack");
        assert_eq!(role_fit("Backend Engineer (US)"), "region-locked ((US))");
        assert_eq!(role_fit("Backend Engineer (US) - Anywhere"), "");
        assert_eq!(us_only("Applicants must be citizens of the USA."), "citizens of the USA");
        assert_eq!(us_only("must reside in the US, sorry"), "reside in the US");
        assert_eq!(us_only("citizens of the usual places"), "");
        assert_eq!(us_only("we are US-based only"), "US-based only");
        assert_eq!(us_only("Remote (US)"), "Remote (US)");
        assert_eq!(split_title("Backend Engineer · Acme AI (Berlin)"), (Some("Backend Engineer".into()), Some("Acme AI".into())));
        assert_eq!(split_title("Acme: Backend Engineer"), (Some("Backend Engineer".into()), Some("Acme".into())));
        assert_eq!(slugs("Acme AI, Inc."), ["acmeaiinc", "acmeai", "acme-ai", "acme"]);
        assert!((sequence_ratio("abcd", "bcde") - 0.75).abs() < 1e-9);
    }
}
