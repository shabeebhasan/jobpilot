#!/usr/bin/env bash
# Shadow mode: runs a jobpilot command next to its Python original on the same input and logs
# any difference to state/shadow.log. The Python result is still the one the watcher uses.
# Never fails the caller.
#   shadow.sh gate <python-exit-code>
#   shadow.sh prefilter-before <list> <seen> <checked>   (run BEFORE the Python prefilter)
#   shadow.sh prefilter-after <python-survivors-file>
#   shadow.sh score <input-file> <python-output-file>
set -uo pipefail
DIR="${WATCHER_DIR:-$HOME/growth-stack/upwork-watcher}"
BIN="${JOBPILOT_BIN:-$HOME/.local/bin/jobpilot}"
SH="$DIR/state/shadow"
LOG="$DIR/state/shadow.log"
mkdir -p "$SH"
[ -x "$BIN" ] || exit 0
note() { echo "$(date '+%F %T') $*" >> "$LOG"; }

case "${1:-}" in
  gate)
    GATE_LOG_NAME=shadow-gate.log "$BIN" gate check >/dev/null 2>&1; RS=$?
    if [ "$RS" = "$2" ]; then note "gate same ($RS)"; else note "gate DIFF python=$2 rust=$RS: $(tail -1 "$DIR/state/shadow-gate.log")"; fi ;;
  prefilter-before)
    # private copies: the Python run appends to the real checked file and facts file
    cp "$3" "$SH/seen.txt" 2>/dev/null || : > "$SH/seen.txt"
    cp "$4" "$SH/checked.txt" 2>/dev/null || : > "$SH/checked.txt"
    cp "$DIR/state/candidate-facts.json" "$SH/candidate-facts.json" 2>/dev/null || true
    "$BIN" prefilter "$2" "$SH/seen.txt" "$SH/checked.txt" > "$SH/prefilter.out" 2> "$SH/prefilter.err" ;;
  prefilter-after)
    # compared as shell strings, so a trailing newline does not count as a difference
    if [ "$(cat "$2")" = "$(cat "$SH/prefilter.out")" ]; then note "prefilter same ($(wc -l < "$2" | tr -d ' ') kept)"
    else note "prefilter DIFF: python $(wc -l < "$2" | tr -d ' ') kept, rust $(wc -l < "$SH/prefilter.out" | tr -d ' ')"; cp "$2" "$SH/prefilter.python"; fi ;;
  score)
    "$BIN" score "$SH/score.json" < "$2" > "$SH/score.out" 2>/dev/null
    if [ "$(cat "$3")" = "$(cat "$SH/score.out")" ]; then note "score same"; else note "score DIFF (see state/shadow/score.*)"; cp "$3" "$SH/score.python"; cp "$2" "$SH/score.in"; fi ;;
esac
exit 0
