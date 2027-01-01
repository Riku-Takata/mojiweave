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


def build(lexicon, costs, documents, sentence_costs=None):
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
        if sentence_costs is not None and 2 <= len(reading) <= 16 and reading not in blocked:
            # Match ordinary dictionary words and their inflected stems. A name
            # sharing the reading alone is insufficient evidence.
            accepted = form in words.get(reading, ()) or (
                len(reading) >= 3 and form == reading and re.fullmatch("[ぁ-ゖー]+", reading)
            )
            if not accepted and re.fullmatch("[ぁ-ゖー]+", reading) and re.fullmatch("[一-龯ぁ-ゖー]+", form):
                for ending, plain in (("っ", "る"), ("り", "る"), ("", "る"),
                                      ("き", "く"), ("し", "す"), ("い", "く")):
                    if ending and not (reading.endswith(ending) and form.endswith(ending)):
                        continue
                    cut = len(ending)
                    stem = reading[:-cut] if cut else reading
                    spelling = form[:-cut] if cut else form
                    if spelling + plain in words.get(stem + plain, ()):
                        accepted = True
                        break
            if accepted and 0 <= int(cost) <= 7000:
                group = sentence_costs[reading]
                group[form] = min(int(cost), group.get(form, 99999))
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
    if args.output.name == "sentence.tsv":
        parser.error("sentence.tsv is reserved for the weighted dictionary")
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
        sentence_costs = defaultdict(dict)
        with args.lexicon.open(encoding="utf-8") as lexicon:
            index = build(lexicon, rows(), docs, sentence_costs)
        if not index:
            raise ValueError("No live conversion entries")
        target = Path(tmp) / "preview"
        with target.open("w", encoding="utf-8", newline="\n") as out:
            for reading, form in sorted(index.items()):
                print(reading, form, sep="\t", file=out)
        costs_target = Path(tmp) / "sentence"
        with costs_target.open("w", encoding="utf-8", newline="\n") as out:
            for reading, forms in sorted(sentence_costs.items()):
                for form, cost in sorted(forms.items(), key=lambda item: (item[1], item[0]))[:8]:
                    print(reading, cost, form, sep="\t", file=out)
        costs_target.replace(args.output.with_name("sentence.tsv"))
        target.replace(args.output)
        print(f"Built {len(index)} live conversions")


if __name__ == "__main__":
    main()
