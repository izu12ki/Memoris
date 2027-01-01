# Memoris

A small, fast Markdown notepad for macOS, Linux, Windows and Android. [日本語](README.ja.md)

**[Download](https://izu12ki.github.io/Memoris/)** | [See what it can do](https://izu12ki.github.io/Memoris/features.html)

![Memoris with a note open](docs/screenshot.png)

- **Live preview.** Headings, bold, lists, tasks, quotes and code look formatted as you type. The marks show only on the line you are editing.
- **Rich paste.** Text copied from a web page or a document arrives as Markdown.
- **Tables and images.** Edit cells in the drawn table, and see images and GIFs in the note.
- **Daily note.** One key opens today's note.
- **Search.** Find text in every note in your folder, and jump to the line.
- **Pinned notes.** Keep the notes you use most at the top of the sidebar.
- **Your files stay yours.** Notes are plain `.md` files in a folder you choose, and an Obsidian vault works too. Memoris never writes to a file you only opened, and when another app changed the same note, it keeps the changes from both.
- **Sync, if you want it.** Use the same notes on your computers and phone through [your own Cloudflare](#sync).
- **Private.** No Memoris account and no telemetry. If you don't use sync, Memoris never sends your notes, and its only connection is to ask GitHub whether there is a new version. You can turn that off.

## Status

Developed and checked on macOS. On Linux, Japanese input was checked in a virtual display (not on a real desktop, GNOME or KDE). **On Windows, only the build and the automated tests have been run; nobody has used it by hand yet.** Reports are welcome.

| | Build | Tests | Used by hand | Japanese input |
|---|---|---|---|---|
| macOS (Apple silicon) | yes | yes | yes | Google Japanese Input |
| Linux (x86_64, arm64 container) | yes | yes | no | X11 with fcitx5 and ibus, Wayland with fcitx5 |
| Windows (x86_64) | yes | yes | no | no |
| Android 12 or later (arm64) | yes | yes | yes, on Android 17 | Gboard |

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

### Android

From v0.13.0, on Android 12 or later (arm64):

1. On the phone, download `memoris-android-arm64.apk` from the [latest release](https://github.com/izu12ki/Memoris/releases/latest) and open it.
2. Android asks before it installs an app from outside Google Play. Allow it for the browser or file app you opened the file with.

Memoris opens in today's note, ready to type. To use the same notes as on your computer, [connect the phone](#connect-a-phone).

To update, download the new file and open it in the same way; your notes and settings stay as they are. When there is a new version, Memoris says so in the list of notes and in Settings.

**Removing the app deletes the notes on the phone.** They are kept inside the app, where other apps cannot see them, and Android does not back them up. Unless you sync, there is no other copy.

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

A new note starts with the heading `# Untitled 1`, already selected, so you can type the title right away. Press Enter or Tab to move on to the text. A title can contain any character. Pasting several lines replaces the heading with what you pasted; if that has no title, Memoris adds one when you leave the note or the window. If you write nothing, no file is created.

The file is named after the title: `# Shopping list` is saved as `Shopping list.md`. If you change the title, the file is renamed when you leave the title line, the note or the window. Characters that do not work in file names on every system, such as `/` and `:`, become `-` in the file name only. If the name is taken, a number is added, as in `Shopping list 2.md`. If you leave the title empty, Memoris fills in `Untitled 1`, or the next free number.

A file whose name matches its title follows the title, even if you named the file yourself. Files with other names keep them, and so do daily notes. If you remove the heading line, the text and the file name stay as they are. `[[wiki links]]` are not rewritten when a note is renamed. Notes that older versions named by date and time, such as `2026-12-29 192344.md`, are renamed when you change their titles. To rename them all at once, press **Rename to match titles** in Settings → General, which is there only if you have such notes. Memoris lists the new names before it changes anything.

Click a table cell to edit it in place. Right-click it to sort, add or delete rows and columns, or to move, duplicate or align a column. Drag the handle above a column to move it, or click the handle and press Backspace to delete the column. The handle to the left of a row works the same way, except that the header row stays first. While you drag, a line shows where the row or column will go. Right-click a row handle to add, move, duplicate or delete rows.

Images on the clipboard and copied image files are saved next to the note and pasted as `![[Pasted image ….png]]`. PNG, JPEG, GIF and WebP are shown; `![[name|300]]` sets the width. The text of an image shows while the caret is on its line. To save memory, only images near the screen are loaded, scaled to the width they are shown at. GIFs stop while the window is in the background. Images on the web stay as text, because Memoris never downloads them, and so do images inside tables.

Point at a note in the sidebar and click the pin to pin or unpin it. Right-click a note, a search result or the file name at the bottom to copy its path or show it in Finder (macOS and Windows). Search ignores case, and words separated by spaces must all be on the same line.

`==highlights==`, `[[wiki links]]` and `#tags` are styled, but wiki links and tags do nothing when clicked. Front matter is shown as written.

## Sync

You can use the same notes on several computers, through a server in your own Cloudflare account. Sync is off until you set it up, and without it your notes never leave your device. It syncs the `.md` notes and the pictures (PNG, JPEG, GIF, WebP) in your notes folder, not your settings or pins. Files and folders whose names start with `.` are never synced, and are not listed as skipped. The time a file was last changed is synced too. Do not use it on a folder that iCloud Drive or Dropbox already syncs.

### Set it up

You need a Cloudflare account and a GitHub or GitLab account. Sync also uses your system's `curl`, version 7.75 or later. If it is missing or too old, Memoris says so, and syncs again by itself once you install or update it. Android does not need `curl`.

1. Open Settings (⌘,) → **Sync**.
2. Press **Open R2** and sign up for R2, Cloudflare's file storage, which holds your pictures. It is free up to 10 GB, but Cloudflare asks for a payment method.
3. Press **Start syncing**. Memoris copies a new key and opens Cloudflare's setup page, which copies the server's code into your GitHub or GitLab account and runs it. Paste the key into `MEMORIS_KEY` there and finish. Leave the other fields as they are, and keep **Protect with Cloudflare Access** off, or Memoris cannot connect.
   - If it says "Your GitHub authorization has expired", open [Installed GitHub Apps](https://github.com/settings/installations), uninstall **Cloudflare Workers and Pages**, then open the setup page again and connect GitHub. Until you connect it again, your other projects that Cloudflare deploys from GitHub stop deploying automatically.
4. The setup screens call the server a Worker. To find its address (`https://…workers.dev`), open **Workers & Pages** in the Cloudflare dashboard and select it. Paste the address into Memoris and press **Connect**.

On your other computers, you do not set up Cloudflare again: press **Copy connection code** on the first one and **Paste connection code** on the other. **Stop syncing** leaves your notes both on the device and in Cloudflare. Updating Memoris does not update the server in your account.

Memoris syncs while it is open: shortly after launch, when you come back to the window and again 5 seconds later, a few seconds after a save or as soon as you leave the window, every minute while the window is in front, and when you quit. When you quit, it sends what you typed and had not sent yet, and waits at most 2 seconds. What was not sent, and changes made by other apps since the last sync, go at the next launch. Offline, you can keep writing; changes are sent once you are connected. Notes written or changed on another computer appear in the list on the left, newest first, up to 20 together with the ones you opened.

If two devices changed the same note, Memoris combines the changes line by line. Lines added in the same place are all kept, with the ones that reached Cloudflare first on top. If both changed the same line, less than half of the earlier note is left, the note was empty or had only its title before, or Memoris cannot tell what it said before, as when another app edited it, the version that reached Cloudflare first keeps the name, and the other is saved beside it as `name (conflict date time).md`. Daily notes are combined even if little is left or there was only a title. When you connect a folder for the first time, notes that differ are kept side by side in the same way, except daily notes, which are combined when possible.

If you change a note's title on one computer, its file is renamed on the others too. Update Memoris on all of them together. Version 0.11.1 and older do not follow the new name: they get a new note, and the old one moves to `removed`. Until then, the old one may briefly show the text `Memoris moved this note: …`.

### Connect a phone

Set up sync on your computer first. Then open Settings → Sync there, press **Connect a phone**, and scan the QR code with the phone's camera. Memoris opens on the phone and shows the server's address; press **Connect**. If the camera does not open Memoris, send the connection code to the phone and use **Paste connection code**. All pictures are downloaded too, also over mobile data.

If you changed the folder for daily notes on your computer, enter the same name on the phone in Settings → General.

### Deleting

A note or picture that you delete on one computer is removed from the others. If it was changed on one and deleted on another, it is kept.

So that a lost folder does not empty every computer, Memoris stops syncing, and sends no deletions, when:

- the notes folder is missing or cannot be read;
- at least half of the known notes and pictures, and at least 10, disappear at once;
- there were two or more and all of them disappear;
- Memoris's settings folder is inside the notes folder;
- you choose another notes folder.

"Known" means already synced, and "at once" means since the last sync. In the two cases that count files, the note window asks you to choose, and nothing is sent or received until you do:

- **Delete everywhere:** the missing files are deleted from Cloudflare and from your other computers, which move them to `removed`. Cloudflare keeps them for 30 days.
- **Restore from server:** Cloudflare's copies are downloaded back into your folder. Nothing is deleted.

Files that you only moved or renamed inside the notes folder do not count, because their contents are still there. Nor does a deleted file that has an identical copy in the folder. They still count if you also edited them (unless Memoris renamed them to match their titles), if another computer has deleted or changed the remaining file, or if the new name, or a folder it is in, starts with `.` and so is not synced. If you are asked after such a move, **Delete everywhere** sends the edited files under their new names and deletes the old ones, but files under a `.` name stay only on this computer. **Restore from server** brings the old names back beside the new ones.

After changing the folder, sync waits until you press **Sync this folder** in Settings → Sync, which combines the two. A file that Memoris cannot read or sync, such as one in an unreadable subfolder, is not counted as deleted.

The computers that receive a deletion are not asked. They move the file to the `removed` folder inside the [settings folder](#settings) and keep it there for at least 30 days. The same happens when you connect a folder that still has a file, unchanged, that was deleted elsewhere. To get one back, press **Open deleted notes folder** in Settings → Sync and move the file into your notes folder. It was renamed to `name (removed date time).md`, so give it its old name back; it then syncs again. The computer where you deleted it has no copy there. The server also keeps deleted files for 30 days, but Memoris has no screen for them yet ([how to fetch one](cloudflare/README.md#get-a-deleted-file-back)).

### Limits

| | Limit | Set by |
|---|---|---|
| One note | 4 MB | Memoris |
| One picture | 25 MB | Memoris |
| All notes together | 0.95 GB | Memoris, to stop before the 1 GB of Cloudflare's free plan |
| All pictures together | 9.5 GB | Memoris, to stop before R2's free 10 GB |
| Deleted notes and pictures | kept 30 days | Memoris |

- A file over its limit is not synced. It stays on your device and is listed in Settings → Sync. If you changed the title of a note that is over the limit, its old name and text stay on the server until the note fits again.
- A file whose name has characters that do not work on every system, such as `\`, is not synced either, and is listed in the same place.
- If you change only upper and lower case in a folder's name, the change is not passed on to your other computers.
- When storage is full, sync shows “Storage full” and Cloudflare takes nothing that needs more space. Your notes are still saved on your device, and what fits is still synced. The rest is tried again when space frees up, when you press **Sync now**, and at the next launch. Deleting still works and frees space 30 days later. A file that you move or rename meanwhile, without editing it, or a note whose title you change, keeps its old name on your other computers until there is space; a new file under that old name waits too.
- The bottom right of the window shows how much you use, and changes colour from 80% of 1 GB or 10 GB, or while some files are not synced. Press it to open Settings → Sync. It counts only what Memoris stores. Cloudflare's free amounts are for your whole account, and R2 use beyond them is billed.
- The free plan also has a daily limit. If you reach it, Memoris says so and sync waits until 00:00 UTC, or a little longer.

### Who can read your notes

Notes travel over HTTPS. They are **not encrypted inside your Cloudflare account**. Anyone who has the key or the connection code can read and change them, so treat both like a password.

The key is kept in the system's credential store (Keychain, Credential Manager, Secret Service or, on Android, one that uses the Android Keystore), never in `config.toml`. If there is no store to use, as on some Linux systems, it is saved in a file named `sync-key` in the settings folder; on macOS and Linux only you can read it.

## Settings

⌘, opens the settings window. Changes apply at once and are kept in `config.toml`, with your comments left in place. You can also edit that file yourself and reopen Memoris. Fonts are picked from a searchable list of those installed.

```toml
folder = "~/Documents/memo"  # where notes are
daily = "daily"              # daily notes, inside that folder (on a computer, only in this file)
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

[sync]                       # written when you connect, removed when you stop syncing
url = "https://memoris-sync.example.workers.dev"
```

The update check only asks GitHub whether there is a new version. On macOS, if Memoris is in Applications, choose Update in Settings to install it: Memoris downloads it, checks its signature, saves your note and reopens. Elsewhere, Android included, the button opens the download page. The check is inactive in builds where `repository` in `Cargo.toml` is empty. It needs `curl`, which macOS and Windows include, except on Android.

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

### Build for Android

You need the Android SDK and NDK (from Android Studio's SDK Manager), a JDK, `kotlinc` (`brew install kotlin`) and `rustup target add aarch64-linux-android`. This makes a separate app called Memoris dev, so it does not touch the notes in the released one:

```bash
scripts/package-android.sh
adb install -r dist/memoris-android-dev.apk
```

### Add a language

Copy [src/i18n/en.rs](src/i18n/en.rs), translate it, and add the language to `Lang` in [src/i18n/mod.rs](src/i18n/mod.rs). A missing string is a compile error. Emoji names come from Unicode: add the language to [scripts/emoji.py](scripts/emoji.py) and run it.

Every language except English and Japanese was translated by an AI and has not been checked by a native speaker. Corrections are welcome.

## Contributing

Bug reports and feature requests are welcome in [Issues](https://github.com/izu12ki/Memoris/issues). Reports from Windows and Linux help the most. Memoris puts being lightweight first, so features that make it slower or use more memory are not accepted. Before sending a pull request, please read [CONTRIBUTING.md](CONTRIBUTING.md).

If Memoris is useful to you, you can support its development on [GitHub Sponsors](https://github.com/sponsors/izu12ki).

## Licence

[MIT](LICENSE). Memoris is built with [Rune](https://github.com/anomalyco/rune); see [THIRD_PARTY.md](THIRD_PARTY.md) for everything it includes.
