#!/bin/bash
# dist/memoris-macos-<arch>.zip を作る。使い方: cargo build --release && scripts/package-macos.sh [--notarize] [実行ファイル]
# --notarize は配布用。Developer ID で署名し、Apple の公証を受ける。キーチェーンに証明書と、
# notarytool store-credentials で保存した memoris-notary が要る。付けなければ、この Mac で使うだけの署名にする。
# 公証が時間内に終わらなければ、あとで scripts/package-macos.sh --resume で続きから進める。
set -euo pipefail
MODE=
case "${1:-}" in --notarize | --resume) MODE=$1; shift ;; esac
cd "$(dirname "$0")/.."
BIN=${1:-${CARGO_TARGET_DIR:-target}/release/memoris}
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
APP=dist/Memoris.app
ZIP=dist/memoris-macos-$(uname -m).zip
pack() { rm -f "$ZIP"; ditto -c -k --keepParent "$APP" "$ZIP"; }
notary() { xcrun notarytool "$@" --keychain-profile memoris-notary; }
finish() { # 公証の結果を待ち、アプリに付けて zip を作る
  local id status
  id=$(cat dist/notary-id)
  notary wait "$id" --timeout 30m || true
  status=$(notary info "$id" --output-format json | plutil -extract status raw -o - -)
  case "$status" in
    Accepted) ;;
    "In Progress") echo "公証がまだ終わっていません。あとで scripts/package-macos.sh --resume を実行してください" >&2; exit 1 ;;
    *) echo "公証に通りませんでした: $status" >&2; notary log "$id" >&2; exit 1 ;;
  esac
  # ネットにつながらない Mac でも確かめられるよう、結果をアプリに付ける。
  xcrun stapler staple -q "$APP"
  spctl --assess --type execute "$APP"
  pack
  rm dist/notary-id
  echo "$ZIP"
}
if [ "$MODE" = --resume ]; then finish; exit; fi
rm -rf "$APP" "$ZIP" dist/notary-id
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/memoris"
strip "$APP/Contents/MacOS/memoris" 2>/dev/null
cp LICENSE THIRD_PARTY.md assets/memoris.icns "$APP/Contents/Resources/"
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleIdentifier</key><string>app.memoris.editor</string>
  <key>CFBundleName</key><string>Memoris</string>
  <key>CFBundleExecutable</key><string>memoris</string>
  <key>CFBundleIconFile</key><string>memoris</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleLocalizations</key><array><string>en</string><string>ja</string></array>
  <key>LSApplicationCategoryType</key><string>public.app-category.productivity</string>
  <key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
if [ "$MODE" = --notarize ]; then
  codesign --force --options runtime --timestamp --sign "Developer ID Application" "$APP"
  # 公証前のものを間違えて配らないよう、提出用の zip は別の名前にする。
  ditto -c -k --keepParent "$APP" dist/notary-upload.zip
  notary submit dist/notary-upload.zip --output-format json | plutil -extract id raw -o dist/notary-id -
  rm dist/notary-upload.zip
  finish
else
  codesign --force --sign - "$APP"
  pack
  echo "$ZIP"
fi
