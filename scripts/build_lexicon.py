"""Build a local reading index from EDRDG dictionaries (CC BY-SA 4.0)."""
import argparse
from collections import Counter, defaultdict
import gzip
from pathlib import Path
import shutil
import tempfile
import urllib.request
import xml.etree.ElementTree as ET

SOURCE = "https://www.edrdg.org/pub/Nihongo/"
TYPES = {
    "family or surname": "surname",
    "full name of a particular person": "person",
    "female given name or forename": "given",
    "male given name or forename": "given",
    "given name or forename, gender not specified": "given",
}


def entries(source, names):
    parser = ET.iterparse(source, events=("start", "end"))
    _, root = next(parser)
    for event, entry in parser:
        if event != "end" or entry.tag != "entry":
            continue
        kinds = {"word"}
        if names:
            kinds = {TYPES[node.text] for node in entry.findall("trans/name_type")
                     if node.text in TYPES}
        spellings = {node.findtext("keb"): node.find("ke_pri") is not None
                     for node in entry.findall("k_ele")}
        if not names:
            # Keep kana-only readings for spelling checks, including function
            # words that have no kanji candidate in the conversion index.
            tags = {node.text for node in entry.findall("sense/pos")}
            for node in entry.findall("r_ele"):
                reading = node.findtext("reb", "")
                if not reading or not all("ぁ" <= c <= "ゖ" or c == "ー" for c in reading):
                    continue
                if "particle" in tags and node.find("re_pri") is not None:
                    yield reading, "particle", reading, False
                if tags & {"auxiliary verb", "auxiliary", "copula"}:
                    yield reading, "aux", reading, False
                    # Conjugate auxiliary verbs with a -す ending.
                    if reading.endswith("す") and len(reading) > 1:
                        for suffix in ("した", "して", "し", "せん", "しょう"):
                            form = reading[:-1] + suffix
                            yield form, "aux", form, False
                if not spellings and node.find("re_pri") is not None:
                    yield reading, "kana", reading, True
        if kinds and spellings:
            for node in entry.findall("r_ele"):
                reading = node.findtext("reb", "")
                if not reading or not all("ぁ" <= c <= "ゖ" or c == "ー" for c in reading):
                    continue
                allowed = {item.text for item in node.findall("re_restr")}
                for text, common in spellings.items():
                    if not text or (allowed and text not in allowed):
                        continue
                    if any(c.isspace() for c in text) or text == reading:
                        continue
                    for kind in kinds:
                        yield reading, kind, text, common
        root.clear()


def kanji_entries(source):
    parser = ET.iterparse(source, events=("start", "end"))
    _, root = next(parser)
    for event, entry in parser:
        if event != "end" or entry.tag != "character":
            continue
        char = entry.findtext("literal")
        frequency = int(entry.findtext("misc/freq", "9999"))
        # Keep common and name-use characters ahead of rare historical forms.
        grade = int(entry.findtext("misc/grade", "0"))
        if not grade and frequency == 9999:
            entry.clear()
            continue
        for node in entry.findall("reading_meaning/rmgroup/reading"):
            if node.get("r_type") not in ("ja_on", "ja_kun") or not node.text:
                continue
            # A dot marks okurigana. Keep the complete word for those readings.
            reading, _, ending = node.text.partition(".")
            char_with_ending = char + ending
            reading += ending
            reading = "".join(chr(ord(c) - 96) if "ァ" <= c <= "ヶ" else c for c in reading)
            if all("ぁ" <= c <= "ゖ" or c == "ー" for c in reading):
                yield reading, char_with_ending, frequency
        root.clear()


def build(words, names, output, kanji=None):
    rows = defaultdict(dict)
    frequency = Counter()
    initials = Counter()
    endings = Counter()
    for stream, is_name in ((words, False), (names, True)):
        for reading, kind, text, common in entries(stream, is_name):
            group = rows[reading, kind]
            group[text] = common or group.get(text, False)
            if kind == "given":
                initials[reading[0], text[0]] += 1
                endings[reading[-1], text[-1]] += 1
            if kind == "person":
                # Estimate name popularity from actual full names, without user history.
                for i in range(1, len(text)):
                    frequency["surname", text[:i]] += 1
                    frequency["given", text[i:]] += 1

    if kanji is not None:
        for reading, char, frequency_rank in kanji_entries(kanji):
            rows[reading, "kanji"][char] = False
            frequency["kanji", char] = -frequency_rank

    if not rows:
        raise ValueError("No dictionary entries")
    for (reading, kind), group in sorted(rows.items()):
        def rank(text):
            affinity = 0
            if kind == "given":
                affinity = initials[reading[0], text[0]] * endings[reading[-1], text[-1]]
            return not group[text], -frequency[kind, text], -affinity, text

        ranked = sorted(group, key=rank)
        print(reading, kind, *ranked, sep="\t", file=output)
    return len(rows)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, default=Path("data/lexicon.tsv"))
    parser.add_argument("--source-dir", type=Path, help="Use previously downloaded .gz files")
    args = parser.parse_args()
    args.output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=args.output.parent) as temp:
        folder = args.source_dir or Path(temp)
        words = folder / "JMdict_e.gz"
        names = folder / "JMnedict.xml.gz"
        kanji = folder / "kanjidic2.xml.gz"
        if not args.source_dir:
            for path in (words, names):
                with urllib.request.urlopen(SOURCE + path.name, timeout=30) as response:
                    with path.open("wb") as file:
                        shutil.copyfileobj(response, file)
            with urllib.request.urlopen("https://www.edrdg.org/kanjidic/kanjidic2.xml.gz", timeout=30) as response:
                with kanji.open("wb") as file:
                    shutil.copyfileobj(response, file)
        target = Path(temp) / "index"
        with gzip.open(words) as w, gzip.open(names) as n, target.open("w", encoding="utf-8", newline="\n") as out:
            if kanji.exists():
                with gzip.open(kanji) as k:
                    count = build(w, n, out, k)
            else:
                count = build(w, n, out)
        target.replace(args.output)
        print(f"Built {count} reading groups from EDRDG dictionaries (CC BY-SA 4.0)")


if __name__ == "__main__":
    main()
