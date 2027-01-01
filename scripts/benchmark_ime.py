"""Capitata cycle 3 replay. Offline by default. Always uses a temporary profile."""
import argparse
from collections import defaultdict
import hashlib
import json
import math
import os
from pathlib import Path
import subprocess
import tempfile
from urllib.parse import urlsplit

ROOT = Path(__file__).resolve().parents[1]
JA = ("c3_jaA", "c3_jaB", "c3_jaC", "c3_postsja", "c3_jactx",
      "c3_jaslip", "c3_postsjaslip", "ajimee", "mozc")
MIX = tuple("c3_" + name + "run" for name in
            ("mixA", "mixB", "mixC", "mixslip", "postsmix", "postsmixslip"))


# Public jaC references only. Labels are excluded from the engine input.
PEOPLE = {
    2: "山本", 4: "鈴木", 6: "高橋", 8: "佐藤", 10: "渡辺", 12: "吉田",
    14: "伊藤", 15: "小林 中村", 18: "松本", 20: "斎藤", 23: "木村", 25: "石川",
    26: "宮崎駿", 27: "夏目漱石", 28: "芥川龍之介", 29: "村上春樹", 31: "松尾芭蕉",
    33: "山田", 45: "中島 藤田", 50: "橋本", 170: "萩原", 175: "近藤",
    183: "宮本", 190: "西村 北川", 239: "夏目", 241: "与謝野晶子", 244: "柏木",
    247: "北原", 280: "杉山", 284: "遠藤", 286: "柳田", 287: "丸山", 294: "岡本",
}


def cases(folder, groups):
    for group in groups:
        contexts = {}
        if group in ("c3_jactx", "ajimee"):
            contexts = dict(line.split("\t", 1) for line in
                            (folder / (group + ".context.tsv")).read_text(encoding="utf8").splitlines())
        seen = set()
        for line in (folder / (group + ".tsv")).read_text(encoding="utf8").splitlines():
            _, number, keys, *forms = line.split("\t")
            left = contexts[number] if contexts else ""
            if not keys or not keys.isascii() or not keys.isprintable() or not forms or "\t" in left:
                raise ValueError(f"invalid case {group}/{number}")
            identity = (keys, left, tuple(forms))
            if identity not in seen:
                yield group, number, keys, left, forms
                seen.add(identity)


def percentiles(values):
    values = sorted(values)
    return [values[math.ceil(len(values)*p/100)-1] for p in (50, 95, 99)]


