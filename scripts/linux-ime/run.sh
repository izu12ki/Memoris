#!/bin/bash
# Docker の中の Linux で、日本語入力を確かめる。作るのは memo-ime コンテナと memo-ime-test イメージだけ。
# 使い方: scripts/linux-ime/run.sh [結果を置くフォルダ]   テストも動かすには TESTS=1
set -euo pipefail
cd "$(dirname "$0")/../.."
OUT=${1:-}
docker build -q -t memo-ime-test scripts/linux-ime > /dev/null
docker rm -f memo-ime > /dev/null 2>&1 || true
docker run -d --name memo-ime memo-ime-test sleep infinity > /dev/null
[ -n "${KEEP:-}" ] || trap 'docker rm -f memo-ime > /dev/null; docker rmi memo-ime-test > /dev/null' EXIT
in_box() { docker exec -e CARGO_PROFILE_DEV_DEBUG=0 -e CARGO_BUILD_JOBS="${JOBS:-4}" -e RUSTFLAGS="-C link-arg=-fuse-ld=mold" memo-ime bash -c ". ~/.cargo/env; cd ~/memo; $1"; }
docker exec memo-ime mkdir -p memo
git ls-files -z -co --exclude-standard | tar --null -T - -cf - | docker exec -i memo-ime tar -xf - -C memo
in_box 'cargo build -q'
[ -z "${TESTS:-}" ] || in_box 'cargo test'
FAIL=0
for kind in fcitx ibus wayland; do
  in_box "MEMO=\$PWD/target/debug/memo dbus-run-session -- scripts/linux-ime/check.sh $kind" || FAIL=1
done
[ -z "$OUT" ] || { mkdir -p "$OUT"; docker cp -q memo-ime:/tmp/out/. "$OUT"; }
exit $FAIL
