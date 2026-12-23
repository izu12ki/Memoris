#!/bin/bash
# assets/memoris.icns を作り直す。16px と 32px は、線が消えないよう簡略にした SVG から作る。
# 使い方: scripts/icon-macos.sh（rsvg-convert が必要。brew install librsvg）
set -euo pipefail
cd "$(dirname "$0")/../assets"
T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
S=$T/memoris.iconset; mkdir "$S"
png() { sips -z "$1" "$1" memoris.png --out "$S/$2.png" > /dev/null; }
svg() { rsvg-convert -w "$1" -h "$1" "memoris-$1.svg" -o "$S/$2.png"; }
svg 16 icon_16x16
svg 32 icon_16x16@2x
svg 32 icon_32x32
png 64 icon_32x32@2x
for n in 128 256 512; do
  png $n icon_${n}x$n
  png $((n * 2)) icon_${n}x$n@2x
done
iconutil -c icns "$S" -o memoris.icns
