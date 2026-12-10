//! Decides whether a scheduled Upwork scan is worth a Claude call right now. All local, no LLM.
//!
//! 1. Posting pattern: relevant jobs per hour of day and weekday, from the last 28 days of the archive.
//! 2. Live correction: jobs in the 3 hours before the last good scan against the pattern (0.5x to 2x).
//! 3. Quiet hours: only the busiest hours that hold `active_share` of the day's postings get scans.
//! 4. Pacing: the scans left today are spread over the active volume left today.
//! 5. Guards: minimum gap, backoff after failed scans, Claude cooldown, daily cap.

use chrono::{DateTime, Datelike, Duration, FixedOffset, Timelike};

use crate::{
    config::{Config, GATE_FAIL_BACKOFF_MIN, GATE_HISTORY_DAYS, GATE_STEP_MIN},
    error::AppResult,
    models::{ArchiveRow, GateState},
    repositories::StateStore,
    services::{patterns, prefilter::parse_iso},
    support::py_str,
};

pub type Time = DateTime<FixedOffset>;

#[derive(Clone, Debug)]
pub struct Rules {
    pub min_gap_min: f64,
    pub max_gap_min: f64,
    pub active_share: f64,
    pub min_jobs: f64,
}

impl From<&Config> for Rules {
    fn from(c: &Config) -> Self {
        Self {
            min_gap_min: c.gate_min_gap_min,
            max_gap_min: c.gate_max_gap_min,
            active_share: c.gate_active_share,
            min_jobs: c.gate_min_jobs,
        }
    }
}

/// Expected relevant jobs per hour for each (weekday, hour), the mean, and the quiet hours.
#[derive(Clone, Debug)]
pub struct Model {
    pub rate: [[f64; 24]; 7],
    pub mean: f64,
    pub quiet: [bool; 24],
}

impl Model {
    pub fn rate_at(&self, t: &Time) -> f64 {
        self.rate[t.weekday().num_days_from_monday() as usize][t.hour() as usize]
    }

    pub fn quiet_hours(&self) -> Vec<u32> {
        (0..24).filter(|h| self.quiet[*h as usize]).collect()
    }
}

/// Post times of the relevant archived jobs (any age); `window` then keeps the last 28 days.
pub fn relevant_times(rows: &[ArchiveRow]) -> Vec<Time> {
    rows.iter()
        .filter(|r| {
            let s = |v: &serde_json::Value| if v.is_null() { String::new() } else { py_str(Some(v)) };
            patterns::relevant(&format!("{} {}", s(&r.title), s(&r.snippet)))
        })
        .filter_map(|r| r.published.as_str().and_then(parse_iso))
        .collect()
}

pub fn window(times: &[Time], now: &Time) -> Vec<Time> {
    let start = *now - Duration::days(GATE_HISTORY_DAYS);
    times
        .iter()
        .filter(|t| start <= **t && **t <= *now)
        .map(|t| t.with_timezone(&now.timezone()))
        .collect()
}

pub fn build_model(times: &[Time], now: &Time, active_share: f64) -> Model {
    let Some(first) = times.iter().min() else {
        return Model {
            rate: [[1.0; 24]; 7],
            mean: 1.0,
            quiet: [false; 24],
        };
    };
    let days = ((*now - *first).num_milliseconds() as f64 / 86_400_000.0).max(1.0);
    let mut raw = [0.0; 24];
    for t in times {
        raw[t.hour() as usize] += 1.0;
    }
    let raw = raw.map(|h| h / days);
    let hour: [f64; 24] = std::array::from_fn(|h| 0.25 * raw[(h + 23) % 24] + 0.5 * raw[h] + 0.25 * raw[(h + 1) % 24]);

    // weekday factor, shrunk halfway to 1 because the archive's coverage per weekday is uneven
    let mut occurrences = [0u32; 7];
    let mut d = first.date_naive();
    while d <= now.date_naive() {
        occurrences[d.weekday().num_days_from_monday() as usize] += 1;
        d = d.succ_opt().expect("date in range");
    }
    let mut per_wd = [0.0; 7];
    for t in times {
        per_wd[t.weekday().num_days_from_monday() as usize] += 1.0;
    }
    let wd_rate: [f64; 7] = std::array::from_fn(|i| {
        if occurrences[i] > 0 {
            per_wd[i] / occurrences[i] as f64
        } else {
            0.0
        }
    });
    let known: Vec<f64> = (0..7).filter(|i| occurrences[*i] > 0).map(|i| wd_rate[i]).collect();
    let mean_wd = if !known.is_empty() && known.iter().sum::<f64>() != 0.0 {
        known.iter().sum::<f64>() / known.len() as f64
    } else {
        1.0
    };
    let factor: [f64; 7] = std::array::from_fn(|i| {
        if occurrences[i] > 0 {
            0.5 + 0.5 * (wd_rate[i] / mean_wd)
        } else {
            1.0
        }
    });
    let rate = std::array::from_fn(|d| std::array::from_fn(|h| hour[h] * factor[d]));

    let sum: f64 = hour.iter().sum();
    let mean = if sum / 24.0 != 0.0 { sum / 24.0 } else { 1.0 };
    // active hours: the busiest hours that together hold `active_share` of the day's postings
    let total = if sum != 0.0 { sum } else { 1.0 };
    let mut order: Vec<usize> = (0..24).collect();
    order.sort_by(|a, b| hour[*b].partial_cmp(&hour[*a]).unwrap_or(std::cmp::Ordering::Equal));
    let (mut quiet, mut acc) = ([true; 24], 0.0);
    for h in order {
        if acc >= active_share * total {
            break;
        }
        quiet[h] = false;
        acc += hour[h];
    }
    Model { rate, mean, quiet }
}