def summarize(inputs, results):
    if len(inputs) != len(results):
        raise ValueError("incomplete replay")
    by_group = defaultdict(list)
    for (group, _, _, _, forms), row in zip(inputs, results):
        scores = (row["live"] in forms, row["space"] in forms,
                  any(text in forms for text in row["choices"][:5]))
        by_group[group].append(scores)
        by_group["total"].append(scores)
    return {group: [len(rows), *map(sum, zip(*rows))] for group, rows in by_group.items()}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("repository", type=Path)
    parser.add_argument("--data", type=Path, default=ROOT / "data")
    parser.add_argument("--models", action="store_true", help="send public input to local Ollama and Zenz")
    parser.add_argument("--context-model", help="Ollama model for the 200 context cases, Space only")
    parser.add_argument("--context-config", type=Path,
                        help="use configured Tailscale LLM and Zenz for public context or person-name cases")
    parser.add_argument("--live-replay", action="store_true",
                        help="enable speculative conversion and 90ms key intervals for context cases")
    parser.add_argument("--verify-commit", action="store_true",
                        help="check Enter commits after all cases have been converted")
    parser.add_argument("--people", action="store_true", help="evaluate person names in public jaC cases")
    parser.add_argument("--mixed", action="store_true")
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    if args.context_config and args.context_model:
        parser.error("select one context inference source")
    contextual = args.context_model or args.context_config
    if args.live_replay and not contextual:
        parser.error("--live-replay requires --context-config or --context-model")
    if contextual and (args.models or args.mixed):
        parser.error("context inference requires the Japanese context set alone")
    groups = MIX if args.mixed else JA
    if contextual:
        groups = ("c3_jactx",)
    inputs = list(cases(args.repository / "sets", groups))
    if args.people:
        if not args.context_config:
            parser.error("--people requires --context-config")
        inputs = [case for case in cases(args.repository / "sets", ("c3_jaC",))
                  if int(case[1][2:]) in PEOPLE]
        if len(inputs) != len(PEOPLE) or any(
                name not in case[-1][0] for case in inputs for name in PEOPLE[int(case[1][2:])].split()):
            parser.error("person labels do not match the corpus revision")
    if contextual and not args.people and len(inputs) != 200:
        parser.error("expected 200 context cases; check the corpus revision")
    if not contextual and not args.mixed and len(inputs) != 2298:
        parser.error("expected 2298 Japanese cases; check the corpus revision")
    if args.mixed and len(inputs) != 1137:
        parser.error("expected 1137 unspaced mixed cases; check the corpus revision")
    mode = "context" if contextual else "loopback" if args.models else "offline"
    if args.live_replay:
        mode = "context-live"
    hashes = {name: hashlib.sha256((args.data / name).read_bytes()).hexdigest()
              for name in ("preview.tsv", "lexicon.tsv")}
    sentence_index = args.data / "sentence.tsv"
    if sentence_index.exists():
        hashes["sentence.tsv"] = hashlib.sha256(sentence_index.read_bytes()).hexdigest()
    with tempfile.TemporaryDirectory() as tmp:
        keys, output = Path(tmp) / "keys", Path(tmp) / "output"
        keys.write_text("".join(f"{raw}\t{left}\n" for _, _, raw, left, _ in inputs), encoding="utf8")
        model = args.context_model or ""
        if args.context_config:
            config = json.loads(args.context_config.read_text(encoding="utf8"))
            model = config["llm_model"]
            for name in ("llm_url", "zenz_url"):
                url = urlsplit(config[name])
                if url.scheme != "https" or not url.hostname or not url.hostname.endswith(".ts.net"):
                    parser.error("expected HTTPS Tailscale endpoints")
        subprocess.run(["cargo", "test", "--locked", "--release", "-p", "ime-engine",
                        "session::tests::quality::public_replay", "--", "--ignored", "--exact"],
                       cwd=ROOT, check=True, env=dict(os.environ, MW_BENCH_MODE=mode, MW_BENCH_MODEL=model,
                       MW_BENCH_CONFIG=str(args.context_config.resolve()) if args.context_config else "",
                       MW_BENCH_VERIFY_COMMIT="1" if args.verify_commit else "0",
                       MW_BENCH_KEYS=str(keys),
                       MW_BENCH_DATA=str(args.data.resolve()), MW_BENCH_RESULTS=str(output)))
        rows = json.loads(output.read_text(encoding="utf8"))
    report = {"mode": mode, "empty_updates": sum(row["empty"] for row in rows),
              "columns": ["n", "live_exact", "space_exact", "top5_exact"],
              "counts": summarize(inputs, rows), "sha256": hashes,
              "key_us_p50_p95_p99": percentiles(t for r in rows for t in r["key_us"]),
              "space_us_p50_p95_p99": percentiles(r["space_us"] for r in rows)}
    if args.verify_commit:
        report["commit_exact"] = sum(row["commit"] in case[-1] for case, row in zip(inputs, rows))
        report["commit_mismatches"] = sum(row["commit"] != row["space"] for row in rows)
    if contextual and not args.people:
        timings = [row["context_timing"] for row in rows if row["context_timing"]]
        report["context_attempts"] = len(timings)
        report["context_answers"] = sum(t[2] for t in timings)
        if timings:
            report["before_llm_us_p50_p95_p99"] = percentiles(t[0] for t in timings)
            report["llm_wait_us_p50_p95_p99"] = percentiles(t[1] for t in timings)
        # Compare the same model response before and after ranking.
        ranked = [(row["before_ranking"], row["space"], case[-1])
                  for case, row in zip(inputs, rows) if row["before_ranking"] is not None]
        report["ranking_changes"] = sum(before != after for before, after, _ in ranked)
        report["ranking_improved"] = sum(before not in forms and after in forms
                                         for before, after, forms in ranked)
        report["ranking_regressed"] = sum(before in forms and after not in forms
                                          for before, after, forms in ranked)
        report["multi_clause"] = sum(row["clause_count"] > 1 for row in rows)
        report["unchanged_at_space"] = sum(row["live"] == row["space"] for row in rows)
    if contextual:
        report["model"] = model
        report["zenz"] = bool(args.context_config)
        report["transport"] = "tailscale" if args.context_config else "loopback"
    if contextual and not args.people:
        report["model_results"] = sum(row["model_result"] for row in rows)
        report["model_exact"] = sum(row["model_result"] and row["space"] in case[-1]
                                    for case, row in zip(inputs, rows))
    if args.people:
        report["sentence_review"] = {
            "attempted": sum(row["sentence_review"] is not None for row in rows),
            "accepted": sum(row["sentence_review"] is True for row in rows),
            "improved": sum(row["sentence_review"] is True and row["live"] not in case[-1]
                            and row["space"] in case[-1] for case, row in zip(inputs, rows)),
            "regressed": sum(row["sentence_review"] is True and row["live"] in case[-1]
                             and row["space"] not in case[-1] for case, row in zip(inputs, rows)),
        }
        report["multi_clause"] = sum(row["clause_count"] > 1 for row in rows)
        names = [(case[1], name, row) for case, row in zip(inputs, rows)
                 for name in PEOPLE[int(case[1][2:])].split()]
        report["people"] = {
            "total": len(names),
            "first": sum(name in row["space"] for _, name, row in names),
            "missed_sentences": {number: row["space"] for number, name, row in names
                                 if name not in row["space"]},
            "repairs": {case[1]: [row["before_name_repair"], row["space"]]
                        for case, row in zip(inputs, rows) if row["before_name_repair"]
                        and row["before_name_repair"] != row["space"]},
            "first_misses": [number for number, name, row in names if name not in row["space"]],
            "single_clause_total": sum(row["clause_count"] == 1 for _, _, row in names),
            "single_clause_top5": sum(row["clause_count"] == 1 and any(
                name in text for text in row["choices"][:5]) for _, name, row in names),
        }
    print(json.dumps(report, ensure_ascii=False))
    if args.output:
        args.output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf8")


if __name__ == "__main__":
    main()
