#!/bin/bash
# launchd may not run anything under ~/Desktop (macOS privacy), so the watcher calls the copies
# in ~/.local/bin: jobpilot and jobpilot-shadow.
set -euo pipefail
cd "$(dirname "$0")"
cargo build --release
install -m 755 target/release/jobpilot ~/.local/bin/jobpilot
install -m 755 shadow.sh ~/.local/bin/jobpilot-shadow
echo "installed ~/.local/bin/jobpilot and ~/.local/bin/jobpilot-shadow"
