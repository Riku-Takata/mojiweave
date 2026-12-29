#!/usr/bin/env bash
# Build the same signed InputMethodKit bundle for CI and local installation.
set -euo pipefail

MACOS_DIR="$(cd "$(dirname "$0")" && pwd)"
APP_DIR="${1:?usage: build-app.sh /path/to/AiIme.app}"
PLIST="$APP_DIR/Contents/Info.plist"

mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources"
cp "$MACOS_DIR/Resources/Info.plist" "$PLIST"
plutil -lint "$PLIST"
bundle_id="$(plutil -extract CFBundleIdentifier raw "$PLIST")"
connection="$(plutil -extract InputMethodConnectionName raw "$PLIST")"
if [[ "$connection" != "${bundle_id}_Connection" ]]; then
    echo "InputMethodConnectionName must match the bundle identifier plus _Connection" >&2
    exit 1
fi

swiftc -O -framework Cocoa -framework InputMethodKit \
    "$MACOS_DIR/Sources/"*.swift -o "$APP_DIR/Contents/MacOS/AiIme"

# The linker signs just the executable as 'AiIme'. IMK checks the identifier
# of the running process before it will accept the input server's endpoint.
codesign --force --sign - "$APP_DIR"
codesign --verify --strict -R="identifier \"$bundle_id\"" "$APP_DIR"
