//! Free remote job boards (Remote OK, We Work Remotely, Arc.dev) -> ntfy (was `board_feeds.py`).
//!
//! Only reads public feeds and never applies anywhere: Shabeeb opens the link and decides.
//! Healthcare / HIPAA / clinic / voice AI jobs are pushed with priority "high". Jobs restricted to
//! regions he cannot work from are skipped. Remote OK asks to be credited: every push says "via ...".

use std::{collections::BTreeSet, path::Path, sync::LazyLock, time::Duration};

use chrono::{Local, NaiveDateTime, TimeZone};
use regex::Regex;
use serde_json::Value;

use crate::{
    services::{
        push::{Message, Ntfy},
        web::Http,
    },
    support::{ascii_only, drop_tags, py_json, py_str, take_chars},
};

const MAX_AGE_H: i64 = 48;
pub const MAX_PUSH: usize = 12;
const WWR: [&str; 3] = [
    "remote-full-stack-programming-jobs",
    "remote-back-end-programming-jobs",
    "remote-front-end-programming-jobs",
];
const ARC: [&str; 2] = ["https://arc.dev/remote-jobs", "https://arc.dev/remote-jobs/ai"];

static NICHE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(health\w*|hipaa|clinic\w*|patient\w*|medical|telehealth|ehr|emr|dental|hospital|voice ?ai|voice agent|receptionist|twilio|elevenlabs|speech)\b").unwrap()
});
static STACK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(python|django|fastapi|llm|ai engineer|ai agent|rag|openai|claude|next\.?js|react native|react|typescript|node\.?js|laravel|full[- ]?stack)\b").unwrap()
});
// Python had `java\b(?!script)`: after `\b` the next character is never a letter, so the lookahead
// never fired.
static NOT_FOR_HIM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(sales|marketing|recruiter|account executive|designer|seo|copywriter|customer support|manager|gtm|narrative|nurse|physician|clinician|java\b|\.net|salesforce|sap)\b").unwrap()
});
static REGION_OK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(anywhere|worldwide|global|asia|pakistan|emea|^$)").unwrap());
static NEXT_DATA: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?s)<script id="__NEXT_DATA__"[^>]*>(.*?)</script>"#).unwrap());

#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub id: String,
    pub title: String,
    pub company: String,
    pub region: String,
    pub url: String,
    pub ts: i64,
    pub text: String,
    pub source: &'static str,
}

fn s(v: &Value, k: &str) -> String {
    match v.get(k) {
        None | Some(Value::Null) => String::new(),
        Some(x) => py_str(Some(x)),
    }
}

/// `int(x or 0)`.
fn py_int(v: Option<&Value>) -> Result<i64, String> {
    match v {
        None | Some(Value::Null | Value::Bool(false)) => Ok(0),
        Some(Value::Bool(true)) => Ok(1),
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f.trunc() as i64))
            .ok_or("bad number".into()),
        Some(Value::String(t)) if t.is_empty() => Ok(0),
        Some(Value::String(t)) => t.trim().parse().map_err(|_| format!("invalid literal for int(): '{t}'")),
        Some(_) => Err("int() argument must be a string or a number".into()),
    }
}

fn get(http: &dyn Http, url: &str) -> Result<crate::services::web::Resp, String> {
    http.get(url, Duration::from_secs(30))
}

/// One board's reader.
pub type Board = fn(&dyn Http) -> Result<Vec<Job>, String>;

pub fn remoteok(http: &dyn Http) -> Result<Vec<Job>, String> {
    let all = get(http, "https://remoteok.com/api")?.json()?;
    let list = all.as_array().ok_or("not a list")?;
    list.iter()
        .skip(1)
        .map(|j| {
            let tags: Vec<String> = j
                .get("tags")
                .and_then(Value::as_array)
                .map_or(Vec::new(), |t| t.iter().map(|x| py_str(Some(x))).collect());
            Ok(Job {
                id: format!("rok-{}", s(j, "id")),
                title: s(j, "position"),
                company: s(j, "company"),
                region: s(j, "location"),
                url: s(j, "url"),
                ts: py_int(j.get("epoch"))?,
                text: format!(
                    "{} {}",
                    tags.join(" "),
                    take_chars(&drop_tags(&s(j, "description"), " "), 1500)
                ),
                source: "Remote OK",
            })
        })
        .collect()
}

