#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
APP_DIR="$HOME/Library/Input Methods/AiIme.app"
RUNTIME_DIR="$HOME/Library/Application Support/MojiWeave"
LEGACY_DIR="$HOME/Library/Application Support/Minamo"
DOMAIN="gui/$(id -u)"
LAUNCH_AGENT="$HOME/Library/LaunchAgents/com.aiime.engine.plist"

echo "[1/4] Building Rust ime-engine (release) for macOS..."
cd "$ROOT_DIR"
cargo build --release --locked -p ime-engine
if [[ ! -s data/lexicon.tsv && ! -s "$RUNTIME_DIR/data/lexicon.tsv" && "${MOJIWEAVE_DOWNLOAD_LEXICON:-1}" == 1 ]]; then
    echo "Building optional word and name index from EDRDG..."
    python3 scripts/build_lexicon.py || echo "Dictionary unavailable. Continuing without it." >&2
fi

if [[ ! -s data/preview.tsv && ! -s "$RUNTIME_DIR/data/preview.tsv" && "${MOJIWEAVE_DOWNLOAD_LEXICON:-1}" == 1 ]]; then
    lexicon=data/lexicon.tsv
    [[ -s "$lexicon" ]] || lexicon="$RUNTIME_DIR/data/lexicon.tsv"
    if [[ -s "$lexicon" ]]; then
        python3 scripts/build_preview.py --lexicon "$lexicon" || echo "Short preview index unavailable." >&2
    fi
fi

echo "[2/4] Building Swift InputMethodKit app bundle -> $APP_DIR"
stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT
"$ROOT_DIR/macos/build-app.sh" "$stage/AiIme.app"
mkdir -p "$HOME/Library/Input Methods"
ditto "$stage/AiIme.app" "$APP_DIR"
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
