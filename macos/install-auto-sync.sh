#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
SCRIPT="$ROOT_DIR/macos/auto-sync.sh"
RUNTIME_DIR="$HOME/Library/Application Support/MojiWeave"
LOG_DIR="$RUNTIME_DIR/logs"
DOMAIN="gui/$(id -u)"
LAUNCH_AGENT="$HOME/Library/LaunchAgents/com.aiime.autosync.plist"
INTERVAL="${MOJIWEAVE_AUTO_SYNC_INTERVAL:-300}"

chmod +x "$SCRIPT"
mkdir -p "$HOME/Library/LaunchAgents" "$LOG_DIR"

if launchctl print "$DOMAIN/com.aiime.autosync" >/dev/null 2>&1; then
    launchctl bootout "$DOMAIN/com.aiime.autosync"
fi

cat > "$LAUNCH_AGENT" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>com.aiime.autosync</string>
    <key>ProgramArguments</key>
    <array>
        <string>/bin/bash</string>
        <string>$SCRIPT</string>
    </array>
    <key>WorkingDirectory</key>
    <string>$ROOT_DIR</string>
    <key>RunAtLoad</key>
    <true/>
    <key>StartInterval</key>
    <integer>$INTERVAL</integer>
    <key>StandardOutPath</key>
    <string>$LOG_DIR/auto-sync.stdout.log</string>
    <key>StandardErrorPath</key>
    <string>$LOG_DIR/auto-sync.stderr.log</string>
</dict>
</plist>
EOF

plutil -lint "$LAUNCH_AGENT"
launchctl bootstrap "$DOMAIN" "$LAUNCH_AGENT"
echo "Installed macOS auto-sync LaunchAgent ($LAUNCH_AGENT, every ${INTERVAL}s)."
