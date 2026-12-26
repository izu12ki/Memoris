#!/bin/bash
# macOS で、待機中・入力中（type）か、検索中（search）のメモリと CPU を測る。窓が 1 分以内のあいだ出る。
# 使い方: scripts/measure-use.sh type|search [メモの件数]
set -euo pipefail
cd "$(dirname "$0")/.."
cp Cargo.lock scripts/measure-use/Cargo.lock # 配布版と同じ版の部品を使う
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
exec cargo run --quiet --release --manifest-path scripts/measure-use/Cargo.toml -- "$@"