/// Expected relevant jobs posted between `start` and `end`, leaving out `skip` hours.
pub fn expected(model: &Model, start: Time, end: Time, ratio: f64, skip: Option<&[bool; 24]>) -> f64 {
    let (mut total, mut t) = (0.0, start);
    let step = Duration::minutes(GATE_STEP_MIN);
    while t < end {
        let s = step.min(end - t);
        if !skip.is_some_and(|q| q[t.hour() as usize]) {
            total += model.rate_at(&t) * ratio * s.num_milliseconds() as f64 / 3_600_000.0;
        }
        t += s;
    }
    total
}

pub fn live_ratio(times: &[Time], model: &Model, state: &GateState, now: &Time) -> f64 {
    let Some(last_ok) = state.last_ok.as_deref().and_then(parse_iso) else {
        return 1.0;
    };
    if *now - last_ok > Duration::hours(2) {
        return 1.0;
    }
    let start = last_ok - Duration::hours(3);
    let seen = times.iter().filter(|t| start <= **t && **t <= last_ok).count() as f64;
    let exp = expected(model, start, last_ok, 1.0, None);
    if exp < 1.0 { 1.0 } else { (seen / exp).clamp(0.5, 2.0) }
}

/// The inputs of one decision besides the clock.
pub struct Situation<'a> {
    pub times: &'a [Time],
    pub state: &'a GateState,
    pub used: i64,
    pub cap: i64,
    pub cooling: bool,
    pub live: bool,
}

/// `(run, reason)`.
pub fn decide(now: &Time, s: &Situation, rules: &Rules) -> (bool, String) {
    let times = window(s.times, now);
    let model = build_model(&times, now, rules.active_share);
    let ratio = if s.live {
        live_ratio(&times, &model, s.state, now)
    } else {
        1.0
    };
    let rate_now = model.rate_at(now) * ratio;
    let last = s.state.last_run.as_deref().and_then(parse_iso);
    let gap = last.map(|l| (*now - l).num_milliseconds() as f64 / 60_000.0);
    let tag = format!(
        "rate {rate_now:.1}/h (mean {:.1}, live x{ratio:.2}), scans {}/{}",
        model.mean, s.used, s.cap
    );

    if s.cooling {
        return (false, format!("Claude usage limit cooldown; {tag}"));
    }
    if s.used >= s.cap {
        return (false, format!("daily cap reached; {tag}"));
    }
    if let Some(g) = gap.filter(|_| s.state.fail_streak > 0) {
        let streak = s.state.fail_streak;
        let wait = GATE_FAIL_BACKOFF_MIN[(streak.min(GATE_FAIL_BACKOFF_MIN.len() as i64) - 1) as usize];
        if g < wait as f64 {
            return (
                false,
                format!("backing off after {streak} failed scan(s), {g:.0}/{wait} min; {tag}"),
            );
        }
    }
    if let Some(g) = gap.filter(|g| *g < rules.min_gap_min) {
        return (false, format!("last scan {g:.0} min ago; {tag}"));
    }
    if model.quiet[now.hour() as usize] {
        return (false, format!("quiet hour; {tag}"));
    }
    let (Some(last), Some(gap)) = (last, gap) else {
        return (true, format!("first scan; {tag}"));
    };
    let midnight = (*now + Duration::days(1))
        .with_hour(0)
        .and_then(|t| t.with_minute(0))
        .and_then(|t| t.with_second(0))
        .and_then(|t| t.with_nanosecond(0))
        .expect("valid midnight");
    let left = expected(&model, *now, midnight, ratio, Some(&model.quiet));
    let share = rules.min_jobs.max(left / (s.cap - s.used).max(1) as f64);
    let new = expected(&model, last, *now, ratio, None);
    if new >= share {
        return (true, format!("~{new:.1} new jobs since last scan (need {share:.1}); {tag}"));
    }
    if gap >= rules.max_gap_min {
        return (true, format!("{gap:.0} min since last scan; {tag}"));
    }
    (
        false,
        format!("~{new:.1} new jobs since last scan, waiting for {share:.1}; {tag}"),
    )
}

