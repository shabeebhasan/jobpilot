//! One watcher run (was `check.sh`): lock, gate, daily cap, a short LIST call, the local prefilter,
//! a FETCH call only for the jobs that survive, local scoring, then the report and the pushes.
//! The model calls only read Upwork; nothing here can submit, message or save anything there.

use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::LazyLock,
};

use chrono::{Local, Utc};
use regex::Regex;

use crate::{
    config::Config,
    error::AppResult,
    repositories::StateStore,
    services::{
        agent::{Agent, Backend, LIMIT_RC},
        broad, llm_limits, prefilter,
        push::{Desktop, Message, Push},
        report, scan_gate,
        scoring::Semantic,
        semantic::Embedder,
    },
    support::{head_bytes, py_str, trim_nl},
};

static CANDIDATE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^[ \t>*-]*`?CANDIDATE`?\s*\{").unwrap());
static LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)(upwork\.com/jobs/~)([0-9]{19})([^0-9]|$)").unwrap());
static FETCH_FAILED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)SCAN FAILED|ORG_UID_REQUIRED|Run blocked").unwrap());
static BLOCKED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)Run blocked|SCAN FAILED|Neither requested Upwork tool is available").unwrap());
static JOB_URL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"https://www\.upwork\.com/jobs/[^ )>\n]*").unwrap());
static SEEN_URL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"https://www\.upwork\.com/jobs/~02([0-9]{19})").unwrap());
static NINETEEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d{19}").unwrap());

const DEFAULT_MODEL: &str = "claude-sonnet-5";

/// What the run leaves for the caller: the exit code check.sh would have had, and what it printed.
#[derive(Debug, Default)]
pub struct Outcome {
    pub rc: i32,
    pub stdout: String,
}

pub struct ScanService<'a> {
    pub config: &'a Config,
    pub store: StateStore,
    pub agent: &'a dyn Agent,
    pub push: &'a dyn Push,
    pub desktop: &'a dyn Desktop,
    pub embedder: Option<&'a dyn Embedder>,
    /// claude CLI present (only checked when Claude is the backend)
    pub has_claude: bool,
}

/// `state/scan.lock`, the same lock check.sh takes, so the two never scan at once.
struct Lock(PathBuf);

impl Lock {
    fn take(dir: &Path) -> Option<Self> {
        let lock = dir.join("scan.lock");
        if std::fs::create_dir(&lock).is_err() {
            let pid = std::fs::read_to_string(lock.join("pid")).unwrap_or_default();
            let alive = !pid.trim().is_empty()
                && Command::new("kill")
                    .args(["-0", pid.trim()])
                    .output()
                    .is_ok_and(|o| o.status.success());
            if alive {
                return None;
            }
            let _ = std::fs::remove_file(lock.join("pid"));
            std::fs::remove_dir(&lock).ok()?;
            std::fs::create_dir(&lock).ok()?;
        }
        std::fs::write(lock.join("pid"), format!("{}\n", std::process::id())).ok()?;
        Some(Self(lock))
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.0.join("pid"));
        let _ = std::fs::remove_dir(&self.0);
    }
}

/// Model text with job links fixed: Upwork needs "~02" before the 19 digit id.
pub fn fix_links(text: &str) -> String {
    LINK.replace_all(text, "${1}02${2}${3}").into_owned()
}

/// Models sometimes put the JSON on the line after "CANDIDATE" or wrap it in a bullet; join it back.
pub fn join_candidates(text: &str) -> String {
    trim_nl(&CANDIDATE.replace_all(&format!("{text}\n"), "CANDIDATE {"))
}

fn listing_ok(text: &str) -> bool {
    text.lines().any(|l| l.starts_with("CANDIDATE ") || l == "NO CANDIDATES")
}

