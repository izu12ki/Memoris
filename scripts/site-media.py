#!/usr/bin/env python3
"""機能の紹介ページ（site/features.html）の動画と画像と、README の画像を作り直す。窓は出さない。

使い方: scripts/site-media.py [名前…]   名前は write、paste、readme など。書かなければ全部。
ffmpeg、cwebp、rsvg-convert が要る。
"""
import base64, json, os, pathlib, subprocess, sys, tempfile
from concurrent.futures import ThreadPoolExecutor

ROOT = pathlib.Path(__file__).resolve().parent.parent
OUT = ROOT / "site/media"
SHOT = pathlib.Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")) / "debug/examples/shot"
SIZE = (760, 460)

NOTES = {
    "ja": {
        "trip.md": "# 京都の旅\n\n**10 時の新幹線**に乗る。宿は[駅の近く](https://example.com)。\n\n- [x] 切符を買う\n- [x] 宿を予約する\n- [ ] 傘を持っていく\n\n> 朝の清水寺は、人が少ない。\n",
        "budget.md": "# 旅の予算\n\n| 項目 | 金額 | メモ |\n|---|---:|---|\n| 新幹線 | 27,000 | 往復 |\n| 宿 | 18,000 | 2 泊 |\n| 食事 | 12,000 | |\n\n京都では現金も少し用意する。\n",
        "meeting.md": "# 定例の議題\n\n- 公開日は金曜日にする\n- 金曜日の朝に最後の確認\n- 資料は金曜日までに送る\n\n次の集まりは来週の水曜日。\n",
        "books.md": "# 読みたい本\n\n- 京都の庭を歩く\n- 小さな道具の話\n",
        "ideas.md": "# 思いつき\n\n京都で撮った写真を、1 冊にまとめる。\n",
    },
    "en": {
        "trip.md": "# Kyoto trip\n\nTake the **10 a.m. train**. The hotel is [near the station](https://example.com).\n\n- [x] Buy tickets\n- [x] Book the hotel\n- [ ] Pack an umbrella\n\n> The temple is quiet in the early morning.\n",
        "budget.md": "# Trip budget\n\n| Item | Cost | Note |\n|---|---:|---|\n| Train | 180 | Return |\n| Hotel | 120 | 2 nights |\n| Food | 80 | |\n\nBring some cash to Kyoto.\n",
        "meeting.md": "# Weekly agenda\n\n- Release on Friday\n- Final check on Friday morning\n- Send the slides by Friday\n\nWe meet again next Wednesday.\n",
        "books.md": "# Books to read\n\n- Walking the gardens of Kyoto\n- A history of small tools\n",
        "ideas.md": "# Ideas\n\nMake a photo book from the Kyoto pictures.\n",
    },
}

# README の画像（docs/screenshot.png）のメモ。並びは「最近」の順。
README = {
    "prompt.md": "# Draft a prompt\n\nSummarize the meeting notes in **three points**, and list `decisions` separately. Background is in [this document](https://example.com).\n\n- [x] Collect the notes\n- [ ] Ask for a polite tone\n- [ ] Send it to the team\n\n> Keep it short. Leave names as they are.\n\n```json\n{ \"format\": \"bullets\", \"max\": 3 }\n```\n",
    "2026-12-22.md": "# 2026-12-22\n",
    "thanks.md": "# Thank-you note\n",
    "release.md": "# Release checklist\n",
    "topics.md": "# Meeting topics\n",
    "ideas.md": "# Ideas\n",
}


def key(t, name, **mods):
    return {"t": t, "type": "key", "name": name, **mods}


def typed(t, text, every=0.07):
    """文字を打つ。改行は Enter にする。(出来事, 終わりの時刻) を返す。

    キーの表示にはショートカットだけを出したいので、文字は IME の確定として送る。
    """
    out = []
    for c in text:
        out.append(key(t, "Enter") if c == "\n" else {"t": t, "type": "ime", "commit": c})
        t = round(t + (every * 3 if c == "\n" else every), 3)
    return out, t


