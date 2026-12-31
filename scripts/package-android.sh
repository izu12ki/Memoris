#!/bin/bash
# Android の APK を作る。使い方: scripts/package-android.sh [--release] [出力先]
# --release は配布用。scripts/android-key.sh で作った鍵で署名し、dist/memoris-android-arm64.apk を作る。
# 付けなければ手元で試すためのもので、dist/memoris-android-dev.apk を作る。Android Studio と同じ ~/.android の
# debug の鍵で署名する。配るものと一緒に入れられるよう、別のアプリ（.dev）にする。
# EXTRA_ASSET=ファイル を付けると、APK の assets に入れる。Google の開発者の確認で、鍵の持ち主だと示すときに使う。
# Android SDK（ANDROID_HOME）と NDK、kotlinc、JDK、rustup の aarch64-linux-android が要る。
set -euo pipefail
MODE=dev
if [ "${1:-}" = --release ]; then MODE=release; shift; fi
need() { echo "$1" >&2; exit 1; }
case "$#:${1:-}" in 0: | 1:[!-]*) ;; *) need "使い方: scripts/package-android.sh [--release] [出力先]" ;; esac
cd "$(dirname "$0")/.."
if [ "$MODE" = release ]; then OUT=${1:-dist/memoris-android-arm64.apk}; else OUT=${1:-dist/memoris-android-dev.apk}; fi
[ ! -d "$OUT" ] || need "出力先は、フォルダではなくファイルの名前で書いてください: $OUT"
# 失敗したときに、前に作ったものを配ってしまわないようにする。
rm -f "$OUT"
# ビルドする部品に、配布用の鍵のパスワードを渡さない。
RELEASE_PASS=${MEMORIS_ANDROID_KEY_PASS:-}
unset MEMORIS_ANDROID_KEY_PASS
TARGET=${CARGO_TARGET_DIR:-target}
export ANDROID_HOME=${ANDROID_HOME:-$HOME/Library/Android/sdk}

[ -d "$ANDROID_HOME/platforms" ] || need "Android SDK がありません。Android Studio で入れて、場所を ANDROID_HOME に入れてください"
[ -n "${ANDROID_NDK_LATEST_HOME:-}" ] || [ -d "$ANDROID_HOME/ndk" ] || need "Android NDK がありません。Android Studio の SDK Manager で入れてください"
command -v kotlinc > /dev/null || need "kotlinc がありません。brew install kotlin で入れてください"
command -v keytool > /dev/null || need "JDK がありません。brew install openjdk で入れてください"
rustup target list --installed | grep -qx aarch64-linux-android || need "rustup target add aarch64-linux-android を実行してください"
BUILD_TOOLS=$(ls -d "$ANDROID_HOME"/build-tools/* | sort -V | tail -1)
[ -x "$BUILD_TOOLS/apksigner" ] || need "Android SDK の Build-Tools がありません。Android Studio の SDK Manager で入れてください"
CERT=android/release-key.sha256   # 配布用の鍵の、公開してよい指紋
DEBUG_KEY=$HOME/.android/debug.keystore
KEY=$DEBUG_KEY KEY_ALIAS=androiddebugkey
if [ "$MODE" = release ]; then
  KEY=${MEMORIS_ANDROID_KEY:-$HOME/.memoris/android-release.p12} KEY_ALIAS=memoris
  # 別の鍵で署名したものは上書きできないので、なくても作り直さない。
  [ -f "$KEY" ] || need "配布用の鍵がありません: ${KEY}。控えから戻してください。まだ 1 度も作っていなければ scripts/android-key.sh で作ります"
  [ -f "$CERT" ] || need "配布用の鍵の指紋がありません: $CERT"
fi
# rune は --locked を付けずにビルドするので、先に確かめる。
cargo metadata --locked --format-version 1 > /dev/null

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
mkdir -p "$WORK/apk" "$WORK/assets" "$(dirname "$OUT")"
sed -e "s/android:versionCode=\"0\"/android:versionCode=\"$CODE\"/" \
  -e "s/android:versionName=\"0.0.0\"/android:versionName=\"$VERSION\"/" \
  android/AndroidManifest.xml > "$WORK/AndroidManifest.xml"
if [ "$MODE" = dev ]; then
  sed -i.bak -e 's/package="io.github.izu12ki.memoris"/package="io.github.izu12ki.memoris.dev"/' \
    -e 's/"io.github.izu12ki.memoris.rune.clipboard"/"io.github.izu12ki.memoris.dev.rune.clipboard"/' \
    -e 's/android:label="Memoris"/android:label="Memoris dev"/' "$WORK/AndroidManifest.xml"
fi
if [ ! -f "$DEBUG_KEY" ]; then
  mkdir -p "$(dirname "$DEBUG_KEY")"
  keytool -genkeypair -keystore "$DEBUG_KEY" -storepass android -keypass android -alias androiddebugkey \
    -keyalg RSA -keysize 2048 -validity 10000 -dname "CN=Android Debug,O=Android,C=US"
fi
# ホームフォルダのパスを、アプリに残さない。
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=/home"
# ここでは debug の鍵で署名し、配布用の鍵は、ビルドが終わってから使う。
"$TOOLS/bin/rune" android build --release --abi arm64-v8a --strip symbols \
  --android-manifest "$WORK/AndroidManifest.xml" --res android/res --source android/src -o "$WORK/apk" \
  --keystore "$DEBUG_KEY" --key-alias androiddebugkey --store-pass android --key-pass android
APK=$WORK/memoris.apk
cp "$WORK"/apk/*.apk "$APK"
cp LICENSE THIRD_PARTY.md ${EXTRA_ASSET:+"$EXTRA_ASSET"} "$WORK/assets/"
(cd "$WORK" && zip -q -X -r memoris.apk assets)
"$BUILD_TOOLS/zipalign" -f -P 16 4 "$APK" "$WORK/aligned.apk"
if [ "$MODE" = release ]; then
  KEY_PASS=${RELEASE_PASS:-$(security find-generic-password -s memoris-android -w)} ||
    need "鍵のパスワードがキーチェーンにありません（memoris-android）。控えから戻してください"
else
  KEY_PASS=android
fi
# 途中のものを配らないよう、すべて確かめてから出力先に置く。
KEY_PASS=$KEY_PASS "$BUILD_TOOLS/apksigner" sign --ks "$KEY" --ks-key-alias "$KEY_ALIAS" --ks-pass env:KEY_PASS \
  --out "$WORK/signed.apk" "$WORK/aligned.apk"
"$BUILD_TOOLS/zipalign" -c -P 16 4 "$WORK/signed.apk" || need "APK の並びが正しくありません"
CERTS=$("$BUILD_TOOLS/apksigner" verify --print-certs "$WORK/signed.apk")
# 違う鍵で署名したものを配ると、入れている人はアプリを消さないと更新できない。
if [ "$MODE" = release ] && ! grep -qxF "Signer #1 certificate SHA-256 digest: $(cat "$CERT")" <<< "$CERTS"; then
  need "$CERT と違う鍵で署名されています"
fi
mkdir "$WORK/check"
unzip -q "$WORK/signed.apk" -d "$WORK/check"
if grep -rqaF "$HOME" "$WORK/check"; then need "ホームフォルダのパスが APK に残っています"; fi
mv "$WORK/signed.apk" "$OUT"
grep 'SHA-256' <<< "$CERTS"
echo "$OUT ($VERSION, $CODE)"
