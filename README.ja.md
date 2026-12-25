# Memoris

macOS・Linux・Windows 向けの、小さくて速い Markdown のメモ帳です。[English](README.md)

**[ダウンロード](https://izu12ki.github.io/Memoris/)** | [できることを画面で見る](https://izu12ki.github.io/Memoris/features.html)

![メモを開いた画面](docs/screenshot.png)

- **書きながら見た目が整う。** 見出し、太字、箇条書き、チェック、引用、コードに書式が付きます。記号が見えるのは編集中の行だけです。
- **貼り付けると Markdown になる。** Web ページや文書からコピーした文章を、Markdown に直して貼ります。
- **表と画像。** 表は罫線つきのままセルを編集でき、画像と GIF は本文の中に出ます。
- **デイリーノート。** 1 つのキーで今日のノートを開きます。
- **横断検索。** フォルダ内のすべてのメモから文章を探し、その行に移ります。
- **ピン留め。** よく使うメモをサイドバーの上に固定します。
- **ただのファイル。** メモは選んだフォルダに `.md` で保存します。Obsidian のフォルダも使えます。開いただけのファイルには書き込みません。ほかのアプリが同じメモを変えていたら、両方を残します。
- **送信しない。** アカウントも利用状況の送信もありません。通信するのは、新しい版があるかを GitHub に確かめるときだけで、オフにもできます。

## 確認状況

macOS で開発・確認しています。Linux は仮想環境で日本語入力まで確認しました（実機、GNOME、KDE は未確認）。**Windows はビルドと自動テストだけで、手での操作は未確認です。** 動作報告を歓迎します。

| | ビルド | 自動テスト | 手での操作 | 日本語入力 |
|---|---|---|---|---|
| macOS（Apple シリコン） | 済み | 済み | 済み | Google 日本語入力 |
| Linux（x86_64、arm64 のコンテナ） | 済み | 済み | 未確認 | X11（fcitx5、ibus）、Wayland（fcitx5） |
| Windows（x86_64） | 済み | 済み | 未確認 | 未確認 |

Linux の X11 では、変換中の文字が本文内ではなく日本語入力の窓に出ます。

## 速さ

同じ M2 の Mac で、同じメモを使い、2 つのアプリを続けて測りました。幅は 3 回分の結果です。Obsidian は 1.16.2 で、設定は初期状態、プラグインは標準のものだけです。

| | Memoris | Obsidian |
|---|---|---|
| 起動からメモが出るまで（2 回目以降の中央値） | 0.25〜0.29 秒 | 0.87〜0.94 秒 |
| 待機中のメモリ | 35 MB | 198〜205 MB |
| 待機中の CPU（10 秒間） | 0.01〜0.03 秒 | 0.20〜0.24 秒 |
| 1,000 行のメモでの 1 文字の入力（中央値） | 1.9〜2.3 ms | 2.4〜6.2 ms |
| 1,000 件・計 6 MB のメモの検索 | 0.2 秒 | 0.01〜0.03 秒 |
| アプリの大きさ | 28 MB | 551 MB |

検索は Obsidian のほうが速く、Memoris は検索のたびに全部のファイルを読み直します。Obsidian のメモリと CPU は全プロセスの合計で、アプリには Intel 用と Apple シリコン用の両方が入っています。1 文字の入力は、画面に出るまでではなく、配置が決まるまでの時間です。Memoris は窓を出さないテストで、Obsidian は実際の窓の中で測りました。測り直すには `scripts/measure.sh` と `scripts/measure-obsidian.mjs` を使います。Memoris の入力と検索の値は `cargo test --release -- --ignored --nocapture` で出ます。

## 入手と更新

Apple シリコンの Mac では、ターミナルで次を実行します。最新版が「アプリケーション」に入り、下に書いた警告も出ません。更新するときも同じコマンドです。メモと設定はそのまま残ります。

```sh
curl -fsSL https://raw.githubusercontent.com/izu12ki/Memoris/main/scripts/install.sh | sh
```

ほかの OS の場合や、手で入れる場合は、[最新のリリース](https://github.com/izu12ki/Memoris/releases/latest)から、お使いの OS のファイルをダウンロードしてください。[ビルド](#ビルド)もできます。最初に開くときに、確認や警告が出ます。

- **macOS:** dmg を開き、Memoris を Applications に移してから、そこから開きます。確認が出たら「開く」を選びます。Apple の公証を受けていない v0.2.0 以前では、一度開いてから、「システム設定」→「プライバシーとセキュリティ」で「このまま開く」を選びます。
- **Windows:** 「詳細情報」→「実行」を選びます。

## キー

Linux と Windows では ⌘ を Ctrl に、⌥⌘F を Ctrl+H に読み替えてください。手前に表示する機能（⇧⌘T）は、Wayland では効きません。

| キー | 動き |
|---|---|
| ⌘D | 今日のノート |
| ⌘N | 新しいメモ |
| ⌘O | ファイルを開く |
| ⌘F | 開いているメモの中を検索（Esc で閉じる） |
| ⌘G / ⇧⌘G | 次 / 前の見つかったところへ |
| ⌥⌘F | メモの中を置換（⌘Enter ですべて置換） |
| ⇧⌘F | すべてのメモを検索（Esc で戻る） |
| ⌘\ | サイドバーを開閉 |
| ⇧⌘T | ほかのアプリより手前に表示 / 解除 |
| ⌘A | `# 題名` を除いて全選択（もう一度押すと題名も含める） |
| ⌘B / ⌘I | 太字 / 斜体 |
| ⌘E | 絵文字を選ぶ |
| ⇧⌘V | 文字のまま貼り付け |
| ⇧⌘C | 書式つきでコピー（メールやチャット向け。選択がなければ全文） |
| ⌘ + クリック | リンクを開く |
| ⌘Enter | その行のチェックを切り替える（複数行を選べばまとめて） |
| Tab / ⇧Tab | 字下げ / 戻す。表の中では次 / 前のセル |
| Enter（表の中） | 下のセルへ。最後の行では行を足す |
| ⌘, | 設定を開く |
| ⌘/ | このキーの一覧を開閉 |

四角をクリックするとチェックが付きます。点と四角は記号にカーソルが触れたとき、コードの囲みは中にカーソルがあるときに、原文に戻ります。入力が止まって 0.3 秒後に自動で保存します。

表は、セルを押すとそのまま書けます。右クリックで、並べ替え、行や列の追加と削除、列の移動・複製・文字揃えができます。列の上のつまみをドラッグすると列が入れ替わり、つまみを押して Backspace を押すと列が消えます。

クリップボードの画像と、コピーした画像ファイルは、メモと同じフォルダに保存して `![[Pasted image 日時.png]]` のように貼ります。表示できるのは PNG、JPEG、GIF、WebP です。`![[名前|300]]` で幅を決められます。画像の行にカーソルがあると、文も見えます。メモリを抑えるため、画面の近くの画像だけを、見えている幅に縮めて読み込みます。GIF はウィンドウが裏にある間は止まります。Web 上の画像は、ダウンロードしないため文のまま表示し、表の中の画像も文のまま表示します。

サイドバーのメモにマウスを乗せると出るピンで、ピン留めを付け外しします。メモ、検索結果、画面下のファイル名を右クリックすると、パスのコピーと Finder での表示を選べます（macOS と Windows）。検索は大文字と小文字を区別せず、空白で区切った語をすべて含む行を探します。

`==強調==`、`[[リンク]]`、`#タグ` は見た目だけで、クリックしても何も起きません。先頭の `---` の設定は書いたまま表示します。

## 設定

⌘, で設定のウィンドウを開きます。変更はすぐに反映し、`config.toml` に保存します。このファイルに書いたコメントは残ります。直接編集したときは、Memoris を開き直すと反映されます。書体は、入っているものの一覧から名前で探して選べます。

```toml
folder = "~/Documents/memo"  # メモのフォルダ
daily = "daily"              # デイリーノートの場所（メモのフォルダの中。変えられるのはこのファイルだけ）
language = "ja"              # "ja" か "en"。書かなければ OS に合わせる
check_updates = true         # 起動時に新しい版があるか確かめる
appearance = "system"        # "system"、"light"、"dark"
accent = "blue"              # blue、purple、pink、orange、green、graphite
text_font = "Hiragino Sans"  # mono_font と interface_font も同じ。書かなければ既定の書体
font_size = 16               # 10〜32
spellcheck = true
pair_brackets = true         # ( を打つと ) も入れる
pair_markdown = true         # **、*、` なども対で入れ、``` には終わりも足す
indent_with_tabs = true      # false なら空白で字下げ
indent_width = 4             # タブ 1 つを空白いくつ分の幅で見せるか（1〜8）
```

更新の確認では、GitHub に新しい版があるかだけを調べます。macOS で「アプリケーション」に入れてある場合は、設定の「更新」を押すと、ダウンロードして署名を確かめ、メモを保存してから、新しい版で開き直します。それ以外の場合は、ダウンロードのページを開きます。`Cargo.toml` の `repository` が空のビルドでは動きません。確認には `curl` を使います。macOS と Windows には最初から入っています。

スペルチェックは、macOS と Windows では OS の機能を、Linux では入っている Hunspell の辞書を使います。コード、URL、タグは調べません。

| | 設定、履歴、ピン留めの場所 |
|---|---|
| macOS | `~/Library/Application Support/memoris` |
| Linux | `~/.config/memoris` |
| Windows | `%APPDATA%\memoris` |

## ビルド

[Rust](https://rustup.rs) が必要です。macOS では Xcode のコマンドラインツールも入れてください。Debian と Ubuntu では、先に `build-essential pkg-config libxkbcommon-dev libwayland-dev libxcb1-dev` を入れます。

### 試しに動かす

```bash
cargo run --release
```

### macOS に入れて使う

先に Memoris を終了してください。開いたままだと、古い版が動き続けます。

```bash
cargo build --release --locked &&
  scripts/package-macos.sh &&
  rm -rf /Applications/Memoris.app &&
  mv dist/Memoris.app /Applications/ &&
  open /Applications/Memoris.app
```

### 確かめる

```bash
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo fmt --check
```

配布用ビルドのあとに `scripts/measure.sh` を動かすと、起動・メモリ・CPU・サイズがスクリプトの中の上限に収まるかを macOS で確かめられます。`scripts/linux-ime/run.sh` は、Docker の中の Linux で日本語入力を確かめます。

### 紹介ページの動画を作り直す

画面が変わったら、`scripts/site-media.py` で `site/media/` の動画と画像を作り直します。`scripts/site-media.py find` のように、名前を付けると 1 つだけ作ります。`ffmpeg`、`cwebp`、`rsvg-convert` が必要です。

### リリースする

`v*` のタグを push すると、Linux と Windows のファイルが入ったリリースの下書きができます。macOS のファイルは、Apple silicon の Mac で作って足します。GitHub の Mac は空きが足りず、ジョブが始まらないことが多いためです。Memoris を終了してから、新しいタグを入れて実行してください。`RUSTFLAGS` は、ホームフォルダのパスをアプリに残さないための指定です。`--notarize` を付けると、アプリに署名して Apple の公証を受けるので、macOS では「開く」を選ぶだけで開けます。配布用の dmg も一緒にできます。キーチェーンの Developer ID Application の証明書、`notarytool store-credentials` で保存した `memoris-notary`、`rsvg-convert` と、ターミナルから Finder を操作する許可が必要です。公証はアプリと dmg の 2 回あり、どちらかが 30 分で終わらなければ、あとで `scripts/package-macos.sh --resume` を実行します。

```bash
TAG=v0.5.0
git switch --detach "$TAG" &&
  cargo clippy --locked --all-targets -- -D warnings &&
  cargo test --locked &&
  RUSTFLAGS="--remap-path-prefix=$HOME=/home" cargo build --release --locked &&
  scripts/package-macos.sh --notarize &&
  open dist/Memoris.app
```

アプリが開いて問題なく動いたら、下書きができるのを待って、ファイルを足します。

```bash
gh release upload "$TAG" dist/memoris-macos-arm64.dmg
git switch main
```

最後に、下書きから「Do not publish yet」の行を消して公開します。公開したら、サイトのダウンロードのリンクを新しい版に直し、`site/index.html` を `main` に push します。

```bash
sed -i '' "s|releases/download/v[0-9.]*/|releases/download/$TAG/|" site/index.html
```

macOS のファイルがないと、「更新」のボタンでも `scripts/install.sh` でもダウンロードできません。

### 言語を足す

[src/i18n.rs](src/i18n.rs) の `Lang` と `Words` に足します。文言が抜けているとコンパイルできません。

## ライセンス

[MIT](LICENSE) です。画面には [Rune](https://github.com/anomalyco/rune) を使っています。含まれるソフトウェアの一覧は [THIRD_PARTY.md](THIRD_PARTY.md) にあります。
