#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
RUNTIME_DIR="$HOME/Library/Application Support/MojiWeave"
APP_DIR="$HOME/Library/Input Methods/AiIme.app"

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
# Compile outside the lock. No process or live bundle is touched before
# every controller has finished its marked text.
mkdir -p "$RUNTIME_DIR/logs"
pending="$RUNTIME_DIR/logs/auto-sync.pending"
if swift "$ROOT_DIR/macos/with-install-lock.swift" "$RUNTIME_DIR" "$APP_DIR" \
    /bin/bash "$ROOT_DIR/macos/activate.sh" "$stage/AiIme.app"; then
    rm -f "$pending"
else
    status=$?
    if [[ "$status" == 75 ]]; then
        touch "$pending"
        echo "Input in progress. Installation deferred until the next sync." >&2
    fi
    exit "$status"
fi