def write(ja):
    text = "# 京都の旅\n**10 時の新幹線**に乗る\n\n- [ ] 切符を買う\n傘を持っていく" if ja else \
        "# Kyoto trip\nTake the **10 a.m. train**\n\n- [ ] Buy tickets\nPack an umbrella"
    events, t = typed(0.6, text, 0.09 if ja else 0.065)
    return events + [{"t": t + 0.7, "type": "tap", "x": 55, "y": 157}], t + 2.6


def paste(ja):
    html = "<h2>持ち物</h2><ul><li>傘と<b>歩きやすい靴</b></li><li><a href='https://example.com'>乗り放題の切符</a></li></ul><table><tr><th>日</th><th>行き先</th></tr><tr><td>土曜</td><td>清水寺</td></tr><tr><td>日曜</td><td>嵐山</td></tr></table>" if ja else \
        "<h2>What to pack</h2><ul><li>Umbrella and <b>good shoes</b></li><li><a href='https://example.com'>Day pass</a></li></ul><table><tr><th>Day</th><th>Place</th></tr><tr><td>Saturday</td><td>Kiyomizu</td></tr><tr><td>Sunday</td><td>Arashiyama</td></tr></table>"
    return [{"t": 0.9, "type": "key", "name": "v", "cmd": True},
            {"t": 0.95, "type": "paste", "html": html, "text": "x"}], 3.6


def table(ja):
    a, t = typed(1.5, "お茶とお菓子も" if ja else "Tea and sweets", 0.09)
    b, u = typed(t + 1.0, "お土産" if ja else "Gifts", 0.12)
    c, v = typed(u + 0.7, "5,000" if ja else "40", 0.12)
    return [{"t": 0.8, "type": "tap", "key": "cell-0-3-2"}, *a, key(t + 0.5, "Tab"), *b,
            key(u + 0.3, "Tab"), *c,
            {"t": v + 0.8, "type": "drag", "key": "row-grip-0-4", "to": "row-grip-0-2", "dur": 1.6},
            {"t": v + 3.4, "type": "drag", "key": "grip-0-2", "to": "grip-0-1", "dur": 1.6}], v + 6.5


def find(ja):
    a, t = typed(1.4, "金曜日" if ja else "Friday", 0.12)
    b, u = typed(t + 2.6, "木曜日" if ja else "Thursday", 0.12)
    return [key(0.7, "f", cmd=True), *a, key(t + 0.5, "g", cmd=True), key(t + 1.1, "g", cmd=True),
            key(t + 1.9, "f", cmd=True, alt=True), *b, key(u + 0.8, "Enter", cmd=True)], u + 2.8


def search(ja):
    a, t = typed(1.3, "京都" if ja else "Kyoto", 0.16)
    return [key(0.6, "f", cmd=True, shift=True), *a, {"t": t + 1.4, "type": "tap", "key": "hit-2"}], t + 3.4


def daily(ja):
    a, t = typed(1.5, "朝は散歩。午後に旅の予約をする。" if ja else "Walk in the morning. Book the trip after lunch.",
                 0.08 if ja else 0.05)
    return [key(0.8, "d", cmd=True, shift=True), *a], t + 1.5


# 名前: 最初に開くメモ、サイドバー、台本
CLIPS = {
    "write": ("new.md", False, write),
    "paste": ("new.md", False, paste),
    "table": ("budget.md", False, table),
    "find": ("meeting.md", False, find),
    "search": ("meeting.md", True, search),
    "daily": ("trip.md", True, daily),
}
STILLS = {
    "window": ("trip.md", True, None, []),
    "dark": ("trip.md", True, "dark", []),
    "image": ("photo.md", False, None, []),
    "emoji": ("ideas.md", True, None, [{"t": 0.3, "type": "key", "name": "e", "cmd": True}]),
    "settings": ("trip.md", True, None, [{"t": 0.3, "type": "key", "name": ",", "cmd": True},
                                       {"t": 0.8, "window": "settings", "type": "tap", "key": "tab-appearance"}]),
    "float": ("trip.md", False, None, []),
}


# macOS の信号ボタン。窓を出さずに描くと付かないので、後から重ねる。
LIGHTS = "".join(f'<circle cx="{x}" cy="18" r="6.5" fill="{c}"/>' for x, c in ((20, "#ff5f57"), (43, "#febc2e"), (66, "#28c840")))


