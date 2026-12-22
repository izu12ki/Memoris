# memo

macOS・Linux・Windows 向けの、小さくて速い Markdown のメモ帳です。[English](README.md)

![メモを開いた画面](docs/screenshot.png)

- **書きながら見た目が整う。** 見出し、太字、箇条書き、チェック、引用、コードに書式が付きます。記号が見えるのは編集中の行だけです。
- **貼り付けると Markdown になる。** Web ページや文書からコピーした文章を、Markdown に直して貼ります。
- **デイリーノート。** 1 つのキーで今日のノートを開きます。
- **ただのファイル。** メモは選んだフォルダに `.md` で保存します。Obsidian のフォルダも使えます。開いただけのファイルには書き込みません。ほかのアプリが同じメモを変えていたら、両方を残します。
- **オフライン。** アカウントも利用状況の送信もなく、ネットワークに接続しません。

## 確認状況

macOS で開発・確認しています。Linux は仮想環境で日本語入力まで確認しました（実機、GNOME、KDE は未確認）。**Windows は型の検査だけで、ビルドも動作も未確認です。** 動作報告を歓迎します。

| | ビルド | 自動テスト | 手での操作 | 日本語入力 |
|---|---|---|---|---|
| macOS（Apple シリコン） | 済み | 済み | 一部 | 試作でのみ確認 |
| Linux（arm64 のコンテナ） | 済み | 済み | 未確認 | X11（fcitx5、ibus）、Wayland（fcitx5） |
| Windows | 型の検査のみ | 未確認 | 未確認 | 未確認 |

Linux の X11 では、変換中の文字が本文内ではなく日本語入力の窓に出ます。

## 速さ

M2 の Mac で、100 行のメモを開いて `scripts/measure.sh` で測りました。

| | 実測 | 上限 |
|---|---|---|
| 起動から窓が出るまで（2 回目以降の中央値） | 0.34〜0.37 秒 | 0.4 秒 |
| 待機中のメモリ | 29–39 MB | 50 MB |
| 待機中の CPU（10 秒間） | 0〜0.02 秒 | 0.02 秒 |
| 1,000 行のメモでの 1 文字の入力（中央値） | 1.4 ms | 4 ms |
| 実行ファイル | 23.9 MB | 30 MB |

## 入手

配布物はまだありません。今は[ビルド](#ビルド)してください。配布物には署名しないため、最初に開くときに警告が出ます。

- **macOS:** 一度開いてから、「システム設定」→「プライバシーとセキュリティ」で「このまま開く」を選びます。
- **Windows:** 「詳細情報」→「実行」を選びます。

## キー

Linux と Windows では ⌘ を Ctrl に読み替えてください。

| キー | 動き |
|---|---|
| ⌘D | 今日のノート |
| ⌘N | 新しいメモ |
| ⌘O | ファイルを開く |
| ⌘B / ⌘I | 太字 / 斜体 |
| ⇧⌘V | 文字のまま貼り付け |
| ⇧⌘C | 書式つきでコピー（メールやチャット向け。選択がなければ全文） |
| ⌘ + クリック | リンクを開く |
| Tab / ⇧Tab | 字下げ / 戻す |
| ⌘, | 設定ファイルを開く |

`[ ]` をクリックするとチェックが付きます。入力が止まって 0.3 秒後に自動で保存します。

表、`---` の設定、`[[リンク]]` は書いたまま表示し、変更しません。

## 設定

⌘, で `config.toml` を開きます。memo を開き直すと反映されます。

```toml
folder = "~/Documents/memo"  # メモのフォルダ
daily = "daily"              # デイリーノートの場所（メモのフォルダの中）
language = "ja"              # "ja" か "en"。書かなければ OS に合わせる
```

| | 設定と履歴の場所 |
|---|---|
| macOS | `~/Library/Application Support/memo` |
| Linux | `~/.config/memo` |
| Windows | `%APPDATA%\memo` |

## ビルド

[Rust](https://rustup.rs) が必要です。macOS では Xcode のコマンドラインツールも入れてください。Debian と Ubuntu では、先に `build-essential pkg-config libxkbcommon-dev libwayland-dev libxcb1-dev` を入れます。

```bash
cargo run --release
```

`scripts/package-macos.sh` で `memo.app` を作れます。`scripts/linux-ime/run.sh` は、Docker の中の Linux で日本語入力を確かめます。

### 言語を足す

[src/i18n.rs](src/i18n.rs) の `Lang` と `Words` に足します。文言が抜けているとコンパイルできません。

## ライセンス

[MIT](LICENSE) です。画面には [Rune](https://github.com/anomalyco/rune) を使っています。含まれるソフトウェアの一覧は [THIRD_PARTY.md](THIRD_PARTY.md) にあります。
