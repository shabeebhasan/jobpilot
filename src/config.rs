//! Every setting and threshold. Names and defaults match the Python watcher's environment variables,
//! so both read the same `.env` while they run side by side.

use std::{collections::HashMap, path::PathBuf};

/// Scan gate: minutes between pacing steps and the backoff after failed scans.
pub const GATE_STEP_MIN: i64 = 10;
pub const GATE_HISTORY_DAYS: i64 = 28;
pub const GATE_FAIL_BACKOFF_MIN: [i64; 4] = [30, 60, 120, 240];
pub const GATE_LOG_KEEP: usize = 499;

/// Prefilter: only jobs clearly far from his skills are dropped by meaning.
pub const SEMANTIC_MIN: f32 = 0.12;
/// Characters of a job post given to the embedding model.
pub const EMBED_CHARS: usize = 4000;
pub const CANDIDATE_FACTS_KEEP: usize = 500;

pub const SCORE_VERSION: &str = "2.2";

#[derive(Clone, Debug)]
pub struct Config {
    pub watcher_dir: PathBuf,
    pub state_dir: PathBuf,
    pub catalog: PathBuf,
    pub model_path: Option<PathBuf>,
    // prefilter
    pub max_age_min: f64,
    pub max_proposals: i64,
    pub min_proposals: i64,
    pub require_metadata: bool,
    pub country_filter: bool,
    pub proposal_filter: bool,
    pub outside_asia: bool,
    pub fetch_limit: usize,
    // scoring
    pub score_min: f64,
    // scan gate
    pub gate_min_gap_min: f64,
    pub gate_max_gap_min: f64,
    pub gate_active_share: f64,
    pub gate_min_jobs: f64,
    pub max_scans: i64,
    /// Gate decisions log; a shadow run writes to its own file.
    pub gate_log: String,
    /// Every variable as loaded, for the scan driver's many optional switches.
    pub env: HashMap<String, String>,
}

impl Config {
    /// Process environment first, then the watcher's `.env` for anything not set.
    pub fn load() -> Self {
        let home = std::env::var("HOME").unwrap_or_default();
        let dir = std::env::var("WATCHER_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from(&home).join("growth-stack/upwork-watcher"));
        let mut env = std::fs::read_to_string(dir.join(".env"))
            .map(|t| parse_env(&t))
            .unwrap_or_default();
        env.extend(std::env::vars());
        Self::from_map(&env, dir, &home)
    }

    /// As check.sh saw it: it sourced `.env` after the process environment, so `.env` wins.
    pub fn load_shell() -> Self {
        let home = std::env::var("HOME").unwrap_or_default();
        let dir = std::env::var("WATCHER_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from(&home).join("growth-stack/upwork-watcher"));
        let mut env: HashMap<String, String> = std::env::vars().collect();
        env.extend(
            std::fs::read_to_string(dir.join(".env"))
                .map(|t| parse_env(&t))
                .unwrap_or_default(),
        );
        Self::from_map(&env, dir, &home)
    }

    pub fn from_map(env: &HashMap<String, String>, watcher_dir: PathBuf, home: &str) -> Self {
        let num = |k: &str, d: f64| env.get(k).and_then(|v| v.trim().parse::<f64>().ok()).unwrap_or(d);
        let int = |k: &str, d: i64| env.get(k).and_then(|v| v.trim().parse::<i64>().ok()).unwrap_or(d);
        let flag = |k: &str, d: bool| env.get(k).map_or(d, |v| v.trim() == "1");
        let model_path = env
            .get("MODEL2VEC_PATH")
            .map(PathBuf::from)
            .or_else(|| hf_snapshot(home, "minishlab/potion-base-8M"));
        Self {
            state_dir: watcher_dir.join("state"),
            catalog: watcher_dir.join("profile/17-project-catalog.md"),
            watcher_dir,
            model_path,
            max_age_min: num("UPWORK_MAX_AGE_MIN", 30.0),
            max_proposals: int("UPWORK_MAX_PROPOSALS", 15),
            min_proposals: int("UPWORK_MIN_PROPOSALS", 0),
            require_metadata: flag("UPWORK_REQUIRE_METADATA", false),
            country_filter: flag("UPWORK_COUNTRY_FILTER", true),
            proposal_filter: flag("UPWORK_PROPOSAL_FILTER", true),
            outside_asia: flag("UPWORK_OUTSIDE_ASIA", false),
            fetch_limit: int("UPWORK_FETCH_LIMIT", 0).max(0) as usize,
            score_min: num("UPWORK_SCORE_MIN", 50.0),
            gate_min_gap_min: num("GATE_MIN_GAP_MIN", 20.0),
            gate_max_gap_min: num("GATE_MAX_GAP_MIN", 180.0),
            gate_active_share: num("GATE_ACTIVE_SHARE", 0.75),
            gate_min_jobs: num("GATE_MIN_JOBS", 1.0),
            max_scans: int("WATCHER_MAX_SCANS", 24),
            gate_log: env.get("GATE_LOG_NAME").cloned().unwrap_or_else(|| "scan-gate.log".into()),
            env: env.clone(),
        }
    }

    /// `${KEY:-default}` in bash: unset or empty gives the default.
    /// A personal value (email, phone, account id) kept out of the code: process env, then the watcher's `.env`.
    pub fn private(key: &str) -> String {
        Self::load().var(key, "")
    }

    pub fn var(&self, key: &str, default: &str) -> String {
        self.env
            .get(key)
            .filter(|v| !v.is_empty())
            .cloned()
            .unwrap_or_else(|| default.to_string())
    }

    /// A switch that is on unless set to something other than the default, as the shell script tested it.
    pub fn is(&self, key: &str, value: &str, default: &str) -> bool {
        self.var(key, default) == value
    }

    /// Defaults with a given watcher folder: for tests.
    pub fn for_dir(dir: PathBuf) -> Self {
        Self {
            model_path: None,
            ..Self::from_map(&HashMap::new(), dir, "")
        }
    }
}

pub fn parse_env(text: &str) -> HashMap<String, String> {
    text.lines()
        .filter_map(|l| {
            let l = l.trim().strip_prefix("export ").unwrap_or(l.trim());
            if l.starts_with('#') {
                return None;
            }
            let (k, v) = l.split_once('=')?;
            Some((
                k.trim().to_string(),
                v.trim().trim_matches(|c| c == '"' || c == '\'').to_string(),
            ))
        })
        .collect()
}

/// The local Hugging Face cache folder of a model, as the Python watcher downloaded it.
fn hf_snapshot(home: &str, repo: &str) -> Option<PathBuf> {
    let snaps = PathBuf::from(home)
        .join(".cache/huggingface/hub")
        .join(format!("models--{}", repo.replace('/', "--")))
        .join("snapshots");
    std::fs::read_dir(snaps)
        .ok()?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .find(|p| p.join("model.safetensors").exists())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_values_and_defaults() {
        let env = parse_env("# c\nUPWORK_MAX_PROPOSALS=20\nexport UPWORK_COUNTRY_FILTER='0'\nGATE_ACTIVE_SHARE=0.6\n");
        let c = Config::from_map(&env, PathBuf::from("/w"), "");
        assert_eq!(c.max_proposals, 20);
        assert!(!c.country_filter);
        assert!(c.proposal_filter);
        assert_eq!(c.gate_active_share, 0.6);
        assert_eq!(c.max_scans, 24);
        assert_eq!(c.state_dir, PathBuf::from("/w/state"));
    }
}
