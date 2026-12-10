use std::path::PathBuf;

use clap::{Parser, Subcommand};
use jobpilot::{config::Config, controllers::cli_controller as cli};

#[derive(Parser)]
#[command(
    name = "jobpilot",
    about = "Upwork job watcher. Finds and ranks jobs; never submits anything."
)]
struct Args {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Scan gate: should a scheduled scan run now?
    Gate {
        #[command(subcommand)]
        action: GateCmd,
    },
    /// Drop seen, old, crowded and unrelated jobs before the FETCH step
    Prefilter {
        listing: PathBuf,
        seen: PathBuf,
        checked: PathBuf,
    },
    /// Write drafts A and B into a scan report, in place
    Draft { report: PathBuf },
    /// Catalog projects that fit the job on stdin, best first
    Candidates {
        #[arg(short, default_value_t = 6)]
        k: usize,
    },
    /// The phrase the job on stdin asks proposals to start with
    Opening,
    /// Check the draft on stdin; exit 1 with one problem per line
    Lint {
        #[arg(long)]
        opening: Option<String>,
    },
    /// Catalog ids the draft on stdin cites
    Cited,
    /// Which proposals clients opened (daily, read only)
    Tracker {
        /// only rebuild the report from stored data
        #[arg(long)]
        offline: bool,
    },
    /// One watcher run (replaces check.sh): LIST, prefilter, FETCH, score, report, push
    Scan,
    /// Score and rank a FETCH report read from stdin; scores go to ARCHIVE
    Score { archive: PathBuf },
    /// Free remote job boards (Remote OK, We Work Remotely, Arc.dev) -> ntfy; never applies
    Boards {
        /// print matches, push nothing, mark nothing seen
        #[arg(long)]
        dry: bool,
    },
    /// Client outreach: outreach (default), prospect [SEG], replies, send ID, skip ID
    Founders { cmd: Option<String>, arg: Option<String> },
    /// Answer simple work mail; `init` marks the inbox as seen
    Mailbot { init: Option<String> },
    /// GitHub-sourced applications: find, send [--dry], recheck, list
    GhApply {
        cmd: Option<String>,
        #[arg(long)]
        dry: bool,
    },
    /// Apply to new Jobs Board jobs; --dry reads only
    AutoRunner {
        #[arg(long)]
        dry: bool,
    },
    /// Find how to apply to jobs with no company form; --dry asks no agent and changes nothing
    Scout {
        #[arg(long)]
        dry: bool,
    },
    /// Review the auto-apply runs and post a report; --dry only builds the prompt
    ReviewAgent {
        #[arg(long)]
        dry: bool,
    },
    /// The Discord bot: job threads, drafts on request, previews; submits only on his Confirm
    Bot {
        /// connect beside the live bot and only log what this one would do
        #[arg(long)]
        observe: bool,
    },
}

#[derive(Subcommand)]
enum GateCmd {
    /// exit 0 = scan now, 1 = skip
    Check,
    /// after a scan, with its exit code
    Record {
        #[arg(default_value_t = 0, allow_negative_numbers = true)]
        rc: i64,
    },
    /// today's hourly table and the next likely scans
    Plan,
}

fn main() {
    // ring is the only TLS backend compiled in (HTTP, Discord gateway, IMAP, SMTP)
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let config = Config::load();
    let result = match Args::parse().cmd {
        Cmd::Gate { action: GateCmd::Check } => cli::gate_check(&config),
        Cmd::Gate {
            action: GateCmd::Record { rc },
        } => cli::gate_record(&config, rc),
        Cmd::Gate { action: GateCmd::Plan } => cli::gate_plan(&config),
        Cmd::Prefilter { listing, seen, checked } => cli::prefilter(&config, &listing, &seen, &checked),
        Cmd::Score { archive } => cli::score(&config, &archive),
        Cmd::Scan => cli::scan(),
        Cmd::Founders { cmd, arg } => {
            jobpilot::controllers::apply_controller::founders(&config, cmd.as_deref().unwrap_or("outreach"), arg.as_deref())
        }
        Cmd::Mailbot { init } => jobpilot::controllers::apply_controller::mailbot(&config, init.as_deref() == Some("init")),
        Cmd::GhApply { cmd, dry } => jobpilot::controllers::apply_controller::gh_apply(&config, cmd.as_deref().unwrap_or("list"), dry),
        Cmd::AutoRunner { dry } => jobpilot::controllers::apply_controller::auto_runner(&config, dry),
        Cmd::Scout { dry } => jobpilot::controllers::apply_controller::scout(&config, dry),
        Cmd::ReviewAgent { dry } => jobpilot::controllers::apply_controller::review_agent(&config, dry),
        Cmd::Boards { dry } => jobpilot::controllers::apply_controller::boards(&config, dry),
        Cmd::Bot { observe } => jobpilot::controllers::discord_controller::run(config.clone(), observe),
        Cmd::Draft { report } => cli::draft(&config, &report),
        Cmd::Candidates { k } => cli::candidates(&config, k),
        Cmd::Opening => cli::opening(),
        Cmd::Lint { opening } => cli::lint(opening.as_deref()),
        Cmd::Cited => cli::cited(&config),
        Cmd::Tracker { offline } => cli::tracker(&config, offline),
    };
    match result {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("jobpilot: {e}");
            std::process::exit(2);
        }
    }
}
