#!/usr/bin/env bash
# Called only by with-install-lock.swift while it holds the exclusive lock.
set -euo pipefail
ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"
APP_DIR="$HOME/Library/Input Methods/AiIme.app"
RUNTIME_DIR="$HOME/Library/Application Support/MojiWeave"
LEGACY_DIR="$HOME/Library/Application Support/Minamo"
DOMAIN="gui/$(id -u)"
LAUNCH_AGENT="$HOME/Library/LaunchAgents/com.aiime.engine.plist"

mkdir -p "$HOME/Library/Input Methods"
ditto "${1:?staged input method}" "$APP_DIR"
codesign --verify --strict "$APP_DIR"

echo "[3/4] Installing runtime & LaunchAgent for ime-engine auto-start -> $LAUNCH_AGENT"
# Stop the old process before moving SQLite and its WAL together.
if launchctl print "$DOMAIN/com.aiime.engine" >/dev/null 2>&1; then
    launchctl bootout "$DOMAIN/com.aiime.engine"
fi
if [[ -d "$LEGACY_DIR" && ! -e "$RUNTIME_DIR" ]]; then
    mv "$LEGACY_DIR" "$RUNTIME_DIR"
fi
mkdir -p "$HOME/Library/LaunchAgents" "$RUNTIME_DIR/data" "$RUNTIME_DIR/logs"
install -m 755 "$ROOT_DIR/target/release/ime-engine" "$RUNTIME_DIR/ime-engine"
if [[ -f "$ROOT_DIR/ai-ime.local.json" && ! -f "$RUNTIME_DIR/ai-ime.local.json" ]]; then
    install -m 600 "$ROOT_DIR/ai-ime.local.json" "$RUNTIME_DIR/ai-ime.local.json"
fi
cp "$ROOT_DIR/data/emoticon.tsv" "$ROOT_DIR/data/emoji_data.tsv" "$RUNTIME_DIR/data/"

if [[ -s data/lexicon.tsv ]]; then
    install -m 644 data/lexicon.tsv "$RUNTIME_DIR/data/lexicon.tsv"
fi

if [[ -s data/preview.tsv ]]; then
    install -m 644 data/preview.tsv "$RUNTIME_DIR/data/preview.tsv"
fi

if [[ -s data/sentence.tsv ]]; then
    install -m 644 data/sentence.tsv "$RUNTIME_DIR/data/sentence.tsv"
fi

cat > "$LAUNCH_AGENT" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>com.aiime.engine</string>
    <key>ProgramArguments</key>
    <array>
        <string>$RUNTIME_DIR/ime-engine</string>
    </array>
    <key>WorkingDirectory</key>
    <string>$RUNTIME_DIR</string>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
    <key>StandardOutPath</key>
    <string>$RUNTIME_DIR/logs/ime-engine.log</string>
    <key>StandardErrorPath</key>
    <string>$RUNTIME_DIR/logs/ime-engine.err.log</string>
</dict>
</plist>
EOF

echo "[4/4] Starting ime-engine via launchctl..."
plutil -lint "$LAUNCH_AGENT"
launchctl bootstrap "$DOMAIN" "$LAUNCH_AGENT"

# Reload only our own input method. Leave the user's selected input source alone.
for pid in $(pgrep -x AiIme || true); do
    if [[ "$(ps -p "$pid" -o comm=)" == "$APP_DIR/Contents/MacOS/AiIme" ]]; then
        kill -TERM "$pid" || true
    fi
done
swift -e 'import Carbon; import Foundation
let url = URL(fileURLWithPath: CommandLine.arguments[1])
exit(TISRegisterInputSource(url as CFURL) == noErr ? 0 : 1)' "$APP_DIR"

echo "MojiWeave installed. Settings and history are in $RUNTIME_DIR"
echo "Add MojiWeave in System Settings > Keyboard > Input Sources if needed."
