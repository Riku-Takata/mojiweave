#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
APP_DIR="$HOME/Library/Input Methods/AiIme.app"
LAUNCH_AGENT="$HOME/Library/LaunchAgents/com.aiime.engine.plist"

echo "[1/4] Building Rust ime-engine (release) for macOS..."
cd "$ROOT_DIR"
cargo build --release -p ime-engine

echo "[2/4] Building Swift InputMethodKit app bundle -> $APP_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources"
cp "$ROOT_DIR/macos/Resources/Info.plist" "$APP_DIR/Contents/Info.plist"

swiftc \
  -O \
  -framework Cocoa \
  -framework InputMethodKit \
  "$ROOT_DIR/macos/Sources/UnixSocketClient.swift" \
  "$ROOT_DIR/macos/Sources/AiImeInputController.swift" \
  "$ROOT_DIR/macos/Sources/main.swift" \
  -o "$APP_DIR/Contents/MacOS/AiIme"

echo "[3/4] Installing LaunchAgent for ime-engine auto-start -> $LAUNCH_AGENT"
mkdir -p "$HOME/Library/LaunchAgents" "$ROOT_DIR/logs"
cat > "$LAUNCH_AGENT" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>com.aiime.engine</string>
    <key>ProgramArguments</key>
    <array>
        <string>$ROOT_DIR/target/release/ime-engine</string>
    </array>
    <key>WorkingDirectory</key>
    <string>$ROOT_DIR</string>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
    <key>StandardOutPath</key>
    <string>$ROOT_DIR/logs/ime-engine.log</string>
    <key>StandardErrorPath</key>
    <string>$ROOT_DIR/logs/ime-engine.err.log</string>
</dict>
</plist>
EOF

echo "[4/4] Starting ime-engine via launchctl..."
launchctl unload "$LAUNCH_AGENT" 2>/dev/null || true
launchctl load "$LAUNCH_AGENT"

echo ""
echo "Done! Next steps on macOS:"
echo "  1. Log out and log back in (or restart) so macOS discovers AiIme.app."
echo "  2. Open System Settings -> Keyboard -> Text Input -> Input Sources -> Edit -> '+' -> Japanese -> AI-IME (Modeless)."
