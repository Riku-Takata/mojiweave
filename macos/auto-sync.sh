#!/usr/bin/env bash
set -euo pipefail

export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin:${PATH:-}"

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
BRANCH="${MOJIWEAVE_SYNC_BRANCH:-main}"
RUNTIME_DIR="$HOME/Library/Application Support/MojiWeave"
LOG_DIR="$RUNTIME_DIR/logs"
LOG_FILE="$LOG_DIR/auto-sync.log"
PREV_LOG_FILE="$LOG_DIR/auto-sync.previous.log"
LOCK_DIR="$LOG_DIR/auto-sync.lock"

mkdir -p "$LOG_DIR"

log() {
    if [[ -f "$LOG_FILE" ]] && (( $(wc -c < "$LOG_FILE") > 262144 )); then
        mv -f "$LOG_FILE" "$PREV_LOG_FILE"
    fi
    printf '[%s] %s\n' "$(date '+%Y-%m-%d %H:%M:%S')" "$1" >> "$LOG_FILE"
}

# Prevent overlapping runs; reclaim stale lock older than 30 minutes.
if ! mkdir "$LOCK_DIR" 2>/dev/null; then
    if [[ -n "$(find "$LOCK_DIR" -maxdepth 0 -mmin +30 2>/dev/null)" ]]; then
        rmdir "$LOCK_DIR" 2>/dev/null || rm -rf "$LOCK_DIR"
        mkdir "$LOCK_DIR" 2>/dev/null || exit 0
    else
        exit 0
    fi
fi
trap 'rmdir "$LOCK_DIR" 2>/dev/null || true' EXIT

cd "$ROOT_DIR"

current_branch="$(git rev-parse --abbrev-ref HEAD 2>/dev/null || true)"
if [[ "$current_branch" != "$BRANCH" ]]; then
    exit 0
fi

if [[ -n "$(git status --porcelain 2>/dev/null)" ]]; then
    exit 0
fi

pending="$LOG_DIR/auto-sync.pending"

install_pending() {
    [[ -f "$pending" && "${MOJIWEAVE_AUTO_SYNC_NO_BUILD:-0}" != 1 ]] || return 0
    log "BUILD: running macos/build-and-install.sh..."
    if MOJIWEAVE_WAIT_FOR_SWITCH=1 MOJIWEAVE_DOWNLOAD_LEXICON=0 "$ROOT_DIR/macos/build-and-install.sh" >> "$LOG_FILE" 2>&1; then
        rm -f "$pending"
        log "REBUILT: macOS runtime and AiIme.app updated."
    elif [[ $? == 75 ]]; then
        log "DEFERRED: waiting for composition to finish."
    else
        log "ERROR: installation failed; retrying on next sync."
        exit 1
    fi
}

if ! git fetch --quiet origin "$BRANCH" 2>/dev/null; then
    install_pending
    log "WARN: git fetch origin $BRANCH failed (offline or auth error)."
    exit 0
fi

local_head="$(git rev-parse HEAD)"
remote_head="$(git rev-parse "origin/$BRANCH")"
if [[ "$local_head" == "$remote_head" ]]; then
    install_pending
    exit 0
fi

if ! git merge-base --is-ancestor "$local_head" "$remote_head" 2>/dev/null; then
    log "SKIP: local $BRANCH ($local_head) has diverged from origin/$BRANCH ($remote_head)."
    exit 0
fi

changed_files="$(git diff --name-only "$local_head..$remote_head")"
git pull --ff-only --quiet origin "$BRANCH"
log "UPDATED: $local_head -> $remote_head"

if [[ "${MOJIWEAVE_AUTO_SYNC_NO_BUILD:-0}" == "1" ]]; then
    exit 0
fi

if printf '%s\n' "$changed_files" | grep -Eq '^(crates/|macos/|Cargo\.toml$|Cargo\.lock$)'; then
    touch "$pending"
fi
install_pending
