"""Compare matching release tests on one machine. Values are microseconds."""

import os
import re
import subprocess
import sys
from pathlib import Path
from statistics import median

PHASES = ("typing_4_keys", "enter")
PATTERN = re.compile(
    r"latency (typing_4_keys|enter) \(us, n=200\) "
    r"p50=(\d+\.\d+) p95=(\d+\.\d+) p99=(\d+\.\d+)"
)


def parse(output):
    matches = PATTERN.findall(output)
    scores = {phase: tuple(map(float, values)) for phase, *values in matches}
    if len(matches) != len(PHASES) or set(scores) != set(PHASES):
        raise ValueError("Missing or duplicate latency measurements")
    drained = re.search(r"latency enter_through_flush .*p99=[0-9.]+", output)
    if drained:
        scores["flush"] = drained.group()
    return scores


def measure(path):
    result = subprocess.run(
        ["cargo", "test", "--release", "--locked", "-p", "ime-engine",
         "session::tests::offline_input_latency", "--", "--exact", "--ignored",
         "--nocapture", "--test-threads=1"],
        cwd=path, check=True, stdout=subprocess.PIPE, encoding="utf-8",
    )
    print(result.stdout)
    return parse(result.stdout)


def compare(base, head):
    lines = ["### Offline latency (µs, median of three runs)", "",
             "| Operation | Percentile | Base | Current | Result |",
             "|---|---|---:|---:|---|"]
    failed = False
    for phase in PHASES:
        for i, label in enumerate(("P50", "P95", "P99")):
            old = median(run[phase][i] for run in base)
            new = median(run[phase][i] for run in head)
            # Require both a relative and an absolute slowdown to tolerate runner jitter.
            limit = (100, 250, 1000)[i]
            slow = new > 2 * old and new - old > limit
            failed |= slow
            status = "regression" if slow else "ok"
            lines.append(f"| {phase} | {label} | {old:.2f} | {new:.2f} | {status} |")
    if all("flush" in run for run in head):
        lines.extend(["", "Current commit through writer barrier (each run)", ""])
        lines.extend("- " + run["flush"] for run in head)
    return failed, "\n".join(lines) + "\n\n"


def main(base_path):
    base, head = [], []
    for _ in range(3):
        base.append(measure(base_path))
        head.append(measure(Path.cwd()))
    failed, summary = compare(base, head)
    print(summary)
    if path := os.getenv("GITHUB_STEP_SUMMARY"):
        with open(path, "a", encoding="utf-8") as file:
            file.write(summary)
    if failed:
        raise SystemExit("Offline input latency regressed")


if __name__ == "__main__":
    main(Path(sys.argv[1]))