/// Job ids reported in `FRESH MATCH` blocks: the first ~02 link in each block's first lines.
pub fn reported_ids(report: &str) -> Vec<String> {
    let lines: Vec<&str> = report.lines().collect();
    let is_head = |l: &str| l.strip_prefix("FRESH MATCH").is_some_and(|rest| rest.trim().is_empty());
    let mut ids = Vec::new();
    for (i, _) in lines.iter().enumerate().filter(|(_, l)| is_head(l)) {
        // the split eats blank lines after the heading; the block's first 8 lines are then "" and 7 more
        let first: Vec<&str> = lines[i + 1..]
            .iter()
            .skip_while(|l| l.trim().is_empty())
            .take_while(|l| !is_head(l))
            .take(7)
            .copied()
            .collect();
        let text = first.join("\n");
        let found = SEEN_URL.captures_iter(&text).find(|c| {
            let end = c.get(0).map_or(0, |m| m.end());
            !text[end..].starts_with(|ch: char| ch.is_ascii_digit())
        });
        if let Some(c) = found {
            ids.push(c[1].to_string());
        }
    }
    ids
}

/// One push block's pieces, as check.sh cut them with awk.
#[derive(Debug, Default, PartialEq)]
pub struct Part {
    pub url: String,
    pub title: String,
    pub summary: String,
    /// (label, text) per fenced proposal
    pub variants: Vec<(String, String)>,
}

pub fn split_parts(report: &str) -> Vec<Part> {
    let mut parts: Vec<Vec<&str>> = Vec::new();
    for line in report.lines() {
        if line.starts_with("FRESH MATCH") {
            parts.push(Vec::new());
        }
        if let Some(p) = parts.last_mut() {
            p.push(line);
        }
    }
    parts.into_iter().map(|lines| part(&lines)).collect()
}

fn part(lines: &[&str]) -> Part {
    let text = lines.iter().map(|l| format!("{l}\n")).collect::<String>();
    let url = JOB_URL.find(&text).map(|m| m.as_str().to_string()).unwrap_or_default();
    let title = trim_nl(head_bytes(&lines.get(1).map(|l| format!("{l}\n")).unwrap_or_default(), 90));
    let mut variants: Vec<(String, String)> = Vec::new();
    let (mut label, mut open) = (String::new(), false);
    for l in lines {
        if l.starts_with("PROPOSAL A:") || l.starts_with("PROPOSAL B:") || l.starts_with("PROPOSAL C:") {
            label = l.to_string();
            continue;
        }
        if l.starts_with("```") {
            open = !open;
            if open {
                let name = if label.is_empty() {
                    format!("PROPOSAL {}", variants.len() + 1)
                } else {
                    std::mem::take(&mut label)
                };
                variants.push((name, String::new()));
            }
            continue;
        }
        if open && let Some(v) = variants.last_mut() {
            v.1.push_str(l);
            v.1.push('\n');
        }
    }
    let summary = trim_nl(
        &lines
            .iter()
            .take_while(|l| {
                !(l.starts_with("PROPOSAL A:")
                    || l.starts_with("PROPOSAL B:")
                    || l.starts_with("PROPOSAL C:")
                    || l.starts_with("```"))
            })
            .map(|l| format!("{l}\n"))
            .collect::<String>(),
    );
    Part {
        url,
        title,
        summary,
        variants,
    }
}

/// The phone push for a job: the link, then the summary without its first three lines.
pub fn job_message(p: &Part) -> Message {
    let rest: Vec<&str> = p.summary.lines().skip(3).collect();
    let head = if p.url.is_empty() { p.title.clone() } else { p.url.clone() };
    let body = format!("{head}\n\n{}\n", rest.join("\n"));
    Message {
        title: format!("Upwork: {}", if p.title.is_empty() { "FRESH job" } else { &p.title }),
        priority: "high",
        tags: "briefcase",
        body: trim_nl(head_bytes(&body, 3900)),
    }
}

/// One push per proposal, body is only the proposal so a long-press copies exactly it.
pub fn proposal_message(p: &Part, label: &str, text: &str) -> Message {
    let label = trim_nl(head_bytes(&format!("{label}\n"), 80));
    Message {
        title: format!(
            "{} | {}",
            if label.is_empty() { "Proposal" } else { &label },
            if p.title.is_empty() { "FRESH job" } else { &p.title }
        ),
        priority: "default",
        tags: "memo",
        body: trim_nl(head_bytes(text, 3900)),
    }
}

