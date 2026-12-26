#!/bin/bash
# macOS で、検索の前後のメモリと、検索で使う CPU を測る。窓が 15 秒ほど出る。
# 使い方: scripts/measure-search.sh [メモの件数]
set -euo pipefail
cd "$(dirname "$0")/.."
cp Cargo.lock scripts/measure-search/Cargo.lock # 配布版と同じ版の部品を使う
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
exec cargo run --quiet --release --manifest-path scripts/measure-search/Cargo.toml -- "$@"
