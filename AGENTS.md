# MojiWeave — Agent Guide & Issue Reporting Protocol

This repository is designed for engineers who inspect, customize, and troubleshoot MojiWeave together with AI coding agents.

## Architecture Quick Map

- `crates/ime-engine/`: Cross-platform Rust IME engine (romaji, lexicon, LLM/Zenz client, session state, SQLite storage, Tailscale sync hub)
- `crates/protocol/`: Shared NDJSON IPC protocol (Windows Named Pipe / macOS Unix Domain Socket)
- `crates/ime-tip/`: Windows TSF COM DLL frontend (Rust)
- `macos/Sources/`: macOS InputMethodKit frontend (`AiImeInputController.swift`, `CandidatePanel.swift`, `CandidatePage.swift`, `UnixSocketClient.swift`)

## Filing Bug Reports / Issues on Behalf of a User

When a user reports a runtime error, UI glitch, or conversion bug and asks you to report it to the upstream repository (`Riku-Takata/mojiweave`), follow this protocol:

### 1. Collect Privacy-Safe Diagnostics First
Run the built-in redacted diagnostic command instead of reading raw log files:
- **macOS (installed runtime)**:
  `"$HOME/Library/Application Support/MojiWeave/ime-engine" --report`
- **Windows / local build**:
  `.\target\release\ime-engine.exe --report`

### 2. Strict Privacy Rules (MUST FOLLOW)
**NEVER** include any of the following in a public GitHub Issue:
- Contents of `ai-ime.local.json`, `personal_snippets.json`, `user_profile.json`, or `data/ai_ime.db`
- Raw `logs/ime-engine.log` (contains typed romaji, committed sentences, and personal names)
- Tailscale hostnames (`*.ts.net`), private IP addresses, API keys, or `sync_token`
- User's real name, email address, or private text from their screen

### 3. Check for Duplicates
Before creating a new issue, search open issues:
```bash
gh issue list --repo Riku-Takata/mojiweave --state open --limit 30
```
If a matching open issue already exists, add a comment with the additional reproduction/environment info instead of opening a duplicate.

### 4. Inspect Suspected Code Locally
Briefly check the relevant source files (`crates/ime-engine/src/...`, `macos/Sources/...`, `crates/ime-tip/src/...`) so the issue includes the suspected file/function or reproduction test case whenever possible.

### 5. Confirm with the User, Then File via `gh`
Show the user the sanitized issue title and body for confirmation before posting, then run:
```bash
gh issue create --repo Riku-Takata/mojiweave \
  --title "<concise summary>" \
  --body "$(cat <<'EOF'
## Summary
<1-2 sentence description of the problem>

## Reproduction Steps
1. ...
2. ...

## Expected vs Actual
- **Expected**: ...
- **Actual**: ...

## Suspected Location
- `path/to/file.rs` (optional: relevant function or hypothesis)

## Diagnostics (`ime-engine --report`)
<paste output of `ime-engine --report` here>
EOF
)"
```
