//! Command-line entry points with the same contracts as the Python scripts they replace,
//! so `check.sh` can call either. Thin: read inputs, call a service, print, set the exit code.

use std::{io::Read, path::Path};

use chrono::{Local, Utc};

use crate::{
    config::Config,
    error::AppResult,
    repositories::StateStore,
    services::{
        prefilter, report, scan_gate,
        scoring::Semantic,
        semantic::{Embedder, Model2Vec},
    },
};

/// The embedding model, or None when it is not on disk (keyword rules still work).
pub fn embedder(config: &Config) -> Option<Model2Vec> {
    let path = config.model_path.as_ref()?;
    Model2Vec::load(path).map_err(|e| eprintln!("semantic match off: {e}")).ok()
}

/// `scan_gate.py check`: exit 0 = scan now, 1 = skip. The reason goes to `state/scan-gate.log`.
pub fn gate_check(config: &Config) -> AppResult<i32> {
    let store = StateStore::new(&config.state_dir);
    Ok(if scan_gate::check(config, &store, &Local::now().fixed_offset())? {
        0
    } else {
        1
    })
}

/// `scan_gate.py record RC`: after a scan, with check.sh's exit code.
pub fn gate_record(config: &Config, rc: i64) -> AppResult<i32> {
    scan_gate::finish(config, &StateStore::new(&config.state_dir), &Local::now().fixed_offset(), rc)?;
    Ok(0)
}

pub fn gate_plan(config: &Config) -> AppResult<i32> {
    let store = StateStore::new(&config.state_dir);
    let times = scan_gate::relevant_times(&store.archive_rows());
    println!(
        "{}",
        scan_gate::plan(
            &Local::now().fixed_offset(),
            &times,
            config.max_scans,
            &scan_gate::Rules::from(config)
        )
    );
    Ok(0)
}

/// `prefilter.py <list-output> <seen-file> <checked-file>`: survivors on stdout, summary on stderr.
pub fn prefilter(config: &Config, listing: &Path, seen: &Path, checked: &Path) -> AppResult<i32> {
    let model = embedder(config);
    let out = prefilter::run(
        listing,
        seen,
        checked,
        &prefilter::Rules::from(config),
        model.as_ref().map(|m| m as &dyn Embedder),
        Utc::now(),
    )?;
    for line in out.survivors {
        println!("{line}");
    }
    eprintln!("{}", out.summary);
    Ok(0)
}

/// `job_scoring.py <archive.json>`: report on stdin, ranked blocks on stdout, scores saved to the archive.
pub fn score(config: &Config, archive: &Path) -> AppResult<i32> {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input)?;
    if !report::has_matches(&input) {
        print!("{input}");
        return Ok(0);
    }
    let catalog = std::fs::read_to_string(&config.catalog).ok();
    let listing = StateStore::new(&config.state_dir).candidate_facts();
    let model = embedder(config);
    let semantic = model.as_ref().map(|m| Semantic::new(m, catalog.as_deref()));
    let ctx = report::Context {
        catalog: catalog.as_deref(),
        listing: &listing,
        semantic: semantic.as_ref(),
        now: Utc::now(),
    };
    let (output, ranked) = report::score_report(&input, &ctx, config.score_min);
    if let Some(dir) = archive.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(archive, serde_json::to_string_pretty(&ranked)?)?;
    print!("{output}");
    Ok(0)
}

/// `check.sh`: one watcher run. launchd sets SCHEDULED_SCAN=1 so the gate decides; a manual run skips it.
pub fn scan() -> AppResult<i32> {
    use crate::services::{agent::CliAgent, push, scan::ScanService};
    let config = Config::load_shell();
    let agent = CliAgent::from_config(&config);
    let ntfy = push::Ntfy::from_config(&config);
    let desktop = push::MacDesktop::from_config(&config);
    let model = embedder(&config);
    let service = ScanService {
        config: &config,
        store: StateStore::new(&config.state_dir),
        agent: &agent,
        push: &ntfy,
        desktop: &desktop,
        embedder: model.as_ref().map(|m| m as &dyn Embedder),
        has_claude: agent.has_claude(),
    };
    let out = service.run(config.is("SCHEDULED_SCAN", "1", "0"))?;
    print!("{}", out.stdout);
    Ok(out.rc)
}

fn stdin_text() -> AppResult<String> {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input)?;
    Ok(input)
}

/// `draft_codex.py <report.md>`: drafts A and B under every FRESH MATCH block, written back in place.
pub fn draft(config: &Config, report: &Path) -> AppResult<i32> {
    use crate::services::{drafting::Drafter, llm::CliText};
    let body = std::fs::read_to_string(report)?;
    let model = embedder(config);
    let text = CliText::from_config(config);
    let drafter = Drafter::new(config, &text, model.as_ref().map(|m| m as &dyn Embedder));
    let out = drafter.draft_report(&body);
    if out != body {
        std::fs::write(report, out)?;
    }
    Ok(0)
}

/// Catalog entries that fit the job on stdin, best first: `ID score` per line.
pub fn candidates(config: &Config, k: usize) -> AppResult<i32> {
    use crate::services::{drafting::Drafter, llm::CliText};
    let job = stdin_text()?;
    let model = embedder(config);
    let text = CliText::from_config(config);
    let drafter = Drafter::new(config, &text, model.as_ref().map(|m| m as &dyn Embedder));
    for c in drafter.pick_candidates(&job, k) {
        println!("{} {}", c.id, c.score);
    }
    Ok(0)
}

/// The phrase the client asked proposals to start with (empty line when none).
pub fn opening() -> AppResult<i32> {
    println!("{}", crate::services::drafting::client_opening(&stdin_text()?));
    Ok(0)
}

/// `proposal_lint.check`: one problem per line; exit 1 when there are any.
pub fn lint(opening: Option<&str>) -> AppResult<i32> {
    let issues = crate::services::lint::check(&stdin_text()?, opening);
    for i in &issues {
        println!("{i}");
    }
    Ok(if issues.is_empty() { 0 } else { 1 })
}

/// Catalog ids a draft on stdin cites.
pub fn cited(config: &Config) -> AppResult<i32> {
    let entries = crate::services::catalog::entries(&std::fs::read_to_string(&config.catalog).unwrap_or_default());
    for id in crate::services::drafting::cited_ids(&entries, &stdin_text()?) {
        println!("{id}");
    }
    Ok(0)
}

/// `proposal_tracker.py`: daily, read only.
pub fn tracker(config: &Config, offline: bool) -> AppResult<i32> {
    use crate::services::tracker::Tracker;
    let (token, channel) = (config.var("DISCORD_BOT_TOKEN", ""), config.var("DISCORD_CHANNEL_ID", ""));
    let home = config.var("HOME", "");
    let t = Tracker {
        store: StateStore::new(&config.state_dir),
        claude_bin: config.var("CLAUDE_BIN", &format!("{home}/.local/bin/claude")),
        path: format!("{home}/.local/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin"),
        discord: (!token.is_empty() && !channel.is_empty()).then_some((token.as_str(), channel.as_str())),
    };
    print!("{}", if offline { t.report_only()? } else { t.run()? });
    Ok(0)
}
