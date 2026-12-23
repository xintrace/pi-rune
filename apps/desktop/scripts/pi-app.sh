#!/usr/bin/env bash
# Builds pi-rune.app with the bridge and pinned Pi runtime inside the bundle.
set -euo pipefail

cd "$(dirname "$0")/../../.."
ROOT=$PWD
APP_NAME=${OPENCODE_RUNE_APP_NAME:-pi-rune}
BUNDLE_ID=${OPENCODE_RUNE_BUNDLE_ID:-dev.rune.pi.desktop}
APP="$HOME/Applications/$APP_NAME.app"

OPENCODE_RUNE_EMBED_PLUGINS=1 \
OPENCODE_RUNE_WINDOW_TITLE="$APP_NAME" \
  cargo build -p opencode-desktop --no-default-features --features embed-plugins
cargo build -p pi-bridge

OPENCODE_RUNE_APP_NAME="$APP_NAME" \
OPENCODE_RUNE_BUNDLE_ID="$BUNDLE_ID" \
  apps/desktop/scripts/bundle.sh "$ROOT/target/debug/opencode-desktop"
bash "$ROOT/scripts/guardrails/run-js.sh" "$ROOT/scripts/fetch-pi.mjs" \
  --dest "$APP/Contents/Resources"

pkill -f "$APP/Contents/MacOS/opencode-desktop" 2>/dev/null || true
pkill -f "$APP/Contents/MacOS/pi-bridge" 2>/dev/null || true
for _ in 1 2 3 4 5 6 7 8 9 10; do
  nc -z 127.0.0.1 4097 2>/dev/null || break
  sleep 0.1
done
cp "$ROOT/target/debug/pi-bridge" "$APP/Contents/MacOS/pi-bridge"

cat > "$APP/Contents/MacOS/pi-rune" <<'LAUNCHER'
#!/bin/sh
DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
LOG="$HOME/Library/Logs/pi-rune-bridge.log"
WORKSPACE="${PI_BRIDGE_DIR:-$HOME/.pi/desktop-workspace}"
mkdir -p "$WORKSPACE" "$(dirname "$LOG")"
"$DIR/pi-bridge" --port 4097 --dir "$WORKSPACE" >>"$LOG" 2>&1 &
exec "$DIR/opencode-desktop" --server http://127.0.0.1:4097 --live "$@"
LAUNCHER
chmod +x "$APP/Contents/MacOS/pi-rune"
plutil -replace CFBundleExecutable -string pi-rune "$APP/Contents/Info.plist"
codesign --force --deep --sign - "$APP"
open "$APP"
