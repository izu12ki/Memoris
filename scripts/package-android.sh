#!/bin/bash
# Android の APK を作る。使い方: scripts/package-android.sh [出力先]（なければ dist/memoris-android-arm64.apk）
# 今は手元で試すためのもので、Android Studio と同じ ~/.android の debug の鍵で署名する。本物の鍵に替えると
# 上書きできず、アプリを消すとメモも消えるので、後で配るものとは別のアプリ（.dev）にする。
# Android SDK（ANDROID_HOME）と NDK、kotlinc、JDK、rustup の aarch64-linux-android が要る。
set -euo pipefail
cd "$(dirname "$0")/.."
OUT=${1:-dist/memoris-android-arm64.apk}
TARGET=${CARGO_TARGET_DIR:-target}
export ANDROID_HOME=${ANDROID_HOME:-$HOME/Library/Android/sdk}

need() { echo "$1" >&2; exit 1; }
[ -d "$ANDROID_HOME/platforms" ] || need "Android SDK がありません。Android Studio で入れて、場所を ANDROID_HOME に入れてください"
[ -n "${ANDROID_NDK_LATEST_HOME:-}" ] || [ -d "$ANDROID_HOME/ndk" ] || need "Android NDK がありません。Android Studio の SDK Manager で入れてください"
command -v kotlinc > /dev/null || need "kotlinc がありません。brew install kotlin で入れてください"
command -v keytool > /dev/null || need "JDK がありません。brew install openjdk で入れてください"
rustup target list --installed | grep -qx aarch64-linux-android || need "rustup target add aarch64-linux-android を実行してください"

# APK を組み立てる道具は、アプリが使う Rune と同じ版にする。
REV=$(sed -n 's/^rune-json = .*rev = "\([0-9a-f]*\)".*/\1/p' Cargo.toml)
[ -n "$REV" ] || need "Cargo.toml に Rune の版が見つかりません"
TOOLS=$TARGET/tools/rune-$REV
[ -x "$TOOLS/bin/rune" ] ||
  cargo install --locked --git https://github.com/anomalyco/rune --rev "$REV" --root "$TOOLS" rune-cli

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
IFS=. read -r MAJOR MINOR PATCH <<< "$VERSION"
CODE=$((MAJOR * 10000 + MINOR * 100 + PATCH))
WORK=$TARGET/package-android
rm -rf "$WORK"
mkdir -p "$WORK/apk" "$(dirname "$OUT")"
sed -e "s/android:versionCode=\"0\"/android:versionCode=\"$CODE\"/" \
  -e "s/android:versionName=\"0.0.0\"/android:versionName=\"$VERSION\"/" \
  -e 's/package="io.github.izu12ki.memoris"/package="io.github.izu12ki.memoris.dev"/' \
  -e 's/"io.github.izu12ki.memoris.rune.clipboard"/"io.github.izu12ki.memoris.dev.rune.clipboard"/' \
  -e 's/android:label="Memoris"/android:label="Memoris dev"/' \
  android/AndroidManifest.xml > "$WORK/AndroidManifest.xml"
KEY=$HOME/.android/debug.keystore
if [ ! -f "$KEY" ]; then
  mkdir -p "$(dirname "$KEY")"
  keytool -genkeypair -keystore "$KEY" -storepass android -keypass android -alias androiddebugkey \
    -keyalg RSA -keysize 2048 -validity 10000 -dname "CN=Android Debug,O=Android,C=US"
fi
"$TOOLS/bin/rune" android build --release --abi arm64-v8a --strip symbols \
  --android-manifest "$WORK/AndroidManifest.xml" --res android/res --source android/src -o "$WORK/apk" \
  --keystore "$KEY" --key-alias androiddebugkey --store-pass android --key-pass android
cp "$WORK"/apk/*.apk "$OUT"
echo "$OUT ($VERSION, $CODE)"
