#!/bin/bash
# 「アプリケーション」へ移す窓が出る dmg を作る。使い方: scripts/dmg-macos.sh <アプリ> <出力先.dmg>
# 窓の配置は Finder に頼むので、初回はターミナルに Finder の操作を許可する。rsvg-convert が必要。
set -euo pipefail
APP=$1 OUT=$2
ROOT=$(cd "$(dirname "$0")/.." && pwd)
VOLUME=/Volumes/Memoris
[ ! -e "$VOLUME" ] || { echo "$VOLUME を取り出してから、もう一度実行してください" >&2; exit 1; }
T=$(mktemp -d)
MOUNTED=
trap '[ -z "$MOUNTED" ] || hdiutil detach -quiet -force "$VOLUME" || true; rm -rf "$T"' EXIT

mkdir -p "$T/root/.background"
ditto "$APP" "$T/root/Memoris.app"
ln -s /Applications "$T/root/Applications"
for n in 1 2; do rsvg-convert -w $((600 * n)) -h $((400 * n)) "$ROOT/assets/dmg-background.svg" -o "$T/$n.png"; done
tiffutil -cathidpicheck "$T/1.png" "$T/2.png" -out "$T/root/.background/background.tiff" 2> /dev/null

hdiutil create -quiet -srcfolder "$T/root" -volname Memoris -fs HFS+ -format UDRW "$T/rw.dmg"
hdiutil attach -quiet -readwrite -noverify -noautoopen "$T/rw.dmg"
MOUNTED=1
# 窓の高さには、題名の帯の 28 も入る。
osascript > /dev/null <<'SCRIPT'
with timeout of 40 seconds
  tell application "Finder" to tell disk "Memoris"
    open
    tell container window
      set current view to icon view
      set toolbar visible to false
      set statusbar visible to false
      set bounds to {200, 160, 800, 588}
    end tell
    tell icon view options of container window
      set arrangement to not arranged
      set icon size to 112
      set text size to 13
    end tell
    set background picture of icon view options of container window to file ".background:background.tiff"
    set position of item "Memoris.app" to {150, 190}
    set position of item "Applications" to {450, 190}
    update without registering applications
    delay 2
    close
  end tell
end timeout
SCRIPT
# 配置は少し遅れて書かれる。
for _ in $(seq 20); do [ -s "$VOLUME/.DS_Store" ] && break; sleep 0.5; done
[ -s "$VOLUME/.DS_Store" ] || { echo "Finder が窓の配置を保存しませんでした" >&2; exit 1; }
rm -rf "$VOLUME/.fseventsd"
sync
for _ in 1 2 3 4 5; do hdiutil detach -quiet "$VOLUME" && MOUNTED= && break; sleep 1; done
[ -z "$MOUNTED" ] || { echo "$VOLUME を取り出せませんでした" >&2; exit 1; }
rm -f "$OUT"
hdiutil convert -quiet "$T/rw.dmg" -format ULFO -o "$OUT"
echo "$OUT"
