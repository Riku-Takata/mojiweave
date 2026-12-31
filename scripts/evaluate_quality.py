"""Replay synthetic IME input and compare independent checks to reviewed failures."""

import argparse
import html
import json
import os
import subprocess
import sys
import tempfile
from collections import Counter, defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DATA = ROOT / "crates/ime-engine/testdata"
TOKEN = {"uppercase", "mixed", "acronym", "slang"}
MINIMUM = {
    "offline": {"uppercase": 210, "mixed": 255, "acronym": 60, "slang": 45,
                "length": 240, "preview": 11, "literal": 20, "backspace": 9,
                "retype": 5, "escape": 2, "cancel_commit": 2, "shift_space": 2},
    "models": {"context": 3, "live": 18, "space": 18},
}


def baseline(path):
    result = {}
    for line in path.read_text(encoding="utf-8").splitlines():
        if not line or line.startswith("#"):
            continue
        group, raw, expected, actual = line.split("\t")
        if (group, raw) in result:
            raise ValueError(f"duplicate baseline: {group}/{raw}")
        result[group, raw] = (expected, actual)
    return result


def score(rows, known, minimum):
    remaining = known.copy()
    seen = set()
    counts = defaultdict(Counter)
    for row in rows:
        group, raw = key = row["group"], row["input"]
        expected, actual = row["expected"], row["actual"]
        if key in seen or group not in minimum or not raw or not all(expected.split("|")):
            raise ValueError(f"invalid or duplicate check: {key}")
        seen.add(key)
        previous = remaining.pop(key, None)
        passed = expected in actual if group in TOKEN else actual in expected.split("|")
        if passed:
            status = "resolved" if previous else "pass"
        elif previous == (expected, actual):
            status = "known"
        else:
            status = "changed" if previous else "new"
        row["status"] = status
        counts[group][status] += 1
    if remaining:
        raise ValueError(f"missing tracked cases: {sorted(remaining)}")
    for group, limit in minimum.items():
        if sum(counts[group].values()) < limit:
            raise ValueError(f"missing cases for {group}, expected at least {limit}")
    return counts


def summary(mode, rows, counts):
    lines = [f"### IME quality / {mode}", "",
             "| Check | Total | Match | Known mismatch | Other mismatch | Resolved |",
             "|---|---:|---:|---:|---:|---:|"]
    for group, c in sorted(counts.items()):
        lines.append(f"| {group} | {sum(c.values())} | {c['pass']} | {c['known']} "
                     f"| {c['new'] + c['changed']} | {c['resolved']} |")
    if mode == "models":
        lines.append("\nModel differences require review. Exact matches are reference checks.")
    else:
        lines.append("\nKnown mismatches remain visible. Remove resolved rows from quality-known.tsv.")
    lines.append("\nExamples (input / expected / observed)\n")
    examples = Counter()
    for r in sorted(rows, key=lambda item: item["status"] == "known"):
        status, group = r["status"], r["group"]
        if status == "pass" or examples[group] >= 3:
            continue
        examples[group] += 1
        values = " / ".join(html.escape(r[k]).replace("\n", " ")[:120]
                            for k in ("input", "expected", "actual"))
        lines.append(f"- {status} {group} <code>{values}</code>")
    return "\n".join(lines) + "\n"


def gate(counts, mode, strict):
    total = sum(counts.values(), Counter())
    if strict:
        return bool(total["known"] + total["new"] + total["changed"])
    # Require removing fixed rows so a future recurrence fails the check.
    return mode == "offline" and bool(total["new"] + total["changed"] + total["resolved"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--models", action="store_true", help="use loopback Ollama and zenz instead")
    parser.add_argument("--strict", action="store_true", help="fail on any mismatch, including known ones")
    args = parser.parse_args()
    mode = "models" if args.models else "offline"
    out = ROOT / "target/quality"
    out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as tmp:
        output = Path(tmp) / "observations.json"
        subprocess.run(
            ["cargo", "test", "--locked", "--release", "-p", "ime-engine",
             f"session::tests::quality::{mode}", "--", "--exact", "--ignored", "--test-threads=1"],
            cwd=ROOT, env=dict(os.environ, MOJIWEAVE_QUALITY_OUTPUT=str(output)), check=True,
        )
        rows = json.loads(output.read_text(encoding="utf-8"))
    known = {} if args.models else baseline(DATA / "quality-known.tsv")
    counts = score(rows, known, MINIMUM[mode])
    report = summary(mode, rows, counts)
    (out / f"{mode}.json").write_text(json.dumps(rows, ensure_ascii=False, indent=2), encoding="utf-8")
    (out / f"{mode}.md").write_text(report, encoding="utf-8")
    if path := os.getenv("GITHUB_STEP_SUMMARY"):
        with open(path, "a", encoding="utf-8") as file:
            file.write(report)
    print(report)
    if gate(counts, mode, args.strict):
        raise SystemExit(f"Review quality differences in target/quality/{mode}.json")


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    main()
