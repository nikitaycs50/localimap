#!/usr/bin/env bash
# Start a throw-away LocalIMAP instance and run the end-to-end protocol test.
# Usage: tests/run_e2e.sh [path/to/localimap]
set -euo pipefail
BIN="${1:-target/release/localimap}"
HOME_DIR="$(mktemp -d)"
export LOCALIMAP_HOME="$HOME_DIR"
cleanup() { "$BIN" stop >/dev/null 2>&1 || true; rm -rf "$HOME_DIR"; }
trap cleanup EXIT

"$BIN" config set imap.port 21143 >/dev/null
"$BIN" config set smtp.port 21025 >/dev/null
"$BIN" config set tls.enabled true >/dev/null
"$BIN" config set tls.imaps_port 21993 >/dev/null
"$BIN" account add tester --password secret >/dev/null
"$BIN" start
python3 "$(dirname "$0")/e2e_imaplib.py" 21143 tester secret 21993 21025
