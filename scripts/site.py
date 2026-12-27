#!/usr/bin/env python3
"""サイトを全言語分作る。使い方: scripts/site.py [出力先]   書かなければ dist/site。

site/*.html の `{{名前}}` に、site/i18n/<言語>.json の文言を入れる。文言の抜けや余りがあれば止まる。
`@` で始まる名前は、このスクリプトが入れる。
"""
import html, json, pathlib, re, shutil, sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
SITE = ROOT / "site"
URL = "https://izu12ki.github.io/Memoris/"
# 並びは、切り替えのメニューに出す順。英語だけは一番上のフォルダに置く。
LANGS = {
    "en": "English", "ja": "日本語", "zh-Hans": "简体中文", "zh-Hant": "繁體中文", "ko": "한국어",
    "es": "Español", "fr": "Français", "de": "Deutsch", "pt-BR": "Português (Brasil)",
}
PAGES = ("index.html", "features.html")
SECOND = {"ja": "秒", "zh-Hans": "秒", "zh-Hant": "秒", "ko": "초"}
ISSUE = "https://github.com/izu12ki/Memoris/issues/new"


def folder(lang):
    return "" if lang == "en" else lang.lower() + "/"


def address(lang, page):
    return URL + folder(lang) + ("" if page == "index.html" else page)


def number(lang, text):
    """`{{@n 0–0.01}}` の数を、その言語の書き方にする。"""
    if lang == "ja":
        return text.replace("–", "〜")
    return text.replace(".", ",") if lang in ("es", "fr", "de", "pt-BR") else text


def build(out):
    words = {lang: json.loads((SITE / f"i18n/{lang}.json").read_text(encoding="utf-8")) for lang in LANGS}
    pages = {page: (SITE / page).read_text(encoding="utf-8") for page in PAGES}
    used = {name for page in pages.values() for name in re.findall(r"\{\{([^@}][^}]*)\}\}", page)}
    used.add("report")
    for lang, have in words.items():
        # 訳の誤りを知らせてもらう案内は、英語と日本語には要らない。
        if wrong := used ^ set(have):
            raise SystemExit(f"site/i18n/{lang}.json: 抜けか余り: {', '.join(sorted(wrong))}")
        if empty := [n for n, text in have.items() if not text and n != "report"]:
            raise SystemExit(f"site/i18n/{lang}.json: 空: {', '.join(empty)}")

    if out.exists():
        shutil.rmtree(out)
    shutil.copytree(SITE / "media", out / "media")
    for lang in LANGS:
        (out / folder(lang)).mkdir(exist_ok=True)
        for page, text in pages.items():
            root = "" if lang == "en" else "../"
            here = "./" if page == "index.html" else page
            alternates = [(code, address(code, page)) for code in LANGS] + [("x-default", address("en", page))]
            own = {
                "@lang": lang,
                "@url": address(lang, page),
                "@root": root,
                # 動画と画像は、日本語のほかは英語のものを使う。
                "@media": "ja" if lang == "ja" else "en",
                "@alternates": "\n".join(f'<link rel="alternate" hreflang="{c}" href="{u}">' for c, u in alternates),
                "@languages": "\n".join(
                    f'<li><a href="{root}{folder(code)}{here}" lang="{code}" hreflang="{code}" data-lang="{code}"'
                    + (' aria-current="page"' if code == lang else "") + f">{name}</a></li>"
                    for code, name in LANGS.items()),
                "@language": LANGS[lang],
                "@mb": "Mo" if lang == "fr" else "MB",
                "@second": SECOND.get(lang, "s"),
                "@report": f'<p class="report"><a href="{ISSUE}">{words[lang]["report"]}</a></p>' if words[lang]["report"] else "",
                # ブラウザの言語のページに移すのは、一番上のフォルダだけ。
                "@move": (SITE / "move.js").read_text(encoding="utf-8").strip() if lang == "en" else "",
            }
            fill = {**words[lang], **own}
            # 属性の中では、文言の `"` や `<` が HTML を壊さないようにする。
            text = re.sub(r'="\{\{([^@}]+)\}\}"', lambda m: f'="{html.escape(fill[m[1]])}"', text)
            text = re.sub(r"\{\{@n ([^}]+)\}\}", lambda m: number(lang, m[1]), text)
            text = re.sub(r"\{\{([^}]+)\}\}", lambda m: fill[m[1]], text)
            (out / folder(lang) / page).write_text(text, encoding="utf-8")
    urls = "\n".join(f"  <url><loc>{address(lang, page)}</loc></url>" for page in PAGES for lang in LANGS)
    (out / "sitemap.xml").write_text(
        '<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n'
        f"{urls}\n</urlset>\n", encoding="utf-8")


if __name__ == "__main__":
    target = pathlib.Path(sys.argv[1]) if len(sys.argv) > 1 else ROOT / "dist/site"
    build(target)
    print(target)
