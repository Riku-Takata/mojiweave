#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/../.."
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# A lock from any controller must keep the activation command from running.
python3 - "$tmp" <<'PY'
import fcntl
from pathlib import Path
import subprocess
import sys
root = Path(sys.argv[1])
installed = root / "activated"
cmd = ["swift", "macos/with-install-lock.swift", str(root), str(root / "missing.app"),
       "/usr/bin/touch", str(installed)]
with (root / "composition.lock").open("w") as lock:
    fcntl.flock(lock, fcntl.LOCK_SH)
    assert subprocess.run(cmd).returncode == 75
    assert not installed.exists()
subprocess.run(cmd, check=True)
assert installed.exists()
PY

# Retry with the same commit and no network dependency.
export HOME="$tmp/home"
mkdir -p "$HOME" "$tmp/checkout/macos"
cp macos/auto-sync.sh "$tmp/checkout/macos"
cd "$tmp/checkout"
git init -q -b main
cat >macos/build-and-install.sh <<'BUILD'
#!/bin/bash
if [[ ! -e "$HOME/deferred" ]]; then
    touch "$HOME/deferred"
    exit 75
fi
touch "$HOME/retried"
BUILD
chmod +x macos/build-and-install.sh
git add macos
git -c user.name=Test -c user.email=test@example.invalid commit -qm initial
git remote add origin "$PWD"
logs="$HOME/Library/Application Support/MojiWeave/logs"
mkdir -p "$logs"
touch "$logs/auto-sync.pending"
bash macos/auto-sync.sh
[[ -e "$HOME/deferred" && -e "$logs/auto-sync.pending" ]]
bash macos/auto-sync.sh
[[ -e "$HOME/retried" && ! -e "$logs/auto-sync.pending" ]]
