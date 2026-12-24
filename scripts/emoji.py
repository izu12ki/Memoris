#!/usr/bin/env python3
"""assets/emoji.tsv を作る。使い方: scripts/emoji.py
1 行に 1 つ、絵文字・英語の名前・日本語の名前・探すための語をタブで区切る。`=` だけの行で分類を分ける。"""
import json, pathlib, re, urllib.request

# 新しすぎる絵文字は、少し前の OS の書体にない。
EMOJI = "https://unicode.org/Public/emoji/15.1/emoji-test.txt"
CLDR = "https://raw.githubusercontent.com/unicode-org/cldr-json/48.0.0/cldr-json"
LICENSE = "https://www.unicode.org/license.txt"
# 画面の分類。並びは src/app/emoji.rs の TABS と同じ。
GROUPS = [
    ("Smileys & Emotion", "People & Body"),
    ("Animals & Nature",),
    ("Food & Drink",),
    ("Activities",),
    ("Travel & Places",),
    ("Objects",),
    ("Symbols",),
    ("Flags",),
]


def fetch(url):
    with urllib.request.urlopen(url, timeout=60) as r:
        return r.read().decode()


def words(lang):
    found = {}
    for package, name in (("annotations", "annotations"), ("annotations-derived", "annotationsDerived")):
        found |= json.loads(fetch(f"{CLDR}/cldr-{package}-full/{name}/{lang}/annotations.json"))[name]["annotations"]
    return found


def fold(s):
    """小文字にし、ひらがなをカタカナにそろえる。src/app/emoji.rs の fold と同じ。"""
    return "".join(chr(ord(c) + 0x60) if "ぁ" <= c <= "ゖ" else c for c in s.lower())


en, ja = words("en"), words("ja")
groups, group = {}, None
for line in fetch(EMOJI).splitlines():
    if line.startswith("# group:"):
        group = groups.setdefault(line[8:].strip(), [])
    m = re.match(r"[0-9A-F ]+; fully-qualified\s+# (\S+) E[\d.]+ (.*)", line)
    # 右向きの人は、macOS の書体では左向きの絵の反転で、Rune が描けずに空白になる。
    if m and "skin tone" not in m[2] and "facing right" not in m[2]:
        emoji = m[1]
        notes = [lang.get(emoji.replace("\ufe0f", "")) or lang[emoji] for lang in (en, ja)]
        names = [n["tts"][0] for n in notes]
        search = dict.fromkeys(fold(w) for n in notes for w in n["tts"] + n.get("default", []))
        group.append("\t".join([emoji, *names, "|".join(search)]))

assets = pathlib.Path(__file__).parent.parent / "assets"
text = "\n=\n".join("\n".join(e for name in names for e in groups[name]) for names in GROUPS)
(assets / "emoji.tsv").write_text(text + "\n")
(assets / "emoji-LICENSE.txt").write_text(fetch(LICENSE).strip() + "\n")
