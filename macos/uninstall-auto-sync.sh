#!/usr/bin/env bash
set -euo pipefail

DOMAIN="gui/$(id -u)"
LAUNCH_AGENT="$HOME/Library/LaunchAgents/com.aiime.autosync.plist"

if launchctl print "$DOMAIN/com.aiime.autosync" >/dev/null 2>&1; then
    launchctl bootout "$DOMAIN/com.aiime.autosync"
fi

if [[ -f "$LAUNCH_AGENT" ]]; then
    rm -f "$LAUNCH_AGENT"
    echo "Removed macOS auto-sync LaunchAgent ($LAUNCH_AGENT)."
else
    echo "macOS auto-sync LaunchAgent was not installed."
fi
