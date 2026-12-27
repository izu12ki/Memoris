# Memoris

A small, fast Markdown notepad for macOS, Linux and Windows. [日本語](README.ja.md)

**[Download](https://izu12ki.github.io/Memoris/)** | [See what it can do](https://izu12ki.github.io/Memoris/features.html)

![Memoris with a note open](docs/screenshot.png)

- **Live preview.** Headings, bold, lists, tasks, quotes and code look formatted as you type. The marks show only on the line you are editing.
- **Rich paste.** Text copied from a web page or a document arrives as Markdown.
- **Tables and images.** Edit cells in the drawn table, and see images and GIFs in the note.
- **Daily note.** One key opens today's note.
- **Search.** Find text in every note in your folder, and jump to the line.
- **Pinned notes.** Keep the notes you use most at the top of the sidebar.
- **Your files stay yours.** Notes are plain `.md` files in a folder you choose, and an Obsidian vault works too. Memoris never writes to a file you only opened, and it keeps both versions when another app changed the same note.
- **Private.** No account and no telemetry. The only connection Memoris makes is to ask GitHub whether there is a new version, and you can turn that off.

## Status

Developed and checked on macOS. On Linux, Japanese input was checked in a virtual display (not on a real desktop, GNOME or KDE). **On Windows, only the build and the automated tests have been run; nobody has used it by hand yet.** Reports are welcome.

| | Build | Tests | Used by hand | Japanese input |
|---|---|---|---|---|
| macOS (Apple silicon) | yes | yes | yes | Google Japanese Input |
| Linux (x86_64, arm64 container) | yes | yes | no | X11 with fcitx5 and ibus, Wayland with fcitx5 |
| Windows (x86_64) | yes | yes | no | no |

On Linux with X11, text being converted appears in the input method's window, not in the note.

## Speed

Both apps were measured on the same M2 Mac, one after the other, with the same notes. Each range is three runs. Obsidian is 1.16.2 with only its core plugins and a fresh profile.

| | Memoris | Obsidian |
|---|---|---|
| Launch until the note shows (median, after the first) | 0.22–0.23 s | 0.81–0.82 s |
| One keystroke in a 1,000-line note (median) | 1.6–1.8 ms | 5.0–5.6 ms |
| App size | 28 MB | 529 MB |

| Searching all notes | Memoris | Obsidian |
|---|---|---|
| 1,000 notes (6 MB): first search, 1 s after launch | 22 ms | 341–497 ms |
| 1,000 notes: first search, 11 s after launch | 22 ms | 13–14 ms |
| 1,000 notes: searches after that (median) | 3–4 ms | 8–10 ms |
| 10,000 notes (60 MB): first search, 1 s after launch | 220–226 ms | 4.0–4.5 s |
| 10,000 notes: first search, 11 s after launch | 220–226 ms | 75–76 ms |
| 10,000 notes: searches after that (median) | 40–45 ms | 33–75 ms |

| Finding in the open note | 1,000 lines: Memoris | Obsidian | 100-row table: Memoris | Obsidian | 1,000-row table: Memoris | Obsidian |
|---|---|---|---|---|---|---|
| Find a word | 2.3–2.7 ms | 14 ms | 5.9–6.7 ms | 18–19 ms | 63–65 ms | 21–23 ms |
| Next match | 2.0–2.2 ms | 12 ms | 3.2–3.4 ms | 5–6 ms | 37–38 ms | 8–10 ms |
| Replace one | 2.6–2.7 ms | 12–15 ms | 6.8–7.3 ms | 15–17 ms | 74–79 ms | 24–33 ms |
| Replace all | 40–43 ms | 21–26 ms | 5.0–5.4 ms | 46–47 ms | 64–65 ms | 297–335 ms |

The word is on every line or row, so there are as many matches. Each figure is the median within a run.

Memory and CPU were measured with 1,000 notes in the folder. The last three rows were measured with 10,000.

| Memory and CPU | Memoris | Obsidian |
|---|---|---|
| Idle: memory | 31–32 MB | 191–194 MB |
| Idle: CPU time over 10 s | 0–0.01 s | 0.34–0.42 s |
| Typing: memory | 36–39 MB | 221–224 MB |
| Typing 5 characters a second: CPU time over 10 s | 0.69–0.81 s | 1.50–1.71 s |
| Searching: memory before → after 11 searches | 35–38 → 37–38 MB | 223–235 → 255–264 MB |
| First search after launch: CPU time | 0.15–0.19 s | 0.03 s |
| Next 10 searches: CPU time | 0.19–0.28 s | 0.30–0.39 s |
| Searching 10,000 notes: memory before → after 11 searches | 32–36 → 50–51 MB | 341–342 → 390–392 MB |
| First search of 10,000 notes after launch: CPU time | 1.12–1.18 s | 0.15 s |
| Next 10 searches of 10,000 notes: CPU time | 0.60–0.70 s | 0.67–0.84 s |

In Memoris, the first search reads every note, however long ago the app started. After that, it skips notes that cannot match, and forgets what it learned when it quits. Notes changed in the last few seconds are always read again. Obsidian had built its index in an earlier launch. The searches look for a word that is in one note, and leave out the short wait after a key press. Memory and CPU time were measured in the windows of both apps with a 100-line note open and default settings, and CPU time adds up all cores. Memoris checks spelling once typing has stopped for half a second, so its typing figure has no spelling checks in it. The CPU time of the first search was taken about 10 seconds after launch. In Memoris it includes reading every note, while Obsidian had already loaded them, which is not counted. Obsidian's figures are the total of all its processes, and its app holds code for both Intel and Apple silicon. A keystroke is timed up to the layout, not to the screen. Keystrokes, searches and finding in a note were measured in Memoris in a test without a window, and in Obsidian inside its own window. Finding in a note leaves out Obsidian's short wait before it counts the matches; Memoris marks every match, Obsidian only the current one. To measure again, use `scripts/measure.sh`, `scripts/measure-use.sh` and `scripts/measure-obsidian.mjs`; the typing and search times for Memoris come from `cargo test --release -- --ignored --nocapture`.

## Install or update

On a Mac with Apple silicon, run this in Terminal. It puts the latest version in Applications, without the warning described below. Run it again to update; your notes and settings stay as they are.

```sh
curl -fsSL https://raw.githubusercontent.com/izu12ki/Memoris/main/scripts/install.sh | sh
```

Or download the file for your system from the [latest release](https://github.com/izu12ki/Memoris/releases/latest), or [build it](#build). The system asks or warns you the first time:

- **macOS:** open the disk image, drag Memoris to Applications and open it from there. Then choose Open. For v0.2.0 and earlier, which Apple has not checked, open the app once, then go to System Settings → Privacy & Security and choose Open Anyway.
- **Windows:** choose More info → Run anyway.

## Keys

Most keyboard shortcuts are the same as Obsidian's, except for a few such as ⌘E (emoji), ⌘G (next match), ⌘/ (list of keys) and ⇧⌘T (keep on top).

On Linux and Windows, use Ctrl in place of ⌘, and Ctrl+H for ⌥⌘F. Keeping the window above other apps (⇧⌘T) does not work on Wayland.

| Key | Action |
|---|---|
| ⇧⌘D | Today's note |
| ⌘N | New note |
| ⌘O | Find and open a note, or create it |
| ⇧⌘O | Open a file |
| ⌥⌘← / ⌥⌘→ | Previous / next note you viewed |
| ⌘F | Find in this note (Esc to close) |
| ⌘G / ⇧⌘G | Next / previous match |
| ⌥⌘F | Replace in this note (⌘Enter to replace all) |
| ⇧⌘F | Search all notes (Esc to leave) |
| ⌘\ | Show or hide the sidebar |
| ⇧⌘T | Keep the window above other apps, or stop |
| ⌘A | Select the text below the `# title`; press again to include the title |
| ⌘B / ⌘I | Bold / italic |
| ⌘E | Pick an emoji |
| ⇧⌘V | Paste as plain text |
| ⇧⌘C | Copy with formatting, for mail and chat (the whole note if nothing is selected) |
| ⌘-click | Open a link |
| ⌥Enter | Open the link at the caret |
| ⌘L | Make the line a task; press again to check or uncheck it |
| ⌘Enter | Step the line through bullet, checkbox and checked, then back to bullet |
| ⌘K | Make a link |
| ⌘] / ⌘[ | Indent / outdent the line |
| ⌘D / ⇧⌘K | Delete the line |
| ⌘C / ⌘X | Copy / cut the whole line when nothing is selected |
| Tab / ⇧Tab | Indent / outdent. In a table, next / previous cell |
| Enter (in a table) | Cell below. On the last row, add a row |
| ⌘S | Save now (notes are also saved as you type) |
| ⌘, | Open settings |
| ⌘/ | Show or hide this list of keys |

Click a checkbox to check it. Bullets and checkboxes turn back into `-` and `[ ]` when the caret touches them; code fences do while the caret is inside. Notes are saved 0.3 seconds after you stop typing.

A new note starts with the heading `# Untitled 1`, already selected, so you can type the title right away. Press Enter or Tab to move on to the text. A title can contain any character. Pasting several lines replaces the heading with what you pasted. If you write nothing, no file is created.

Click a table cell to edit it in place. Right-click it to sort, add or delete rows and columns, or to move, duplicate or align a column. Drag the handle above a column to move it, or click the handle and press Backspace to delete the column. The handle to the left of a row works the same way, except that the header row stays first. While you drag, a line shows where the row or column will go. Right-click a row handle to add, move, duplicate or delete rows.

Images on the clipboard and copied image files are saved next to the note and pasted as `![[Pasted image ….png]]`. PNG, JPEG, GIF and WebP are shown; `![[name|300]]` sets the width. The text of an image shows while the caret is on its line. To save memory, only images near the screen are loaded, scaled to the width they are shown at. GIFs stop while the window is in the background. Images on the web stay as text, because Memoris never downloads them, and so do images inside tables.

Point at a note in the sidebar and click the pin to pin or unpin it. Right-click a note, a search result or the file name at the bottom to copy its path or show it in Finder (macOS and Windows). Search ignores case, and words separated by spaces must all be on the same line.

`==highlights==`, `[[wiki links]]` and `#tags` are styled, but wiki links and tags do nothing when clicked. Front matter is shown as written.

## Settings

⌘, opens the settings window. Changes apply at once and are kept in `config.toml`, with your comments left in place. You can also edit that file yourself and reopen Memoris. Fonts are picked from a searchable list of those installed.

```toml
folder = "~/Documents/memo"  # where notes are
daily = "daily"              # daily notes, inside that folder (only in this file)
language = "en"              # en, ja, zh-Hans, zh-Hant, ko, es, fr, de or pt-BR; follows the system if left out
check_updates = true         # look for a new version at launch
appearance = "system"        # "system", "light" or "dark"
accent = "blue"              # blue, purple, pink, orange, green or graphite
text_font = "Georgia"        # also mono_font and interface_font; built-in fonts if left out
font_size = 16               # 10 to 32
spellcheck = true
pair_brackets = true         # ( types ( and )
pair_markdown = true         # the same for **, *, ` and so on; ``` also adds its closing line
indent_with_tabs = true      # false indents with spaces
indent_width = 4             # how many spaces wide a tab looks, 1 to 8
```

The update check only asks GitHub whether there is a new version. On macOS, if Memoris is in Applications, choose Update in Settings to install it: Memoris downloads it, checks its signature, saves your note and reopens. Elsewhere the button opens the download page. The check is inactive in builds where `repository` in `Cargo.toml` is empty. It needs `curl`, which macOS and Windows include.

Spellcheck uses the system's checker on macOS and Windows, and installed Hunspell dictionaries on Linux. Code, URLs and tags are skipped.

| | Settings, recent files and pins |
|---|---|
| macOS | `~/Library/Application Support/memoris` |
| Linux | `~/.config/memoris` |
| Windows | `%APPDATA%\memoris` |

## Build

You need [Rust](https://rustup.rs) and, on macOS, the Xcode command line tools. On Debian or Ubuntu, first install `build-essential pkg-config libxkbcommon-dev libwayland-dev libxcb1-dev`.

### Try it

```bash
cargo run --release
```

### Install your build on macOS

Quit Memoris first; otherwise the old version stays open.

```bash
cargo build --release --locked &&
  scripts/package-macos.sh &&
  rm -rf /Applications/Memoris.app &&
  mv dist/Memoris.app /Applications/ &&
  open /Applications/Memoris.app
```

### Add a language

Copy [src/i18n/en.rs](src/i18n/en.rs), translate it, and add the language to `Lang` in [src/i18n/mod.rs](src/i18n/mod.rs). A missing string is a compile error. Emoji names come from Unicode: add the language to [scripts/emoji.py](scripts/emoji.py) and run it.

Every language except English and Japanese was translated by an AI and has not been checked by a native speaker. Corrections are welcome.

## Contributing

Bug reports and feature requests are welcome in [Issues](https://github.com/izu12ki/Memoris/issues). Reports from Windows and Linux help the most. Memoris puts being lightweight first, so features that make it slower or use more memory are not accepted. Before sending a pull request, please read [CONTRIBUTING.md](CONTRIBUTING.md).

## Licence

[MIT](LICENSE). Memoris is built with [Rune](https://github.com/anomalyco/rune); see [THIRD_PARTY.md](THIRD_PARTY.md) for everything it includes.