fn find_text(node: roxmltree::Node, tag: &str) -> Option<String> {
    node.children()
        .find(|c| c.has_tag_name(tag))
        .map(|c| c.text().unwrap_or_default().to_string())
}

/// An RSS date as the Mac's local time, as Python's `time.mktime(time.strptime(...))` read it.
fn rss_time(pub_date: &str) -> i64 {
    let head: String = pub_date.chars().take(25).collect();
    NaiveDateTime::parse_from_str(&head, "%a, %d %b %Y %H:%M:%S")
        .ok()
        .and_then(|t| Local.from_local_datetime(&t).earliest())
        .map_or(0, |t| t.timestamp())
}

pub fn wwr(http: &dyn Http) -> Result<Vec<Job>, String> {
    let mut out = Vec::new();
    for cat in WWR {
        let body = get(http, &format!("https://weworkremotely.com/categories/{cat}.rss"))?.body;
        let xml = String::from_utf8_lossy(&body).into_owned();
        let doc = roxmltree::Document::parse(&xml).map_err(|e| e.to_string())?;
        let channel = doc
            .root_element()
            .children()
            .find(|c| c.has_tag_name("channel"))
            .ok_or("no channel")?;
        for it in channel.children().filter(|c| c.has_tag_name("item")) {
            let t = find_text(it, "title").unwrap_or_default();
            let (company, title) = t.split_once(": ").unwrap_or((&t, ""));
            out.push(Job {
                id: format!(
                    "wwr-{}",
                    find_text(it, "guid").filter(|g| !g.is_empty()).unwrap_or_else(|| t.clone())
                ),
                title: if title.is_empty() { t.clone() } else { title.to_string() },
                company: company.to_string(),
                region: find_text(it, "region").unwrap_or_default(),
                url: find_text(it, "link").unwrap_or_default(),
                ts: rss_time(&find_text(it, "pubDate").unwrap_or_default()),
                text: format!(
                    "{} {}",
                    find_text(it, "skills").unwrap_or_default(),
                    take_chars(&drop_tags(&find_text(it, "description").unwrap_or_default(), " "), 1500)
                ),
                source: "We Work Remotely",
            });
        }
    }
    Ok(out)
}

pub fn arc(http: &dyn Http) -> Result<Vec<Job>, String> {
    let mut out = Vec::new();
    for page in ARC {
        let text = get(http, page)?.text();
        let Some(m) = NEXT_DATA.captures(&text) else { continue };
        let data: Value = serde_json::from_str(&m[1]).map_err(|e| e.to_string())?;
        let jobs = data["props"]["pageProps"]
            .get("arcJobs")
            .cloned()
            .unwrap_or(Value::Array(Vec::new()));
        for j in jobs.as_array().into_iter().flatten() {
            let countries = j
                .get("requiredCountries")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let region: Vec<String> = countries
                .iter()
                .map(|c| c.as_str().map_or_else(|| s(c, "name"), String::from))
                .collect();
            let cats: Vec<String> = j
                .get("categories")
                .and_then(Value::as_array)
                .map_or(Vec::new(), |c| c.iter().map(|x| s(x, "name")).collect());
            let key = s(j, "randomKey");
            out.push(Job {
                id: format!("arc-{key}"),
                title: s(j, "title"),
                company: String::new(),
                region: region.join(", "),
                url: format!("https://arc.dev/remote-jobs/details/{}-{key}", s(j, "urlString")),
                ts: py_int(j.get("postedAt"))?,
                text: cats.join(" "),
                source: "Arc.dev",
            });
        }
    }
    Ok(out)
}

