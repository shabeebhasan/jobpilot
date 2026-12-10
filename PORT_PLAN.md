# Porting the Python job watcher to Rust

The Python watcher (`~/growth-stack/upwork-watcher`, about 7,700 lines in 44 files, 11 launchd jobs)
runs every day, so it is not rewritten in one go. Each module is ported, then checked against the
Python original on real data, then run in shadow mode (both run, Python decides, differences are
logged to `state/shadow.log`), and only then switched over.

Rules that stay the same in every phase: nothing is submitted on Upwork without Shabeeb's press,
Upwork is reached only through the official MCP inside the `claude` CLI, and no browser automation
of marketplaces.

## Phase 1: local decisions (done)

| Python | Rust | Parity on real data |
|---|---|---|
| `scan_gate.py` | `jobpilot gate check / record / plan` | plan table and 24h simulation identical; live check identical |
| `prefilter.py` | `jobpilot prefilter` | 1,198 candidates: survivors, summary, checked file and facts file identical |
| `job_scoring.py` | `jobpilot score` | 1,011 past reports: 1,720/1,720 job blocks identical (67 s vs 1,411 s) |
| `model2vec` (Python) | `services::semantic` | 400 job texts up to 12,110 chars: max difference 1.2e-6 |

## Phase 2: scan driver (code done, waiting for the switch)

| Python | Rust |
|---|---|
| `check.sh` | `jobpilot scan` (`services::scan`): lock, gate, daily cap, LIST, prefilter, FETCH, link fix, fallback model, failure alerts, scoring, seen list, report, pushes |
| `broad_monitor.py` | `services::broad` |
| `llm_limits.py` | `services::llm_limits` |
| `claude -p` / `codex exec` calls | `services::agent` (read-only Upwork tools only, 30 min time limit) |
| curl to ntfy / Telegram / CallMeBot, osascript, pbcopy | `services::push` |

Replay check: a recorded LIST and FETCH output fed to both through a stand-in `claude`, on two
copies of the live state. stdout, report, scores, seen and checked lists, listing, archive, facts
and gate state came out identical.

Still in Python for this phase: `portfolio_feed.py`, `board_feeds.py`, `runner_llm.py`.

### Running under launchd

macOS does not let launchd jobs run files under `~/Desktop`. `./install.sh` copies `jobpilot` and
`shadow.sh` to `~/.local/bin`, and the watcher calls those copies.

### Switch-over (after a clean shadow log)

Point `com.shabeeb.upwork-watcher` at `~/.local/bin/jobpilot scan` with `SCHEDULED_SCAN=1`.
`check.sh` stays as the way back.

## Phase 3: proposals (code done)

| Python | Rust | Parity on real data |
|---|---|---|
| `draft_codex.py` | `services::drafting`, `jobpilot draft / candidates / opening / cited` | 1,729 job blocks: client opening identical; 300 jobs: candidate order identical (score within 1e-5), drafting prompt identical; 1,067 drafts: cited projects identical |
| `proposal_lint.py` | `services::lint`, `jobpilot lint` | 1,067 past drafts: identical issues, also with a required opening |
| `client_review.py` | `services::client_review` | Python test cases ported |
| `proposal_state.py` | `repositories::proposal_repository` + `models::proposal` (state enum with `can_transition_to`) | same SQLite file: each side reads and supersedes the other's rows |
| `proposal_tracker.py` | `services::tracker`, `jobpilot tracker [--offline]` | report and store file byte for byte identical |
| `runner_llm.py` | `services::llm` (`TextModel::text`) | |

`AUTO_DRAFTS=1` scans now draft through the Rust drafter. The Discord bot still imports the Python
modules until phase 4 moves the bot. `review_agent.py` goes with phase 5 (it reads the form answers),
`paste_proposal.py` with phase 4 (it is bot glue).

## Phase 4: Discord bot

- `discord_bot.py`, `proposal_flow.py`, `apply_flow.py`, `session_chat.py`, `codex_approval.py`,
  `paste_proposal.py`, `portfolio_feed.py` -> one long-running `jobpilot bot` (twilight gateway +
  REST). Buttons keep their custom ids; state files are byte-identical.
- Code done 2026-12-09: parity on 1493 real blocks (parse, edit, paste, prompts, job ids),
  bot tests with a fake Discord (routing, preview then one Confirm, cancel, decisions, strangers,
  MCP off). 112 tests, clippy clean.
- Observe: launchd `com.shabeeb.jobpilot-bot-observe` runs `jobpilot bot --observe` beside the
  Python bot; it sends nothing, writes no state, and logs each message's route and each press to
  `state/bot-observe.log`.
- Switch (needs his OK): unload the Python bot plist, unload observe, load a plist running
  `~/.local/bin/jobpilot bot`. Rollback: the reverse.

## Phase 5: applications and outreach (code done except form_fill; Python still runs every job)

Every module below was checked against the Python one on real data. Dry runs only: no email,
no board marks, no form windows, nothing written to the live state.

| Module | Rust | Command | Parity |
|---|---|---|---|
| `people.py`, `company_brief.py`, `board_feeds.py` | `services/{people,company_brief,board_feeds}.rs` | `jobpilot boards --dry` | fixtures identical; live dry run 641 jobs, same 0 matches |
| `founders.py` mail, `mailbot.py` | `services/{mail,founders,mailbot}.rs` | `founders ...`, `mailbot [init]` | 408 inbox messages read-only: headers, sender, subject, bulk/bank flags and reply text identical (Python-style quoted-printable decoder added) |
| `gh_apply.py` | `services/gh_apply.rs` | `gh-apply find/send/recheck/list` | unit tests; sends only through the same SMTP path |
| `auto_runner.py` | `services/auto_runner.rs` | `auto-runner [--dry]` | 1,345 board titles: every filter identical; 40 live pages: links and form URLs identical; side-by-side dry run: 8 log rows byte-identical |
| `scout.py` | `services/scout.rs` | `scout [--dry]` | side-by-side dry run: prints and rows identical |
| `review_agent.py` | `services/review_agent.rs` | `review-agent [--dry]` | model prompt byte-identical |
| `cv_tailor.py` | `services/{cv_tailor,cv_pdf}.rs` | used by auto-runner and gh-apply | selection identical on 2,364 Upwork jobs; 25 PDFs: same projects kept, every word box identical (0.0 pt), page count identical; copy prompt identical |
| `form_ai.py` (model half) | `services/form_ai.rs` | used by the form filler | prompt byte-identical |

The PDF is written by our own small renderer (reportlab's layout rules: 6 pt frame padding,
greedy breaks with 5% space shrinkage, overlapping attached space, standard Helvetica widths).

Left: `form_fill.py` and the browser half of `form_ai.py` (Playwright on company job forms). It needs
a Rust browser driver (CDP) and a check on real forms in a window that never submits.

Switching any launchd job (board-feeds, mailbot, founders-replies, gh-apply, auto-runner, scout,
review-agent) from Python to Rust waits for Shabeeb's OK; Python stays as the fallback.