fn utc_stamp() -> String {
    Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

impl ScanService<'_> {
    fn log(&self, line: &str) {
        use std::io::Write;
        if line.is_empty() {
            return;
        }
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.store.path("watcher.log"))
        {
            let _ = f.write_all(line.as_bytes());
            if !line.ends_with('\n') {
                let _ = f.write_all(b"\n");
            }
        }
    }

    fn model(&self) -> String {
        self.config.var("WATCHER_MODEL", DEFAULT_MODEL)
    }

    /// The whole run. `scheduled` = woken by launchd, so the gate decides.
    pub fn run(&self, scheduled: bool) -> AppResult<Outcome> {
        let c = self.config;
        std::fs::create_dir_all(self.store.path("reports"))?;
        let seen = self.store.path("seen_jobs.txt");
        if !seen.exists() {
            std::fs::write(&seen, "")?;
        }
        if c.is("UPWORK_MCP_ENABLED", "0", "1") {
            return Ok(Outcome::default());
        }
        let Some(_lock) = Lock::take(&c.state_dir) else {
            return Ok(Outcome::default());
        };
        if scheduled && !scan_gate::check(c, &self.store, &Local::now().fixed_offset())? {
            return Ok(Outcome::default());
        }
        let backend = c.var("SCAN_BACKEND", "claude");
        if backend != "codex" && !self.has_claude {
            self.log(&format!("{} ERROR: claude CLI not found on PATH", utc_stamp()));
            return Ok(Outcome {
                rc: 1,
                ..Default::default()
            });
        }
        if backend == "claude" && !self.count_claude_scan()? {
            return Ok(Outcome::default());
        }
        let out = self.scan(Backend::parse(&backend));
        scan_gate::finish(c, &self.store, &Local::now().fixed_offset(), out.rc as i64)?;
        Ok(out)
    }

    /// At most WATCHER_MAX_SCANS Claude scans a day, so the watcher never eats the whole subscription.
    fn count_claude_scan(&self) -> AppResult<bool> {
        let cap: i64 = self.config.var("WATCHER_MAX_SCANS", "24").parse().unwrap_or(24);
        let today = Local::now().format("%Y-%m-%d").to_string();
        if self.store.scans_on(&today) >= cap {
            self.log(&format!("{} skipped: {cap} Claude scans already today", utc_stamp()));
            return Ok(false);
        }
        crate::repositories::state_store::append_lines(
            &self.store.path(&format!("claude-scans-{today}.txt")),
            &[Local::now().format("%H:%M:%S").to_string()],
        )?;
        let week_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(7 * 86400);
        for e in std::fs::read_dir(&self.config.state_dir)?.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let old = e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t < week_ago);
            if name.starts_with("claude-scans-") && name.ends_with(".txt") && old {
                let _ = std::fs::remove_file(e.path());
            }
        }
        Ok(true)
    }

    /// One model call with the debug files check.sh kept.
    fn call(&self, backend: Backend, prompt: &str, model: &str) -> (i32, String) {
        let run = self.agent.run(backend, prompt, model);
        let _ = std::fs::write(self.store.path("scan-err.txt"), &run.err);
        self.log(&run.err);
        let debug = match backend {
            Backend::Claude => format!("{}\n{}", run.out, run.err),
            Backend::Codex => run.out.clone(),
        };
        let _ = std::fs::write(
            self.store.path(if backend == Backend::Claude {
                "scan-claude.txt"
            } else {
                "scan-codex.txt"
            }),
            debug,
        );
        (run.rc, run.out)
    }

    /// One scan step on the preferred backend; on a usage limit, once more on the other one
    /// (unless SCAN_ONLY=1 keeps it on one backend).
    fn scan_once(&self, backend: Backend, prompt: &str, model: &str) -> (i32, String) {
        if self.config.is("SCAN_ONLY", "1", "0") {
            return self.call(backend, prompt, model);
        }
        let [first, second] = llm_limits::order(&self.store, backend.as_str());
        let (first, second) = (Backend::parse(&first), Backend::parse(&second));
        let (rc, out) = self.call(first, prompt, model);
        if rc != LIMIT_RC {
            return (rc, out);
        }
        let err = std::fs::read_to_string(self.store.path("scan-err.txt")).unwrap_or_default();
        let _ = llm_limits::mark(&self.store, first.as_str(), &format!("{err}\n{out}"));
        self.log(&format!(
            "{} {} usage limit, scanning on {}",
            utc_stamp(),
            first.as_str(),
            second.as_str()
        ));
        self.call(second, prompt, model)
    }

    fn prompt_file(&self) -> PathBuf {
        let c = self.config;
        let full = c.is("AUTO_DRAFTS", "1", "0") && !c.is("DRAFTER", "codex", "codex");
        c.watcher_dir.join(if full { "prompt.md" } else { "prompt-scan.md" })
    }

    fn scan(&self, backend: Backend) -> Outcome {
        let c = self.config;
        let ts = Utc::now().format("%Y%m%d-%H%M%S").to_string();
        let prompt_file = self.prompt_file();
        let list_file = c.watcher_dir.join("prompt-list.md");
        let two_stage = c.is("TWO_STAGE", "1", "1") && prompt_file.ends_with("prompt-scan.md") && list_file.exists();
        let (mut status, mut out, prompt) = if two_stage {
            self.two_stage(backend, &list_file)
        } else {
            let p = self.fill_scan_prompt(&prompt_file);
            let (rc, out) = self.scan_once(backend, &p, &c.var("SCAN_MODEL", &self.model()));
            (rc, out, p)
        };
        out = fix_links(&out);
        // a model limit: retry once on the fallback model (when one is set apart from the main model)
        let fallback = c.var("WATCHER_FALLBACK_MODEL", DEFAULT_MODEL);
        if backend != Backend::Codex && status != 0 && out.to_lowercase().contains("limit") && fallback != self.model() {
            self.log(&format!("{} limit on {}, retrying on {fallback}", utc_stamp(), self.model()));
            (status, out) = self.call(backend, &prompt, &fallback);
            out = fix_links(&out);
        }
        self.finish(status, out, &ts)
    }

    fn fill_scan_prompt(&self, file: &Path) -> String {
        let c = self.config;
        let text = std::fs::read_to_string(file).unwrap_or_default();
        trim_nl(
            &text
                .replace("__SEEN_FILE__", &self.store.path("seen_jobs.txt").to_string_lossy())
                .replace("__CATALOG_FILE__", &c.catalog.to_string_lossy())
                .replace("__RECENT_FILE__", &self.store.path("recent_citations.txt").to_string_lossy()),
        )
    }

    /// LIST (cheap), local prefilter, then FETCH only for the survivors. Returns (status, output, last prompt).
    fn two_stage(&self, backend: Backend, list_file: &Path) -> (i32, String, String) {
        let c = self.config;
        let now = Utc::now();
        let mut prompt = if c.is("UPWORK_BROAD_SEARCH", "1", "0") {
            let terms = c.var("BROAD_TERMS", "8").parse().unwrap_or(8);
            let pages = c.var("FEED_PAGES", "4").parse().unwrap_or(4);
            broad::prompt(&self.store, now, terms, pages)
                .map(|p| trim_nl(&p))
                .unwrap_or_default()
        } else {
            let from = (now - chrono::Duration::hours(24)).format("%Y-%m-%dT%H:%M:%SZ").to_string();
            let text = std::fs::read_to_string(list_file).unwrap_or_default();
            trim_nl(
                &text
                    .replace("__NOW_UTC__", &now.format("%Y-%m-%dT%H:%M:%SZ").to_string())
                    .replace("__FROM_UTC__", &from),
            )
        };
        // the listing only calls the Upwork tool and copies rows out: the small model is enough
        let list_model = c.var("WATCHER_LIST_MODEL", &self.model());
        let (mut status, out) = self.scan_once(backend, &prompt, &list_model);
        let mut out = join_candidates(&out);
        let _ = std::fs::write(self.store.path("last-list.md"), format!("{out}\n"));
        if let Err(e) = broad::archive(&self.store, Utc::now()) {
            self.log(&format!("listing archive: {e}"));
        }
        if status == 0 && !listing_ok(&out) {
            status = 1;
            out = format!("Upwork listing failed: {out}");
        }
        if status != 0 {
            return (status, out, prompt);
        }
        let checked = self.store.path("checked_jobs_broad.txt");
        let survivors = match prefilter::run(
            &self.store.path("last-list.md"),
            &self.store.path("seen_jobs.txt"),
            &checked,
            &prefilter::Rules::from(c),
            self.embedder,
            Utc::now(),
        ) {
            Ok(o) => {
                self.log(&o.summary);
                o.survivors
            }
            Err(e) => {
                self.log(&format!("prefilter: {e}"));
                Vec::new()
            }
        };
        if survivors.is_empty() {
            return (0, "No fresh jobs (local prefilter; see watcher.log)".into(), prompt);
        }
        let jobs = survivors.join("\n");
        prompt = trim_nl(&std::fs::read_to_string(c.watcher_dir.join("prompt-fetch.md")).unwrap_or_default())
            .replace("__JOBS__", &jobs);
        let (status, out) = self.scan_once(backend, &prompt, &self.model());
        // a failed FETCH must not leave these jobs marked as checked forever
        if status != 0 || FETCH_FAILED.is_match(&out) {
            self.unmark_checked(&checked, &survivors);
        }
        (status, out, prompt)
    }

    fn unmark_checked(&self, checked: &Path, survivors: &[String]) {
        let mut ids = std::collections::HashSet::new();
        for line in survivors {
            match serde_json::from_str::<serde_json::Value>(line.strip_prefix("CANDIDATE ").unwrap_or(line)) {
                Ok(v) => {
                    ids.insert(py_str(v.get("id")));
                }
                Err(_) => ids.extend(NINETEEN.find_iter(line).map(|m| m.as_str().to_string())),
            }
        }
        if let Ok(text) = std::fs::read_to_string(checked) {
            let kept: String = text.lines().filter(|l| !ids.contains(*l)).map(|l| format!("{l}\n")).collect();
            let _ = std::fs::write(checked, kept);
        }
    }

    /// Tell the phone once when runs start failing, not on every run.
    fn alert_once(&self, body: &str) {
        let flag = self.store.path("failure-alerted");
        if self.push.enabled() && !flag.exists() {
            self.push.send(&Message {
                title: "Upwork watcher stopped".into(),
                priority: "high",
                tags: "warning",
                body: body.into(),
            });
            let _ = std::fs::write(flag, "");
        }
    }

    fn finish(&self, status: i32, mut out: String, ts: &str) -> Outcome {
        let c = self.config;
        let head: String = head_bytes(&out, 120).replace('\n', " ");
        self.log(&format!("{} exit={status} {head}", utc_stamp()));
        let _ = std::fs::write(self.store.path("last-run.md"), format!("{out}\n"));
        if status != 0 {
            let body = if out.is_empty() {
                format!("exit {status}, see state/watcher.log")
            } else {
                out.clone()
            };
            self.alert_once(&trim_nl(head_bytes(&format!("{body}\n"), 300)));
            return Outcome {
                rc: status,
                stdout: String::new(),
            };
        }
        // a model can exit 0 while reporting that the Upwork tools were unavailable
        if let Some(line) = out.lines().find(|l| BLOCKED.is_match(l)) {
            let reason = head_bytes(line, 300).to_string();
            self.log(&format!("{} RUN BLOCKED: {reason}", utc_stamp()));
            self.alert_once(&reason);
            let log = self.store.path("watcher.log");
            return Outcome {
                rc: 2,
                stdout: format!("Run blocked ({ts}) — see {}\n", log.display()),
            };
        }
        if report::has_matches(&out) {
            let _ = std::fs::write(self.store.path("last-scan-raw.md"), format!("{out}\n"));
            match self.score(&format!("{out}\n"), ts) {
                Ok(scored) => out = trim_nl(&scored),
                Err(e) => {
                    self.log(&format!("{} SCORING FAILED: {e}", utc_stamp()));
                    let _ = std::fs::write(
                        self.store.path("last-run.md"),
                        "SCAN FAILED: local scoring failed; see watcher.log\n",
                    );
                    return Outcome {
                        rc: 3,
                        stdout: String::new(),
                    };
                }
            }
            let _ = std::fs::write(self.store.path("last-run.md"), format!("{out}\n"));
        }
        let flag = self.store.path("failure-alerted");
        if flag.exists() {
            let _ = std::fs::remove_file(flag);
            if self.push.enabled() {
                let body = format!("Checks resumed at {}.", Local::now().format("%H:%M"));
                self.push.send(&Message {
                    title: "Upwork watcher running again".into(),
                    priority: "default",
                    tags: "white_check_mark",
                    body,
                });
            }
        }
        if out.contains("FRESH MATCH") {
            return Outcome {
                rc: 0,
                stdout: self.deliver(out, ts),
            };
        }
        if self.push.enabled() && !c.is("NTFY_QUIET_RUNS", "0", "1") {
            let summary: String = out
                .lines()
                .filter(|l| !l.to_lowercase().starts_with("no fresh jobs") && !l.trim().is_empty())
                .map(|l| format!("{l}\n"))
                .collect();
            let summary = trim_nl(head_bytes(&summary, 600));
            let body = if summary.is_empty() {
                "Nothing posted in the last 30 minutes.".to_string()
            } else {
                summary
            };
            self.push.send(&Message {
                title: format!("Checked {}, no match", Local::now().format("%H:%M")),
                priority: "min",
                tags: "zzz",
                body,
            });
        }
        Outcome {
            rc: 0,
            stdout: format!("No fresh jobs ({ts})\n"),
        }
    }

    fn score(&self, input: &str, ts: &str) -> AppResult<String> {
        let catalog = std::fs::read_to_string(&self.config.catalog).ok();
        let listing = self.store.candidate_facts();
        let semantic = self.embedder.map(|m| Semantic::new(m, catalog.as_deref()));
        let ctx = report::Context {
            catalog: catalog.as_deref(),
            listing: &listing,
            semantic: semantic.as_ref(),
            now: Utc::now(),
        };
        let (output, ranked) = report::score_report(input, &ctx, self.config.score_min);
        let dir = self.store.path("scored-scans");
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join(format!("{ts}.json")), serde_json::to_string_pretty(&ranked)?)?;
        Ok(output)
    }

    /// Remember the reported jobs, save the report, and send it out.
    fn deliver(&self, mut out: String, ts: &str) -> String {
        let c = self.config;
        let seen_path = self.store.path("seen_jobs.txt");
        let seen = crate::repositories::state_store::read_ids(&[&seen_path]);
        let mut new: Vec<String> = Vec::new();
        for id in reported_ids(&format!("{out}\n")) {
            if !seen.contains(&id) && !new.contains(&id) {
                new.push(id);
            }
        }
        let _ = crate::repositories::state_store::append_lines(&seen_path, &new);
        let reports = self.store.path("reports");
        let report = reports.join(format!("{ts}.md"));
        let _ = std::fs::write(&report, format!("{out}\n"));
        if c.is("AUTO_DRAFTS", "1", "0") && c.is("DRAFTER", "codex", "codex") {
            let text = crate::services::llm::CliText::from_config(c);
            let drafter = crate::services::drafting::Drafter::new(c, &text, self.embedder);
            let body = std::fs::read_to_string(&report).unwrap_or_default();
            let _ = std::fs::write(&report, drafter.draft_report(&body));
            out = trim_nl(&std::fs::read_to_string(&report).unwrap_or(out));
        }
        let text = std::fs::read_to_string(&report).unwrap_or_default();
        for (n, p) in split_parts(&text).iter().enumerate() {
            for (k, (_, v)) in p.variants.iter().enumerate() {
                let _ = std::fs::write(reports.join(format!("{ts}-proposal-{}-{}.txt", n + 1, k + 1)), v);
            }
            let url = if p.url.is_empty() {
                "https://www.upwork.com/nx/find-work/most-recent"
            } else {
                &p.url
            };
            self.desktop.job_found(&p.title, url);
            let first = p.variants.first().map(|v| trim_nl(&v.1)).unwrap_or_default();
            if n == 0 && !first.is_empty() {
                self.desktop.copy(&first);
            }
            if self.push.enabled() {
                if !self.push.send(&job_message(p)) {
                    self.log(&format!("{} ntfy send failed", utc_stamp()));
                }
                for (label, v) in &p.variants {
                    if !self.push.send(&proposal_message(p, label, v)) {
                        self.log(&format!("{} ntfy proposal send failed", utc_stamp()));
                    }
                }
            }
        }
        self.desktop.open_report(&report.to_string_lossy());
        crate::services::push::extra_channels(c, &text, &report.to_string_lossy());
        format!("{out}\n")
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use crate::services::agent::Run;

    struct FakeAgent {
        list: String,
        fetch: (i32, String),
        prompts: RefCell<Vec<String>>,
    }

    impl Agent for FakeAgent {
        fn run(&self, _: Backend, prompt: &str, _: &str) -> Run {
            self.prompts.borrow_mut().push(prompt.to_string());
            if prompt.contains("FETCH step") {
                Run {
                    rc: self.fetch.0,
                    out: self.fetch.1.clone(),
                    err: String::new(),
                }
            } else {
                Run {
                    rc: 0,
                    out: self.list.clone(),
                    err: String::new(),
                }
            }
        }
    }

    #[derive(Default)]
    struct FakePush(RefCell<Vec<Message>>);

    impl Push for FakePush {
        fn send(&self, m: &Message) -> bool {
            self.0.borrow_mut().push(m.clone());
            true
        }
        fn enabled(&self) -> bool {
            true
        }
    }

    #[derive(Default)]
    struct FakeDesktop(RefCell<Vec<String>>);

    impl Desktop for FakeDesktop {
        fn job_found(&self, title: &str, _: &str) {
            self.0.borrow_mut().push(format!("job {title}"));
        }
        fn copy(&self, text: &str) {
            self.0.borrow_mut().push(format!("copy {text}"));
        }
        fn open_report(&self, _: &str) {}
    }

    const ID: &str = "2130000000000000001";

    fn setup(env: &[(&str, &str)]) -> (tempfile::TempDir, Config) {
        let dir = tempfile::tempdir().unwrap();
        let w = dir.path();
        std::fs::create_dir_all(w.join("state")).unwrap();
        std::fs::create_dir_all(w.join("profile")).unwrap();
        std::fs::write(w.join("prompt-scan.md"), "scan").unwrap();
        std::fs::write(w.join("prompt-list.md"), "list __NOW_UTC__").unwrap();
        std::fs::write(w.join("prompt-fetch.md"), "FETCH step\n\n__JOBS__\n").unwrap();
        std::fs::write(
            w.join("profile/17-project-catalog.md"),
            "A1. SaaS dashboard\nfits: django, react\n",
        )
        .unwrap();
        let mut map: std::collections::HashMap<String, String> = [
            ("UPWORK_REQUIRE_METADATA", "0"),
            ("UPWORK_MAX_AGE_MIN", "100000"),
            ("UPWORK_PROPOSAL_FILTER", "0"),
            ("UPWORK_COUNTRY_FILTER", "0"),
        ]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        for (k, v) in env {
            map.insert(k.to_string(), v.to_string());
        }
        let config = Config::from_map(&map, w.to_path_buf(), "");
        (dir, config)
    }

    fn listing() -> String {
        let published = (Utc::now() - chrono::Duration::minutes(30)).to_rfc3339();
        format!(
            "* `CANDIDATE`\n{{\"id\":\"{ID}\",\"url\":\"https://www.upwork.com/jobs/~{ID}\",\"title\":\"Django React SaaS dashboard\",\"published\":\"{published}\",\"country\":\"United States\",\"proposals\":\"5 to 10\",\"snippet\":\"Build a Django and React admin dashboard\"}}"
        )
    }

    fn report() -> String {
        format!(
            "FRESH MATCH\nDjango React SaaS dashboard\nhttps://www.upwork.com/jobs/~{ID}\nJOB_FACTS: {{\"hourly_max\": 40}}\nJOB DESCRIPTION\nBuild a Django and React admin dashboard.\nPROPOSAL A:\n```\nHello there\n```\n"
        )
    }

    fn service<'a>(config: &'a Config, agent: &'a FakeAgent, push: &'a FakePush, desk: &'a FakeDesktop) -> ScanService<'a> {
        ScanService {
            config,
            store: StateStore::new(&config.state_dir),
            agent,
            push,
            desktop: desk,
            embedder: None,
            has_claude: true,
        }
    }

    #[test]
    fn a_full_run_reports_remembers_and_pushes() {
        let (_d, config) = setup(&[]);
        let agent = FakeAgent {
            list: listing(),
            fetch: (0, report()),
            prompts: RefCell::default(),
        };
        let (push, desk) = (FakePush::default(), FakeDesktop::default());
        let out = service(&config, &agent, &push, &desk).run(false).unwrap();
        assert_eq!(out.rc, 0, "{}", out.stdout);
        let prompts = agent.prompts.borrow();
        assert_eq!(prompts.len(), 2);
        assert!(
            prompts[1].contains(&format!("- id {ID} |")),
            "survivor handed to FETCH: {}",
            prompts[1]
        );
        let store = StateStore::new(&config.state_dir);
        assert!(std::fs::read_to_string(store.path("seen_jobs.txt")).unwrap().contains(ID));
        assert!(out.stdout.contains("SCORE:"), "scored: {}", out.stdout);
        assert!(out.stdout.contains(&format!("~02{ID}")), "link fixed");
        let pushes = push.0.borrow();
        assert_eq!(pushes.len(), 2, "job push + one proposal push");
        assert_eq!(pushes[1].body, "Hello there");
        assert!(desk.0.borrow().contains(&"copy Hello there".to_string()));
        assert_eq!(store.gate_state().fail_streak, 0);
        assert!(!config.state_dir.join("scan.lock").exists(), "lock released");
    }

    #[test]
    fn a_failed_fetch_unmarks_the_jobs_and_alerts_once() {
        let (_d, config) = setup(&[]);
        let agent = FakeAgent {
            list: listing(),
            fetch: (1, "boom".into()),
            prompts: RefCell::default(),
        };
        let (push, desk) = (FakePush::default(), FakeDesktop::default());
        let s = service(&config, &agent, &push, &desk);
        assert_eq!(s.run(false).unwrap().rc, 1);
        assert!(
            !std::fs::read_to_string(s.store.path("checked_jobs_broad.txt"))
                .unwrap_or_default()
                .contains(ID)
        );
        assert_eq!(s.run(false).unwrap().rc, 1);
        assert_eq!(push.0.borrow().len(), 1, "one alert for a run of failures");
        assert_eq!(s.store.gate_state().fail_streak, 2);
    }

    #[test]
    fn a_seen_job_stops_before_fetch() {
        let (_d, config) = setup(&[]);
        std::fs::write(config.state_dir.join("seen_jobs.txt"), format!("{ID}\n")).unwrap();
        let agent = FakeAgent {
            list: listing(),
            fetch: (0, report()),
            prompts: RefCell::default(),
        };
        let (push, desk) = (FakePush::default(), FakeDesktop::default());
        let out = service(&config, &agent, &push, &desk).run(false).unwrap();
        assert_eq!(agent.prompts.borrow().len(), 1);
        assert!(out.stdout.starts_with("No fresh jobs"));
        assert_eq!(push.0.borrow()[0].priority, "min", "quiet heartbeat");
    }

    #[test]
    fn the_daily_cap_and_the_lock_hold() {
        let (_d, config) = setup(&[("WATCHER_MAX_SCANS", "1")]);
        let agent = FakeAgent {
            list: "NO CANDIDATES".into(),
            fetch: (0, String::new()),
            prompts: RefCell::default(),
        };
        let (push, desk) = (FakePush::default(), FakeDesktop::default());
        let s = service(&config, &agent, &push, &desk);
        s.run(false).unwrap();
        s.run(false).unwrap();
        assert_eq!(agent.prompts.borrow().len(), 1, "second run over the cap");
        let lock = Lock::take(&config.state_dir).unwrap();
        assert!(Lock::take(&config.state_dir).is_none(), "a live lock blocks");
        drop(lock);
    }

    #[test]
    fn text_helpers_match_the_shell() {
        assert_eq!(
            fix_links(&format!("upwork.com/jobs/~{ID})")),
            format!("upwork.com/jobs/~02{ID})")
        );
        assert_eq!(
            fix_links(&format!("upwork.com/jobs/~02{ID}")),
            format!("upwork.com/jobs/~02{ID}")
        );
        assert_eq!(join_candidates("- CANDIDATE\n{\"a\":1}"), "CANDIDATE {\"a\":1}");
        let r = format!("FRESH MATCH\n\nT\nhttps://www.upwork.com/jobs/~02{ID}\nFRESH MATCH\nU\n");
        assert_eq!(reported_ids(&r), vec![ID.to_string()]);
        let parts = split_parts(&format!("x\n{}", report()));
        assert_eq!(parts.len(), 1);
        assert_eq!(
            parts[0].variants,
            vec![("PROPOSAL A:".to_string(), "Hello there\n".to_string())]
        );
        assert!(parts[0].summary.ends_with("Build a Django and React admin dashboard."));
    }
}