/// After a scan: remember when it ran and whether it worked.
pub fn record(state: &mut GateState, now: &Time, rc: i64) {
    let stamp = now.format("%Y-%m-%dT%H:%M:%S%:z").to_string();
    state.last_run = Some(stamp.clone());
    if rc == 0 {
        state.last_ok = Some(stamp);
        state.fail_streak = 0;
    } else {
        state.fail_streak += 1;
    }
}

/// Today's hourly table and the scans the next 24 hours would likely get.
pub fn plan(now: &Time, all_times: &[Time], cap: i64, rules: &Rules) -> String {
    let times = window(all_times, now);
    let model = build_model(&times, now, rules.active_share);
    let quiet: Vec<String> = model.quiet_hours().iter().map(|h| format!("{h:02}")).collect();
    let mut out = format!(
        "{} relevant jobs in the last {GATE_HISTORY_DAYS} days, mean {:.1}/h, quiet hours {}, cap {cap} scans/day\n",
        times.len(),
        model.mean,
        quiet.join(", ")
    );
    for h in 0..24u32 {
        let t = now.with_hour(h).and_then(|t| t.with_minute(0)).expect("valid hour");
        let r = model.rate_at(&t);
        out += &format!(
            "{h:02}:00  {r:4.1}/h  {}  {}\n",
            if model.quiet[h as usize] { "quiet" } else { "scan " },
            "#".repeat((r * 6.0) as usize)
        );
    }
    // simulate the next 24 hours, assuming every scan succeeds and the live rate matches the pattern
    let (mut state, mut used, mut runs) = (GateState::default(), 0, Vec::new());
    let mut t = now.with_second(0).and_then(|t| t.with_nanosecond(0)).expect("valid time");
    let end = t + Duration::days(1);
    while t < end {
        if t.date_naive() != (t - Duration::minutes(GATE_STEP_MIN)).date_naive() {
            used = 0;
        }
        let sit = Situation {
            times: all_times,
            state: &state,
            used,
            cap,
            cooling: false,
            live: false,
        };
        if decide(&t, &sit, rules).0 {
            runs.push(t.format("%H:%M").to_string());
            used += 1;
            let stamp = t.to_rfc3339();
            state = GateState {
                last_run: Some(stamp.clone()),
                last_ok: Some(stamp),
                fail_streak: 0,
            };
        }
        t += Duration::minutes(GATE_STEP_MIN);
    }
    out += &format!("\nnext 24h: about {} scans\n{}", runs.len(), runs.join(" "));
    out
}

/// One gate decision against the live state, logged to the gate log. true = scan now.
pub fn check(config: &Config, store: &StateStore, now: &Time) -> AppResult<bool> {
    let times = relevant_times(&store.archive_rows());
    let state = store.gate_state();
    let cooling = store.cooldown_until("claude") > now.timestamp() as f64;
    let sit = Situation {
        times: &times,
        state: &state,
        used: store.scans_on(&now.format("%Y-%m-%d").to_string()),
        cap: config.max_scans,
        cooling,
        live: true,
    };
    let (run, reason) = decide(now, &sit, &Rules::from(config));
    store.rolling_log(
        &config.gate_log,
        &format!(
            "{} {}{reason}",
            now.format("%Y-%m-%d %H:%M"),
            if run { "SCAN  " } else { "skip  " }
        ),
    )?;
    Ok(run)
}