/// None = skip; 2 = niche match; 1 = stack match.
pub fn score(j: &Job) -> Option<u8> {
    let head = format!("{} {}", j.title, j.company);
    if NOT_FOR_HIM.is_match(&j.title) || !REGION_OK.is_match(j.region.trim()) {
        return None;
    }
    if NICHE.is_match(&head) || (NICHE.is_match(&j.text) && STACK.is_match(&format!("{head} {}", j.text))) {
        return Some(2);
    }
    STACK.is_match(&head).then_some(1)
}

fn push(ntfy: &Ntfy, j: &Job, level: u8) {
    let tag = if level == 2 { "NICHE" } else { "match" };
    let region = if j.region.is_empty() { "region not stated" } else { &j.region };
    let m = Message {
        title: format!("{tag}: {} job", j.source),
        priority: if level == 2 { "high" } else { "default" },
        tags: "briefcase",
        body: format!("{}\n{} | {region}\nvia {}", j.title, j.company, j.source),
    };
    if !ntfy.send_with(&m, Some(&j.url)) {
        println!("ntfy send failed after 5 tries: {}", j.title);
    }
}

/// One run. `dry`: print matches, push nothing, mark nothing seen.
pub fn run(http: &dyn Http, ntfy: &Ntfy, seen_path: &Path, dry: bool, now: i64) {
    let mut seen: BTreeSet<String> = std::fs::read_to_string(seen_path)
        .ok()
        .and_then(|t| serde_json::from_str::<Vec<String>>(&t).ok())
        .map(|v| v.into_iter().collect())
        .unwrap_or_default();
    let mut jobs = Vec::new();
    let boards: [(&str, Board); 3] = [("remoteok", remoteok), ("wwr", wwr), ("arc", arc)];
    for (name, fetch) in boards {
        match fetch(http) {
            Ok(js) => jobs.extend(js),
            Err(e) => println!("{name} failed: {e}"), // one board down must not stop the others
        }
    }
    let mut hits: Vec<(u8, &Job)> = Vec::new();
    for j in &jobs {
        if seen.contains(&j.id) || (j.ts != 0 && now - j.ts > MAX_AGE_H * 3600) {
            continue;
        }
        if let Some(lvl) = score(j) {
            hits.push((lvl, j));
        }
        if !dry {
            seen.insert(j.id.clone());
        }
    }
    hits.sort_by_key(|(lvl, j)| (std::cmp::Reverse(*lvl), std::cmp::Reverse(j.ts)));
    for (lvl, j) in hits.iter().take(MAX_PUSH) {
        let tag = if *lvl == 2 { "NICHE" } else { "match" };
        println!(
            "{} {tag} {} | {} | {} | {}",
            Local::now().format("%Y-%m-%d %H:%M"),
            j.source,
            j.title,
            j.region,
            j.url
        );
        if !dry {
            push(ntfy, j, *lvl);
        }
    }
    if hits.len() > MAX_PUSH {
        println!("{} more matches not pushed (cap {MAX_PUSH})", hits.len() - MAX_PUSH);
    }
    if !dry {
        let _ = std::fs::write(seen_path, ascii_only(&py_json(&seen.into_iter().collect::<Vec<_>>())));
    }
    println!("{} jobs read, {} matches", jobs.len(), hits.len());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(title: &str, region: &str, text: &str) -> Job {
        Job {
            id: "x".into(),
            title: title.into(),
            company: String::new(),
            region: region.into(),
            url: String::new(),
            ts: 0,
            text: text.into(),
            source: "Remote OK",
        }
    }

    #[test]
    fn scoring_matches_python() {
        assert_eq!(score(&job("Senior Python Engineer", "", "")), Some(1));
        assert_eq!(score(&job("Voice AI Engineer", "Worldwide", "")), Some(2));
        assert_eq!(score(&job("Backend Engineer", "", "hipaa clinic python")), Some(2));
        assert_eq!(score(&job("Backend Engineer", "", "hipaa clinic")), None);
        assert_eq!(score(&job("Python Engineer", "", "hipaa clinic")), Some(2));
        assert_eq!(score(&job("Java Engineer", "", "")), None);
        assert_eq!(score(&job("React Engineer", "US only", "")), None);
        assert_eq!(score(&job("Javascript React dev", "", "")), Some(1));
    }
}
