#!/usr/bin/env bash
# Start the full dev stack, run the Playwright smoke tests, then tear it down.
# Usage: bash e2e/run-smoke.sh
#
# On NixOS the Playwright-downloaded Chromium can't run (generic-linux linker);
# we point at a Nix-built Chromium via CHROMIUM_PATH. Override if you have one:
#   CHROMIUM_PATH=/path/to/chromium bash e2e/run-smoke.sh
set -uo pipefail
cd "$(dirname "$0")/.."   # client/shells/react

LOG="${SMOKE_STACK_LOG:-/tmp/anjuman-stack.log}"
echo "Starting stack (nix run .#anjuman -> $LOG)"
# process-compose resolves relative paths (server/Cargo.toml, the frontend
# working_dir) against the invocation cwd, so it must run from the repo root.
( cd ../../.. && PC_DISABLE_TUI=1 nix run .#anjuman ) >"$LOG" 2>&1 &
STACK_PID=$!

cleanup() {
  echo "Stopping stack"
  kill "$STACK_PID" 2>/dev/null || true
  pkill -f 'process-compose' 2>/dev/null || true
  pkill -f 'react-router dev' 2>/dev/null || true
  pkill -f 'cargo run --manifest-path server' 2>/dev/null || true
  pkill -f 'postgres -D' 2>/dev/null || true
}
trap cleanup EXIT

ready=0
for i in $(seq 1 150); do
  # Any HTTP response (incl. 404) means the server is listening; `-f` would
  # wrongly reject the API root (it has no `/` route → 404). Vite binds
  # `localhost` (possibly IPv6 ::1).
  # `%{http_code}` prints `000` when the connection is refused; do not append a
  # fallback (that yielded "000000" and a false positive).
  c1=$(curl -s -o /dev/null -w '%{http_code}' http://localhost:5173/ 2>/dev/null)
  c2=$(curl -s -o /dev/null -w '%{http_code}' http://127.0.0.1:3000/ 2>/dev/null)
  if [ -n "$c1" ] && [ "$c1" != "000" ] && [ -n "$c2" ] && [ "$c2" != "000" ]; then
    echo "Stack ready after ~$((i * 2))s (ui=$c1 api=$c2)"
    ready=1
    break
  fi
  if ! kill -0 "$STACK_PID" 2>/dev/null; then
    echo "Stack process exited early. Tail of log:"
    tail -80 "$LOG"
    exit 1
  fi
  sleep 2
done
if [ "$ready" != 1 ]; then
  echo "Stack not ready after ~300s. Tail of log:"
  tail -80 "$LOG"
  exit 1
fi

# Populate the per-caller stats data the smoke assertions need (school 1 / Alice).
# Deterministic structure, but timestamps anchor to today, so the tests assert
# shape/presence rather than exact totals.
echo "Seeding smoke fixture (nix run .#seed-smoke -- --reset)"
if ! ( cd ../../.. && nix run .#seed-smoke -- --reset ); then
  echo "seed-smoke failed; aborting smoke run"
  exit 1
fi

export CHROMIUM_PATH="${CHROMIUM_PATH:-/tmp/nix-chromium/bin/chromium}"
echo "Running Playwright (CHROMIUM_PATH=$CHROMIUM_PATH)"
nix develop ../../../.#client --command pnpm exec playwright test --reporter=list
