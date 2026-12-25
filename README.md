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
| Launch until the note shows (median, after the first) | 0.25–0.29 s | 0.87–0.94 s |
| Memory while idle | 35 MB | 198–205 MB |
| CPU while idle, over 10 s | 0.01–0.03 s | 0.20–0.24 s |
| One keystroke in a 1,000-line note (median) | 1.9–2.3 ms | 2.4–6.2 ms |
| Search of 1,000 notes, 6 MB in all | 0.2 s | 0.01–0.03 s |
| App size | 28 MB | 551 MB |

Obsidian is faster at search; Memoris reads every file again on each search. Obsidian's memory and CPU are the total of all its processes, and its app holds code for both Intel and Apple silicon. A keystroke is timed up to the layout, not to the screen: Memoris in a test without a window, Obsidian inside its own window. To measure again, use `scripts/measure.sh` and `scripts/measure-obsidian.mjs`; the typing and search figures for Memoris come from `cargo test --release -- --ignored --nocapture`.

## Install or update

On a Mac with Apple silicon, run this in Terminal. It puts the latest version in Applications, without the warning described below. Run it again to update; your notes and settings stay as they are.

```sh
curl -fsSL https://raw.githubusercontent.com/izu12ki/Memoris/main/scripts/install.sh | sh
```

Or download the file for your system from the [latest release](https://github.com/izu12ki/Memoris/releases/latest), or [build it](#build). The system asks or warns you the first time:

- **macOS:** open the disk image, drag Memoris to Applications and open it from there. Then choose Open. For v0.2.0 and earlier, which Apple has not checked, open the app once, then go to System Settings → Privacy & Security and choose Open Anyway.
- **Windows:** choose More info → Run anyway.

## Keys

On Linux and Windows, use Ctrl in place of ⌘, and Ctrl+H for ⌥⌘F. Keeping the window above other apps (⇧⌘T) does not work on Wayland.

| Key | Action |
|---|---|
| ⌘D | Today's note |
| ⌘N | New note |
| ⌘O | Open a file |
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
| ⌘Enter | Check or uncheck the task on this line, or every selected task |
| Tab / ⇧Tab | Indent / outdent. In a table, next / previous cell |
| Enter (in a table) | Cell below. On the last row, add a row |
| ⌘, | Open settings |
| ⌘/ | Show or hide this list of keys |

Click a checkbox to check it. Bullets and checkboxes turn back into `-` and `[ ]` when the caret touches them; code fences do while the caret is inside. Notes are saved 0.3 seconds after you stop typing.

Click a table cell to edit it in place. Right-click it to sort, add or delete rows and columns, or to move, duplicate or align a column. Drag the handle above a column to move it, or click the handle and press Backspace to delete the column.

Images on the clipboard and copied image files are saved next to the note and pasted as `![[Pasted image ….png]]`. PNG, JPEG, GIF and WebP are shown; `![[name|300]]` sets the width. The text of an image shows while the caret is on its line. To save memory, only images near the screen are loaded, scaled to the width they are shown at. GIFs stop while the window is in the background. Images on the web stay as text, because Memoris never downloads them, and so do images inside tables.

Point at a note in the sidebar and click the pin to pin or unpin it. Right-click a note, a search result or the file name at the bottom to copy its path or show it in Finder (macOS and Windows). Search ignores case, and words separated by spaces must all be on the same line.

`==highlights==`, `[[wiki links]]` and `#tags` are styled, but wiki links and tags do nothing when clicked. Front matter is shown as written.

## Settings

⌘, opens the settings window. Changes apply at once and are kept in `config.toml`, with your comments left in place. You can also edit that file yourself and reopen Memoris. Fonts are picked from a searchable list of those installed.

```toml
folder = "~/Documents/memo"  # where notes are
daily = "daily"              # daily notes, inside that folder (only in this file)
language = "en"              # "en" or "ja"; follows the system if left out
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

### Check

```bash
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo fmt --check
```

After a release build, `scripts/measure.sh` checks launch time, memory, CPU and size against the limits set in the script, on macOS. `scripts/linux-ime/run.sh` checks Japanese input on Linux with Docker.

### Remaking the videos on the features page

When the screen changes, run `scripts/site-media.py` to remake the videos and images in `site/media/`. Add a name, as in `scripts/site-media.py find`, to make just one. It needs `ffmpeg`, `cwebp` and `rsvg-convert`.

### Release

Pushing a `v*` tag makes a draft release with the Linux and Windows files. The macOS file is built on a Mac with Apple silicon, because GitHub often has no Mac free to run the job. Quit Memoris, then run this with the new tag. `RUSTFLAGS` keeps your home folder's path out of the app. `--notarize` signs the app and has Apple check it, so macOS only asks whether to open it, and makes the disk image. This needs a Developer ID Application certificate in the keychain, a `notarytool store-credentials` profile named `memoris-notary`, `rsvg-convert`, and permission for the terminal to control Finder. Apple checks the app and then the disk image; if either takes longer than 30 minutes, run `scripts/package-macos.sh --resume` later.

```bash
TAG=v0.5.0
git switch --detach "$TAG" &&
  cargo clippy --locked --all-targets -- -D warnings &&
  cargo test --locked &&
  RUSTFLAGS="--remap-path-prefix=$HOME=/home" cargo build --release --locked &&
  scripts/package-macos.sh --notarize &&
  open dist/Memoris.app
```

If the app opens and works, wait for the draft to appear, then add the file to it:

```bash
gh release upload "$TAG" dist/memoris-macos-arm64.dmg
git switch main
```

Then delete the "Do not publish yet" line from the draft and publish it. Last, point the site's download links at the new version and push `site/index.html` to `main`:

```bash
sed -i '' "s|releases/download/v[0-9.]*/|releases/download/$TAG/|" site/index.html
```

Without the macOS file, neither the Update button nor `scripts/install.sh` can download the app.

### Add a language

Add it to `Lang` and `Words` in [src/i18n.rs](src/i18n.rs). A missing string is a compile error.

## Licence

[MIT](LICENSE). Memoris is built with [Rune](https://github.com/anomalyco/rune); see [THIRD_PARTY.md](THIRD_PARTY.md) for everything it includes.
