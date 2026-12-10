# jobpilot

The Upwork job watcher in Rust. It decides when to scan, drops jobs that cannot fit before any
model reads them, and ranks the rest with a local score. It never submits anything: every proposal
waits for a person.

Being ported from a working Python system one module at a time. See [PORT_PLAN.md](PORT_PLAN.md).

## Commands

```bash
jobpilot scan                  # one watcher run (replaces check.sh); SCHEDULED_SCAN=1 lets the gate decide
jobpilot draft <report.md>      # drafts A and B into a report (ChatGPT, Claude as backup)
jobpilot lint [--opening X]    # hard checks on a draft from stdin
jobpilot tracker               # which proposals clients opened (read only)
jobpilot gate check            # exit 0 = scan now, 1 = skip; reason in state/scan-gate.log
jobpilot gate record <rc>      # after a scan
jobpilot gate plan             # hourly posting pattern and the next likely scans
jobpilot prefilter <list> <seen> <checked>   # survivors on stdout, summary on stderr
jobpilot score <archive.json> < report.md    # ranked blocks with score cards on stdout
```

Each command has the same inputs, outputs and state files as the Python script it replaces, so
`check.sh` can call either one. `shadow.sh` runs both on the same input and logs any difference.

## How the decisions work

- **Scan gate.** Learns the posting pattern per weekday and hour from the last 28 days of the job
  archive. Scans only the busy hours that hold 75% of postings. Spreads the day's scan budget over
  the expected volume. Backs off after failures and while Claude is rate limited.
- **Prefilter.** Rules first: seen, too old, too many proposals, country, clearly unrelated work.
  Then meaning: a local Model2Vec embedding compared with a profile of his skills.
- **Score.** 100 points in seven parts: skills 30, proof 20, budget 15, competition 15, client 10,
  clarity 5, level 5. Facts the post does not give get a neutral third. Caps for tiny budgets,
  crowded posts, clients who rarely hire, and emails in the post (shown as a warning, never used).

## Layout

| Path | Role |
|---|---|
| `src/models` | Candidate, job facts, score, gate state |
| `src/repositories` | The watcher's `state/` folder (same files as the Python version) |
| `src/services` | `scan` (the run), `agent` (Claude/Codex CLI), `push`, `broad`, `llm_limits`, `scan_gate`, `prefilter`, `scoring`, `report`, `catalog`, `semantic`, `patterns` |
| `src/controllers` | Thin CLI handlers |
| `src/config.rs` | Every setting, read from the same `.env` as the Python watcher |
| `src/support.rs` | Python-compatible number and text formatting |

```bash
cargo test && cargo clippy --all-targets -- -D warnings
```

`./install.sh` builds and copies the binary to `~/.local/bin`, where launchd may run it.
