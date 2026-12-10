//! Phase 5 commands: job boards, applications and outreach (was the Python scripts under
//! `upwork-watcher` with the same names).

use std::path::PathBuf;

use crate::{
    config::Config,
    error::AppResult,
    services::{
        board_feeds,
        company_brief::{self, Researcher},
        founders::{CliAgent, DiscordNote, Founders},
        auto_runner::{AutoRunner, LiveRunner, Runner},
        cv_tailor::Tailor,
        gh_apply::GhApply,
        review_agent,
        scout::{ClaudeRoutes, RouteAgent, Scout},
        llm::CliText,
        mail::{Gmail, Inbox, Mailer, Outgoing},
        mailbot, people,
        push::Ntfy,
        web::{PLAIN, SAFARI, Web},
    },
};

/// For commands that never send mail.
struct NoMail;

impl Mailer for NoMail {
    fn send(&self, _m: &Outgoing) -> Result<String, String> {
        Err("mail is not set up".into())
    }
}

/// `board_feeds.py`: free remote boards -> ntfy. `dry` prints and changes nothing.
pub fn boards(cfg: &Config, dry: bool) -> AppResult<i32> {
    let web = Web::new(SAFARI);
    let ntfy = Ntfy::from_config(cfg);
    board_feeds::run(
        &web,
        &ntfy,
        &cfg.state_dir.join("board_feeds-seen.json"),
        dry,
        chrono::Utc::now().timestamp(),
    );
    Ok(0)
}

/// A run lock shared with the Python script of the same name: `flock` on the same file, so the
/// two can never run at once while both exist. Held until the returned file is dropped.
fn flock(path: &str) -> Option<std::fs::File> {
    let f = std::fs::File::create(path).ok()?;
    f.try_lock().ok()?;
    Some(f)
}

/// The mtime-style lock the Python mailbot and scout use: a file younger than `max_age` means
/// another run is going.
struct AgeLock(&'static str);

impl AgeLock {
    fn take(path: &'static str, max_age: std::time::Duration) -> Option<Self> {
        let busy = std::fs::metadata(path)
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().unwrap_or_default() < max_age);
        if busy {
            return None;
        }
        std::fs::write(path, "").ok()?;
        Some(Self(path))
    }
}

impl Drop for AgeLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.0);
    }
}

fn gmail(cfg: &Config) -> Result<Gmail, String> {
    Gmail::from_env_file(&PathBuf::from(cfg.var("HOME", "")).join("Desktop/Development/applymail-go/.env"))
}

fn fail(e: String) -> AppResult<i32> {
    eprintln!("{e}");
    Ok(1)
}

/// `founders.py [outreach|prospect [seg]|replies|send ID|skip ID]`.
pub fn founders(cfg: &Config, cmd: &str, arg: Option<&str>) -> AppResult<i32> {
    let Some(_lock) = flock(&format!("/tmp/founders-{cmd}.lock")) else {
        eprintln!("another run is going");
        return Ok(1);
    };
    let g = match gmail(cfg) {
        Ok(g) => g,
        Err(e) => return fail(e),
    };
    let (agent, note, web) = (CliAgent::from_config(cfg), DiscordNote::from_config(cfg), Web::new(PLAIN));
    let f = Founders::new(cfg, &agent, &g, &note, &web);
    let res = match cmd {
        "send" => {
            println!("{}", f.send(arg.unwrap_or_default()));
            Ok(())
        }
        "skip" => {
            println!("{}", f.skip(arg.unwrap_or_default()));
            Ok(())
        }
        "prospect" => f.prospect(arg.and_then(|a| a.parse().ok())),
        "replies" => Inbox::open(&g).and_then(|mut inbox| {
            let r = f.replies(&mut inbox);
            inbox.logout();
            r
        }),
        _ => f.outreach(),
    };
    res.map_or_else(fail, |()| Ok(0))
}

