#!/bin/bash
# dist/Memoris.app を作る。使い方: cargo build --release && scripts/package-macos.sh [--notarize] [実行ファイル]
# --notarize は配布用。Developer ID で署名して Apple の公証を受け、dist/memoris-macos-<arch>.dmg も作る。
# キーチェーンに証明書と、notarytool store-credentials で保存した memoris-notary が要る。
# 付けなければ、この Mac で使うだけの署名にする。
# 公証が時間内に終わらなければ、あとで scripts/package-macos.sh --resume で続きから進める。
set -euo pipefail
MODE=
case "${1:-}" in --notarize | --resume) MODE=$1; shift ;; esac
cd "$(dirname "$0")/.."
BIN=${1:-${CARGO_TARGET_DIR:-target}/release/memoris}
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
APP=dist/Memoris.app
DMG=dist/memoris-macos-$(uname -m).dmg
notary() { xcrun notarytool "$@" --keychain-profile memoris-notary; }
approve() { # $1 を $2 として提出し、結果を待って $1 に付ける。提出済みなら、続きから待つ
  local file=$1 upload=$2 id status
  if [ ! -s dist/notary-id ]; then
    notary submit "$upload" --output-format json | plutil -extract id raw -o dist/notary-id -
  fi
  id=$(cat dist/notary-id)
  notary wait "$id" --timeout 30m || true
  status=$(notary info "$id" --output-format json | plutil -extract status raw -o - -)
  case "$status" in
    Accepted) ;;
    "In Progress") echo "公証がまだ終わっていません。あとで scripts/package-macos.sh --resume を実行してください" >&2; exit 1 ;;
    *) echo "公証に通りませんでした: $status" >&2; notary log "$id" >&2; exit 1 ;;
  esac
  # ネットにつながらない Mac でも確かめられるよう、結果を付ける。
  xcrun stapler staple -q "$file"
  rm dist/notary-id
}
finish() { # dmg から出したアプリだけでも確かめられるよう、アプリと dmg の両方で公証を受ける
  if ! xcrun stapler validate -q "$APP"; then
    # 公証前のものを間違えて配らないよう、提出用の zip は別の名前にする。
    ditto -c -k --keepParent "$APP" dist/notary-upload.zip
    approve "$APP" dist/notary-upload.zip
    rm dist/notary-upload.zip
  fi
  spctl --assess --type execute "$APP"
  if [ ! -e "$DMG" ]; then
    scripts/dmg-macos.sh "$APP" dist/unsigned.dmg > /dev/null
    codesign --timestamp --sign "Developer ID Application" dist/unsigned.dmg
    mv dist/unsigned.dmg "$DMG"
  fi
  xcrun stapler validate -q "$DMG" || approve "$DMG" "$DMG"
  spctl --assess --type open --context context:primary-signature "$DMG"
  echo "$DMG"
}
if [ "$MODE" = --resume ]; then finish; exit; fi
rm -rf "$APP" "$DMG" dist/notary-id dist/notary-upload.zip dist/unsigned.dmg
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
  <key>CFBundleLocalizations</key><array><string>en</string><string>ja</string><string>zh-Hans</string><string>zh-Hant</string><string>ko</string><string>es</string><string>fr</string><string>de</string><string>pt-BR</string></array>
  <key>LSApplicationCategoryType</key><string>public.app-category.productivity</string>
  <key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
if [ "$MODE" = --notarize ]; then
  codesign --force --options runtime --timestamp --sign "Developer ID Application" "$APP"
  finish
else
  codesign --force --sign - "$APP"
  echo "$APP"
fi
