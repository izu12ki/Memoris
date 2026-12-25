#!/bin/sh
# macOS に最新の Memoris を入れる。もう入っていれば置き換える。メモと設定には触れない。
# 使い方: curl -fsSL https://raw.githubusercontent.com/izu12ki/Memoris/main/scripts/install.sh | sh
set -eu

# 途中までしか届かなかったときに動かないよう、全体を関数にして最後に呼ぶ。
main() {
  apps=${APPS:-/Applications}
  app="$apps/Memoris.app"
  fail() { echo "Memoris: $1" >&2; exit 1; }

  [ "$(uname -s)" = Darwin ] || fail "this script is for macOS only"
  [ "$(sysctl -n hw.optional.arm64 2>/dev/null)" = 1 ] || fail "the download needs Apple silicon; on an Intel Mac, build it from the source"
  [ -w "$apps" ] || fail "cannot write to $apps"

  tmp=$(mktemp -d)
  # 入れ替えの途中で止まったら、古いものを戻す。
  trap 'hdiutil detach -quiet -force "$tmp/mount" 2>/dev/null || true; [ -e "$app" ] || [ ! -e "$tmp/old.app" ] || mv "$tmp/old.app" "$app"; rm -rf "$tmp"' EXIT
  trap 'exit 1' HUP INT TERM

  echo "Downloading Memoris..."
  curl -fL --progress-bar -o "$tmp/memoris.dmg" \
    https://github.com/izu12ki/Memoris/releases/latest/download/memoris-macos-arm64.dmg || fail "the download failed"
  mkdir "$tmp/mount"
  hdiutil attach -quiet -nobrowse -readonly -noautoopen -mountpoint "$tmp/mount" "$tmp/memoris.dmg" || fail "the downloaded file is damaged"
  ditto "$tmp/mount/Memoris.app" "$tmp/new/Memoris.app"
  codesign --verify --deep --strict "$tmp/new/Memoris.app" || fail "the downloaded app is damaged"
  version=$(defaults read "$tmp/new/Memoris.app/Contents/Info" CFBundleShortVersionString)

  [ ! -e "$app" ] || mv "$app" "$tmp/old.app"
  mv "$tmp/new/Memoris.app" "$app"
  echo "Memoris $version is in $apps."
  if pgrep -qf "^$app/Contents/MacOS/memoris"; then
    echo "Quit Memoris and open it again to use this version."
  fi
}

main