/// After a scan: remember how it ended (for pacing and backoff) and log it.
pub fn finish(config: &Config, store: &StateStore, now: &Time, rc: i64) -> AppResult<()> {
    let mut state = store.gate_state();
    record(&mut state, now, rc);
    store.save_gate_state(&state)?;
    let tail = if rc != 0 {
        format!(", failed scans in a row: {}", state.fail_streak)
    } else {
        String::new()
    };
    store.rolling_log(
        &config.gate_log,
        &format!("{} done  exit={rc}{tail}", now.format("%Y-%m-%d %H:%M")),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn pkt() -> FixedOffset {
        FixedOffset::east_opt(5 * 3600).unwrap()
    }

    /// Synthetic archive: 6 relevant jobs in each busy hour (19..24), 1 in the others, 21 days.
    fn archive(now: &Time) -> Vec<ArchiveRow> {
        let mut rows = Vec::new();
        for d in 1..=21 {
            let day = (*now - Duration::days(d)).with_minute(0).unwrap();
            for h in 0..24 {
                for k in 0..(if (19..24).contains(&h) { 6 } else { 1 }) {
                    let t = day.with_hour(h).unwrap().with_minute((k * 7) % 60).unwrap();
                    rows.push(serde_json::from_value(serde_json::json!({"title": "Python FastAPI developer", "snippet": "", "published": t.to_utc().to_rfc3339()})).unwrap());
                }
            }
        }
        rows
    }

    struct Fx {
        now: Time,
        times: Vec<Time>,
    }

    fn fx() -> Fx {
        let now = pkt().with_ymd_and_hms(2026, 12, 9, 21, 0, 0).unwrap(); // a Wednesday evening
        Fx {
            times: relevant_times(&archive(&now)),
            now,
        }
    }

    fn state(now: &Time, minutes_ago: i64, fail: i64) -> GateState {
        let t = (*now - Duration::minutes(minutes_ago)).to_rfc3339();
        GateState {
            last_run: Some(t.clone()),
            last_ok: Some(t),
            fail_streak: fail,
        }
    }

    fn rules() -> Rules {
        Rules::from(&Config::for_dir("/tmp/none".into()))
    }

    fn run(f: &Fx, now: &Time, st: &GateState, used: i64, cooling: bool) -> (bool, String) {
        decide(
            now,
            &Situation {
                times: &f.times,
                state: st,
                used,
                cap: 26,
                cooling,
                live: true,
            },
            &rules(),
        )
    }

    #[test]
    fn busy_hour_scans_after_enough_new_jobs() {
        let f = fx();
        let (ok, why) = run(&f, &f.now, &state(&f.now, 40, 0), 5, false);
        assert!(ok, "{why}");
    }

    #[test]
    fn min_gap() {
        let f = fx();
        let (ok, why) = run(&f, &f.now, &state(&f.now, 10, 0), 5, false);
        assert!(!ok);
        assert!(why.contains("min ago"));
    }

    #[test]
    fn quiet_hour_never_scans() {
        let f = fx();
        let morning = f.now.with_hour(9).unwrap();
        let st = GateState {
            last_run: Some((morning - Duration::hours(8)).to_rfc3339()),
            ..Default::default()
        };
        let (ok, why) = run(&f, &morning, &st, 0, false);
        assert!(!ok);
        assert!(why.contains("quiet"));
    }

    #[test]
    fn cap_and_cooldown() {
        let f = fx();
        assert!(!run(&f, &f.now, &state(&f.now, 90, 0), 26, false).0);
        assert!(!run(&f, &f.now, &state(&f.now, 90, 0), 1, true).0);
    }

    #[test]
    fn failure_backoff() {
        let f = fx();
        let (ok, why) = run(&f, &f.now, &state(&f.now, 45, 2), 5, false);
        assert!(!ok);
        assert!(why.contains("backing off"));
        assert!(run(&f, &f.now, &state(&f.now, 65, 2), 5, false).0);
    }

    #[test]
    fn first_scan_in_active_hour() {
        let f = fx();
        assert!(run(&f, &f.now, &GateState::default(), 0, false).0);
    }

    #[test]
    fn quiet_hours_are_the_slow_ones() {
        let f = fx();
        let m = build_model(&window(&f.times, &f.now), &f.now, 0.75);
        assert!((19..24).all(|h| !m.quiet[h]));
        assert!(m.quiet[9]);
    }

    #[test]
    fn live_ratio_follows_a_dead_evening() {
        let f = fx();
        let cut = f.now - Duration::hours(4);
        let times: Vec<Time> = window(&f.times, &f.now).into_iter().filter(|t| *t < cut).collect();
        let m = build_model(&times, &f.now, 0.75);
        assert_eq!(live_ratio(&times, &m, &state(&f.now, 30, 0), &f.now), 0.5);
    }

    #[test]
    fn record_tracks_failures() {
        let now = pkt().with_ymd_and_hms(2026, 12, 9, 21, 0, 0).unwrap();
        let mut s = GateState::default();
        record(&mut s, &now, 1);
        assert_eq!((s.fail_streak, s.last_ok.is_none()), (1, true));
        record(&mut s, &now, 0);
        assert_eq!(s.fail_streak, 0);
        assert_eq!(s.last_ok.as_deref(), Some("2026-12-09T21:00:00+05:00"));
    }
}