def draw(svg, out, width):
    subprocess.run(["rsvg-convert", "-w", str(width), "-o", out], input=svg.encode(), check=True)


def lights(tmp):
    out = tmp / "lights.png"
    draw(f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 86 36">{LIGHTS}</svg>', out, 172)
    return out


def floating(png, out):
    """ほかのアプリの窓に、Memoris の窓を重ねた図。"""
    data = base64.b64encode(png.read_bytes()).decode()
    bars = "".join(f'<rect x="{x}" y="{y}" width="{w}" height="9" rx="4.5" fill="#dfe2e8"/>'
                   for x, y, w in [(84, 176, 250), (84, 200, 236), (84, 224, 252), (84, 248, 190), (84, 288, 244), (84, 312, 252), (84, 336, 214),
                                   (84, 376, 250), (84, 400, 160)])
    draw(f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 760 460">
<defs><filter id="s" x="-20%" y="-20%" width="140%" height="150%"><feDropShadow dx="0" dy="10" stdDeviation="14" flood-opacity=".3"/></filter>
<clipPath id="c"><rect x="330" y="112" width="400" height="310" rx="10"/></clipPath></defs>
<path fill="#c3cbd8" d="M0 0h760v460H0z"/>
<g filter="url(#s)"><rect x="40" y="36" width="600" height="392" rx="10" fill="#fff"/></g>
<path d="M40 76V46a10 10 0 0 1 10-10h580a10 10 0 0 1 10 10v30z" fill="#eceef2"/>
<g fill="#cfd3da"><circle cx="60" cy="56" r="6"/><circle cx="80" cy="56" r="6"/><circle cx="100" cy="56" r="6"/><rect x="190" y="46" width="300" height="20" rx="6" fill="#fff"/></g>
<rect x="84" y="112" width="330" height="22" rx="6" fill="#cfd3da"/>{bars}
<rect x="330" y="112" width="400" height="310" rx="10" fill="#fff" filter="url(#s)"/>
<image x="330" y="112" width="400" height="310" clip-path="url(#c)" href="data:image/png;base64,{data}"/></svg>""", out, 1520)


def setup(tmp, lang, note, sidebar, scheme):
    notes, cfg = tmp / ("メモ" if lang == "ja" else "Notes"), tmp / "cfg"
    notes.mkdir(), cfg.mkdir()
    for name, text in NOTES[lang].items():
        (notes / name).write_text(text)
    (notes / "new.md").write_text("")
    photo = "# 清水寺の朝\n\n![[morning.png|420]]\n\n" if lang == "ja" else "# Morning at the temple\n\n![[morning.png|420]]\n\n"
    (notes / "photo.md").write_text(photo + ("6 時に着いた。まだ静か。\n" if lang == "ja" else "Arrived at six. Still quiet.\n"))
    subprocess.run(["rsvg-convert", "-w", "1260", ROOT / "scripts/site-morning.svg", "-o", notes / "morning.png"], check=True)
    (cfg / "config.toml").write_text(
        f'folder = "{notes}"\nlanguage = "{lang}"\ncheck_updates = false\nspellcheck = false\n'
        + (f'appearance = "{scheme}"\n' if scheme else 'appearance = "light"\n'))
    recent = [note] + [n for n in NOTES[lang] if n != note]
    (cfg / "recent.txt").write_text("".join(f"{notes / n}\n" for n in recent))
    (cfg / "pinned.txt").write_text(f"{notes / 'books.md'}\n")
    if not sidebar:
        (cfg / "sidebar-closed").write_text("")
    return cfg


def run(cfg, *args):
    env = {**os.environ, "MEMORIS_CONFIG_DIR": str(cfg), "RUNE_CREDENTIALS": "memory", "RUNE_PERF_WARN": "0"}
    done = subprocess.run([SHOT, *map(str, args)], env=env, capture_output=True, text=True)
    if done.returncode:
        raise SystemExit(f"{args}: {done.stderr[-1500:]}")


def readme():
    with tempfile.TemporaryDirectory() as tmp:
        tmp = pathlib.Path(tmp)
        notes, cfg, plain = tmp / "Notes", tmp / "cfg", tmp / "plain.png"
        notes.mkdir(), cfg.mkdir()
        for name, text in README.items():
            (notes / name).write_text(text)
        (cfg / "config.toml").write_text(
            f'folder = "{notes}"\nlanguage = "en"\ncheck_updates = false\nspellcheck = false\nappearance = "light"\n')
        pinned = ["topics.md", "ideas.md"]
        (cfg / "recent.txt").write_text("".join(f"{notes / n}\n" for n in README if n not in pinned))
        (cfg / "pinned.txt").write_text("".join(f"{notes / n}\n" for n in pinned))
        run(cfg, "--snap", plain, "--at", 2, "--size", "900x560")
        subprocess.run(["ffmpeg", "-v", "error", "-y", "-i", plain, "-i", lights(tmp), "-filter_complex", "overlay=0:0",
                        "-frames:v", "1", ROOT / "docs/screenshot.png"], check=True)
    return "readme"


def make(job):
    name, lang = job
    with tempfile.TemporaryDirectory() as tmp:
        tmp = pathlib.Path(tmp)
        script, size = tmp / "script.json", ["--size", f"{SIZE[0]}x{SIZE[1]}"]
        if name in CLIPS:
            note, sidebar, plan = CLIPS[name]
            events, seconds = plan(lang == "ja")
            script.write_text(json.dumps(sorted(events, key=lambda e: e["t"])))
            cfg = setup(tmp, lang, note, sidebar, None)
            mp4, raw = OUT / f"{name}.{lang}.mp4", tmp / "raw.mp4"
            run(cfg, "--script", script, "--video", raw, "--duration", f"{seconds:.2f}", "--fps", 30,
                "--crf", 6, "--codec", "h264", "--pointer", "--keys", "bottom-right", *size)
            subprocess.run(["ffmpeg", "-v", "error", "-y", "-i", raw, "-i", lights(tmp), "-filter_complex", "overlay=0:0,format=yuv420p",
                            "-an", "-c:v", "libx264", "-preset", "slow", "-crf", "24", "-movflags", "+faststart", mp4], check=True)
            # 動かす前や、動きを減らす設定の人に見せる、最後の場面。
            png = tmp / "poster.png"
            subprocess.run(["ffmpeg", "-v", "error", "-sseof", "-0.2", "-i", mp4, "-frames:v", "1", png], check=True)
        else:
            note, sidebar, scheme, events = STILLS[name]
            script.write_text(json.dumps(events))
            cfg, png = setup(tmp, lang, note, sidebar, scheme), tmp / "still.png"
            plain = tmp / "plain.png"
            view = {"settings": ["--window", "settings"], "float": ["--size", "400x310"]}.get(name, size)
            # 画像は別のスレッドで読み込むので、実際の時間で待つ。
            wait = ["--realtime"] if name == "image" else []
            run(cfg, "--script", script, "--snap", plain, "--at", 2, *view, *wait)
            if name == "settings":   # 下の空きを切る
                subprocess.run(["ffmpeg", "-v", "error", "-i", plain, "-vf", "crop=iw:823:0:0", png], check=True)
            else:
                subprocess.run(["ffmpeg", "-v", "error", "-i", plain, "-i", lights(tmp), "-filter_complex", "overlay=0:0", png], check=True)
            if name == "float":
                floating(png, png := tmp / "float.png")
        subprocess.run(["cwebp", "-quiet", "-q", "86", png, "-o", OUT / f"{name}.{lang}.webp"], check=True)
    return f"{name}.{lang}"


if __name__ == "__main__":
    OUT.mkdir(exist_ok=True)
    subprocess.run(["cargo", "build", "-q", "--locked", "--example", "shot", "--features", "rune/keys-overlay"], cwd=ROOT, check=True)
    names = sys.argv[1:] or [*CLIPS, *STILLS, "readme"]
    if "readme" in names:
        names.remove("readme")
        print(readme())
    with ThreadPoolExecutor(3) as pool:
        for done in pool.map(make, [(n, lang) for n in names for lang in ("ja", "en")]):
            print(done)