/// `mailbot.py [init]`.
pub fn mailbot(cfg: &Config, init: bool) -> AppResult<i32> {
    let Some(_lock) = AgeLock::take("/tmp/mailbot.lock", std::time::Duration::from_secs(3600)) else {
        eprintln!("another run is going");
        return Ok(1);
    };
    let g = match gmail(cfg) {
        Ok(g) => g,
        Err(e) => return fail(e),
    };
    let (agent, note, web) = (CliAgent::from_config(cfg), DiscordNote::from_config(cfg), Web::new(PLAIN));
    let f = Founders::new(cfg, &agent, &g, &note, &web);
    let res = Inbox::open(&g).and_then(|mut inbox| {
        let r = mailbot::run(&f, &g.user, &mut inbox, init);
        inbox.logout();
        r
    });
    res.map_or_else(fail, |()| Ok(0))
}

/// `gh_apply.py find|send [--dry]|recheck|list`.
pub fn gh_apply(cfg: &Config, cmd: &str, dry: bool) -> AppResult<i32> {
    let (agent, note, plain_web, safari) = (CliAgent::from_config(cfg), DiscordNote::from_config(cfg), Web::new(PLAIN), Web::new(SAFARI));
    let mailer: Box<dyn Mailer> = match gmail(cfg) {
        Ok(g) => Box::new(g),
        Err(e) if cmd == "send" && !dry => return fail(e),
        Err(_) => Box::new(NoMail),
    };
    let f = Founders::new(cfg, &agent, mailer.as_ref(), &note, &plain_web);
    let fetch = |u: &str| people::fetch(&safari, u);
    let model = CliText::from_config(cfg);
    let researcher = Researcher {
        cache: cfg.state_dir.join("company-briefs.json"),
        catalog: company_brief::catalog_entries(&cfg.catalog),
        get: &fetch,
        model: &model,
    };
    let cv = tailor_for(cfg, &model);
    let gh = GhApply { f: &f, researcher: &researcher, cv: &cv, fetch: &fetch, http: &safari, gap: std::time::Duration::from_secs(60) };
    let res = match cmd {
        "find" => gh.find(),
        "recheck" => gh.recheck(),
        "send" => gh.send(dry),
        _ => {
            println!("{}", gh.list());
            Ok(())
        }
    };
    res.map_or_else(fail, |()| Ok(0))
}

/// Reads like the live runner, acts like nothing: no board marks, no email, no form window, no CV.
struct DryRunner<'a>(&'a LiveRunner<'a>);

impl Runner for DryRunner<'_> {
    fn get_json(&self, url: &str) -> Option<serde_json::Value> {
        self.0.get_json(url)
    }
    fn page_text(&self, url: &str) -> String {
        self.0.page_text(url)
    }
    fn page_links(&self, url: &str) -> (Option<String>, Option<String>) {
        self.0.page_links(url)
    }
    fn mark(&self, id: &str, status: &str, note: &str) {
        println!("dry: would mark {id} {status}: {note}");
    }
    fn send_email(&self, id: &str) -> String {
        println!("dry: would send draft {id}");
        "dry: not sent".into()
    }
    fn cv_for_draft(&self, _id: &str, _text: &str, _title: &str) -> String {
        "dry: no CV".into()
    }
    fn run_form(&self, id: &str, url: &str, _brief: &str) -> String {
        println!("dry: would fill {id} at {url}");
        "dry: form not opened".into()
    }
    fn jobs(&self) -> Result<Vec<serde_json::Map<String, serde_json::Value>>, String> {
        self.0.jobs()
    }
}

/// `auto_runner.py`; `--dry` reads only and logs to a temp copy of the outcome log.
pub fn auto_runner(cfg: &Config, dry: bool) -> AppResult<i32> {
    // a dry run takes no lock: it changes nothing a live run reads
    let _lock = if dry { None } else { AgeLock::take("/tmp/auto-runner.lock", std::time::Duration::from_secs(6 * 3600)) };
    if !dry && _lock.is_none() {
        eprintln!("another run is going");
        return Ok(1);
    }
    let web = Web::new("Mozilla/5.0");
    let cv_model = CliText::from_config(cfg);
    let cv = tailor_for(cfg, &cv_model);
    let live = LiveRunner {
        http: &web,
        client: reqwest::blocking::Client::new(),
        applymail: cfg.var("APPLYMAIL_URL", "http://127.0.0.1:8095"),
        applymail_token: cfg.var("APPLYMAIL_TOKEN", ""),
        apply_channel: cfg.var("APPLY_CHANNEL_ID", "0"),
        watcher_dir: cfg.watcher_dir.clone(),
        cv: if dry { None } else { Some(&cv) },
    };
    let log = cfg.state_dir.join("auto-runner.jsonl");
    let res = if dry {
        let tmp = std::env::temp_dir().join("auto-runner-dry.jsonl");
        if log.exists()
            && let Err(e) = std::fs::copy(&log, &tmp)
        {
            return fail(e.to_string());
        }
        let runner = DryRunner(&live);
        AutoRunner::new(tmp, &runner, None).run()
    } else {
        let safari = Web::new(SAFARI);
        let fetch = |u: &str| people::fetch(&safari, u);
        let model = CliText::from_config(cfg);
        let researcher = Researcher {
            cache: cfg.state_dir.join("company-briefs.json"),
            catalog: company_brief::catalog_entries(&cfg.catalog),
            get: &fetch,
            model: &model,
        };
        AutoRunner::new(log, &live, Some(&researcher)).run()
    };
    res.map_or_else(fail, |_| Ok(0))
}

