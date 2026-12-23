# Memoris

A small, fast Markdown notepad for macOS, Linux and Windows. [日本語](README.ja.md)

![Memoris with a note open](docs/screenshot.png)

- **Live preview.** Headings, bold, lists, tasks, quotes and code look formatted as you type. The marks show only on the line you are editing.
- **Rich paste.** Text copied from a web page or a document arrives as Markdown.
- **Daily note.** One key opens today's note.
- **Search.** Find text in every note in your folder, and jump to the line.
- **Pinned notes.** Keep the notes you use most at the top of the sidebar.
- **Your files stay yours.** Notes are plain `.md` files in a folder you choose, and an Obsidian vault works too. Memoris never writes to a file you only opened, and it keeps both versions when another app changed the same note.
- **Offline.** No account, no telemetry, no network access.

## Status

Developed and checked on macOS. On Linux, Japanese input was checked in a virtual display (not on a real desktop, GNOME or KDE). **Windows has only been type-checked; it has not been built or run yet.** Reports are welcome.

| | Build | Tests | Used by hand | Japanese input |
|---|---|---|---|---|
| macOS (Apple silicon) | yes | yes | partly | prototype only |
| Linux (arm64 container) | yes | yes | no | X11 with fcitx5 and ibus, Wayland with fcitx5 |
| Windows | type-check only | no | no | no |

On Linux with X11, text being converted appears in the input method's window, not in the note.

## Speed

Measured with `scripts/measure.sh` on an M2 Mac with a 100-line note.

| | Measured | Limit |
|---|---|---|
| Launch to window (median, after the first) | 0.26–0.37 s | 0.4 s |
| Memory while idle | 29–39 MB | 50 MB |
| CPU while idle, over 10 s | 0–0.02 s | 0.02 s |
| One keystroke in a 1,000-line note (median) | 1.5 ms | 4 ms |
| Search of 1,000 notes, 6 MB in all | 0.2 s | 0.5 s |
| Executable | 24.1 MB | 30 MB |

## Install

There is no release yet. [Build it](#build) for now. Release builds will not be signed, so the system will warn the first time:

- **macOS:** open the app once, then go to System Settings → Privacy & Security and choose Open Anyway.
- **Windows:** choose More info → Run anyway.

## Keys

On Linux and Windows, use Ctrl in place of ⌘.

| Key | Action |
|---|---|
| ⌘D | Today's note |
| ⌘N | New note |
| ⌘O | Open a file |
| ⇧⌘F | Search all notes (Esc to leave) |
| ⌘\ | Show or hide the sidebar |
| ⌘A | Select the text below the `# title`; press again to include the title |
| ⌘B / ⌘I | Bold / italic |
| ⇧⌘V | Paste as plain text |
| ⇧⌘C | Copy with formatting, for mail and chat (the whole note if nothing is selected) |
| ⌘-click | Open a link |
| ⌘Enter | Check or uncheck the task on this line, or every selected task |
| Tab / ⇧Tab | Indent / outdent |
| ⌘, | Open the settings file |

Click a checkbox to check it. Bullets and checkboxes turn back into `-` and `[ ]` when the caret touches them; tables and code fences do while the caret is inside. Notes are saved 0.3 seconds after you stop typing.

Point at a note in the sidebar and click the pin to pin or unpin it. Right-click a note, a search result or the file name at the bottom to copy its path or show it in Finder (macOS and Windows). Search ignores case, and words separated by spaces must all be on the same line.

`==highlights==`, `[[wiki links]]` and `#tags` are styled, but wiki links and tags do nothing when clicked. Front matter and images are shown as written.

## Settings

⌘, opens `config.toml`. Changes apply when you reopen Memoris.

```toml
folder = "~/Documents/memo"  # where notes are
daily = "daily"              # daily notes, inside that folder
language = "en"              # "en" or "ja"; follows the system if left out
```

| | Settings, recent files and pins |
|---|---|
| macOS | `~/Library/Application Support/memoris` |
| Linux | `~/.config/memoris` |
| Windows | `%APPDATA%\memoris` |

## Build

You need [Rust](https://rustup.rs) and, on macOS, the Xcode command line tools. On Debian or Ubuntu, first install `build-essential pkg-config libxkbcommon-dev libwayland-dev libxcb1-dev`.

```bash
cargo run --release
```

`scripts/package-macos.sh` makes `Memoris.app`. `scripts/linux-ime/run.sh` checks Japanese input on Linux with Docker.

### Add a language

Add it to `Lang` and `Words` in [src/i18n.rs](src/i18n.rs). A missing string is a compile error.

## Licence

[MIT](LICENSE). Memoris is built with [Rune](https://github.com/anomalyco/rune); see [THIRD_PARTY.md](THIRD_PARTY.md) for everything it includes.
