#!/usr/bin/env bash
set -euo pipefail

# Visible, isolated browser host launcher (never reuses personal browser profile).
ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
PROFILE_DIR="${AGENT_PROFILE_DIR:-$ROOT_DIR/profiles/agent-isolated}"
CDP_ADDR="${AGENT_CDP_ADDR:-127.0.0.1}"
CDP_PORT="${AGENT_CDP_PORT:-9222}"
BIN="${AGENT_BROWSER_BIN:-$ROOT_DIR/vendor/chromium/chrome}"
if [ ! -x "$BIN" ] && [ -x "$ROOT_DIR/vendor/chromium/chrome-linux64/chrome" ]; then
  BIN="$ROOT_DIR/vendor/chromium/chrome-linux64/chrome"
fi
START_URL="${1:-about:blank}"

if [ ! -x "$BIN" ]; then
  echo "ERROR: Vendored Chromium/CEF binary not found at $BIN" >&2
  echo "Run ./scripts/fetch-vendor.sh first with a pinned URL + SHA-256." >&2
  exit 1
fi

mkdir -p "$PROFILE_DIR/Default"
chmod 700 "$PROFILE_DIR"
PREFS="$PROFILE_DIR/Default/Preferences"
if [ ! -f "$PREFS" ]; then
  printf '{"translate":{"enabled":false},"intl":{"accept_languages":"en-US,en"}}\n' > "$PREFS"
fi

echo "[harness] Launching visible isolated browser (profile=$PROFILE_DIR, cdp=$CDP_ADDR:$CDP_PORT)"
exec "$BIN" \
  --user-data-dir="$PROFILE_DIR" \
  --remote-debugging-address="$CDP_ADDR" \
  --remote-debugging-port="$CDP_PORT" \
  --no-first-run \
  --no-default-browser-check \
  --disable-infobars \
  --disable-sync \
  --disable-background-networking \
  --disable-features=Translate,TranslateUI \
  --disable-blink-features=AutomationControlled \
  --load-extension="$ROOT_DIR/host/sidebar-ext" \
  --disable-popup-blocking=false \
  "$START_URL"