/// Answers every scout question with "not asked", for dry runs.
struct NoRoutes;

impl RouteAgent for NoRoutes {
    fn ask(&self, _prompt: &str) -> Result<String, String> {
        Err("dry: agent not asked".into())
    }
}

/// `scout.py`; `--dry` asks no agent, changes nothing and logs to a temp copy.
pub fn scout(cfg: &Config, dry: bool) -> AppResult<i32> {
    let _lock = if dry { None } else { AgeLock::take("/tmp/scout.lock", std::time::Duration::from_secs(3 * 3600)) };
    if !dry && _lock.is_none() {
        eprintln!("another run is going");
        return Ok(1);
    }
    let web = Web::new("Mozilla/5.0");
    let live = LiveRunner {
        http: &web,
        client: reqwest::blocking::Client::new(),
        applymail: cfg.var("APPLYMAIL_URL", "http://127.0.0.1:8095"),
        applymail_token: cfg.var("APPLYMAIL_TOKEN", ""),
        apply_channel: cfg.var("APPLY_CHANNEL_ID", "0"),
        watcher_dir: cfg.watcher_dir.clone(),
        cv: None, // scout's forms upload the draft's CV as it is
    };
    let log = cfg.state_dir.join("scout.jsonl");
    let res = if dry {
        let tmp = std::env::temp_dir().join("scout-dry.jsonl");
        if log.exists()
            && let Err(e) = std::fs::copy(&log, &tmp)
        {
            return fail(e.to_string());
        }
        Scout { log: tmp, runner: &DryRunner(&live), agent: &NoRoutes }.run()
    } else {
        let agent = ClaudeRoutes { bin: cfg.var("CLAUDE_BIN", "claude") };
        Scout { log, runner: &live, agent: &agent }.run()
    };
    res.map_or_else(fail, |_| Ok(0))
}

/// `review_agent.py`; `--dry` prints what the model would get and changes nothing.
pub fn review_agent(cfg: &Config, dry: bool) -> AppResult<i32> {
    if dry {
        let new = review_agent::new_runs(&cfg.state_dir);
        let p = review_agent::prompt(&cfg.watcher_dir, &new);
        println!("{} new runs, prompt {} chars", new.len(), p.chars().count());
        if let Some(path) = cfg.env.get("REVIEW_PROMPT_OUT") {
            let _ = std::fs::write(path, p);
        }
        return Ok(0);
    }
    let model = CliText::from_config(cfg);
    let channel = DiscordNote::new(&cfg.var("APPLY_CHANNEL_ID", ""), &cfg.var("DISCORD_BOT_TOKEN", ""));
    review_agent::run(&cfg.watcher_dir, &model, &channel).map_or_else(fail, |()| Ok(0))
}

/// The CV builder: facts from the site's roles.json, PDFs where applymail may attach them.
fn tailor_for<'a>(cfg: &Config, model: &'a dyn crate::services::llm::TextModel) -> Tailor<'a> {
    let roles = cfg.var(
        "CV_ROLES_FILE",
        &format!("{}/Desktop/AI-ML/my-portfolio-company-web/shabeebhasan.github.io/scripts/resume-data/roles.json", cfg.var("HOME", "")),
    );
    Tailor { roles_file: roles.into(), out_dir: cfg.watcher_dir.join("resume/out/tailored"), model: Some(model) }
}
