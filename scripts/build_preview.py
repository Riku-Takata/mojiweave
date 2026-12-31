"""Generate a compact local live-conversion index from public language data."""
import argparse
from collections import Counter, defaultdict
from pathlib import Path
import re
import tempfile
import urllib.request

MOZC = "https://raw.githubusercontent.com/google/mozc/83e3c2bc7dd937cdfaeefc12dffce68a1e4a58bb/src/data/dictionary_oss/"
DOCS = "https://raw.githubusercontent.com/vim-jp/vimdoc-ja/ce6b8e31b06ece5d372e54829a70fd53500af6a0/doc/"
SOURCES = {f"dictionary{i:02}.txt": MOZC for i in range(10)}
SOURCES.update({name + ".jax": DOCS for name in
                ("insert", "cmdline", "editing", "options", "map", "eval", "usr_24", "usr_41")})


def build(lexicon, costs, documents):
    words, blocked = {}, set()
    for line in lexicon:
        reading, kind, *forms = line.rstrip().split("\t")
        if kind in ("particle", "aux", "kana"):
            blocked.add(reading)
        elif kind == "word" and 2 <= len(reading) <= 16:
            words[reading] = set(forms)

    # Compare all spellings (even kana and proper names), but only promote
    # an attested general word. Duplicate part-of-speech rows are one vote.
    scores = defaultdict(dict)
    for line in costs:
        reading, _, _, cost, form, *_ = line.rstrip("\r\n").split("\t")
        if (reading in words and reading not in blocked
                and (form in words[reading] or form == reading)):
            group = scores[reading]
            group[form] = min(int(cost), group.get(form, 99999))

    index, parts = {}, defaultdict(set)
    for reading, group in scores.items():
        best, *others = sorted(group, key=group.get)
        if (best in words[reading] and group[best] <= 5000
                and (not others or group[others[0]] - group[best] >= 350)
                and (len(reading) > 2 or len(words[reading]) == 1
                     or re.fullmatch("[一-龯]{2}", best))
                and re.search("[一-龯]", best)):
            index[reading] = best
        for form, cost in group.items():
            if cost <= 6000 and form in words[reading] and re.fullmatch("[一-龯]{2,4}", form):
                parts[form].add(reading)

    # Learn only complete repeated compounds. Never guess by concatenating
    # independently ranked homophones or overwriting an existing word.
    counts = Counter()
    for doc in documents:
        counts.update(run for run in re.findall("[一-龯]+", doc) if 4 <= len(run) <= 8)
    candidates = defaultdict(set)
    for form, count in counts.items():
        if count < 2:
            continue
        for cut in range(2, len(form) - 1):
            left, right = parts.get(form[:cut], ()), parts.get(form[cut:], ())
            if len(left) == len(right) == 1:
                reading = next(iter(left)) + next(iter(right))
                if reading not in words and reading not in blocked:
                    candidates[reading].add(form)
    for reading, forms in candidates.items():
        if len(forms) == 1:
            index[reading] = next(iter(forms))
    return index


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--lexicon", type=Path, default=Path("data/lexicon.tsv"))
    parser.add_argument("--output", type=Path, default=Path("data/preview.tsv"))
    parser.add_argument("--source-dir", type=Path, help="Use cached dictionaryNN.txt and .jax files offline")
    args = parser.parse_args()
    args.output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=args.output.parent) as tmp:
        folder = args.source_dir or Path(tmp)
        if not args.source_dir:
            for name, base in SOURCES.items():
                with urllib.request.urlopen(base + name, timeout=30) as response:
                    (folder / name).write_bytes(response.read())

        def rows():
            for path in sorted(folder.glob("dictionary??.txt")):
                with path.open(encoding="utf-8") as stream:
                    yield from stream

        docs = (path.read_text(encoding="utf-8") for path in folder.glob("*.jax"))
        with args.lexicon.open(encoding="utf-8") as lexicon:
            index = build(lexicon, rows(), docs)
        if not index:
            raise ValueError("No live conversion entries")
        target = Path(tmp) / "preview"
        with target.open("w", encoding="utf-8", newline="\n") as out:
            for reading, form in sorted(index.items()):
                print(reading, form, sep="\t", file=out)
        target.replace(args.output)
        print(f"Built {len(index)} live conversions")


if __name__ == "__main__":
    main()
