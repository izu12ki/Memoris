#!/bin/bash
# Android に入っている通信のテストを、端末の中で動かす。画面は出さず、アプリも入れない。
# 使い方: ANDROID_SERIAL=emulator-5554 scripts/test-android.sh
# MEMORIS_SYNC_URL（http://localhost:8787 など）と MEMORIS_SYNC_KEY があれば、手元の `npx wrangler dev` にも送る。
# Android SDK（ANDROID_HOME）と NDK、kotlinc、rustup の aarch64-linux-android が要る。Android 12 以降で動く。
set -euo pipefail
cd "$(dirname "$0")/.."
export ANDROID_HOME=${ANDROID_HOME:-$HOME/Library/Android/sdk}
need() { echo "$1" >&2; exit 1; }
# ふだん使っている端末に、黙って入れない。
[ -n "${ANDROID_SERIAL:-}" ] || need "使う端末を ANDROID_SERIAL に入れてください（adb devices で分かります）"
command -v kotlinc > /dev/null || need "kotlinc がありません。brew install kotlin で入れてください"
NDK=${ANDROID_NDK_LATEST_HOME:-$(ls -d "$ANDROID_HOME"/ndk/* | sort -V | tail -1)}
BIN=$(ls -d "$NDK"/toolchains/llvm/prebuilt/*/bin | head -1)
TOOLS=$(ls -d "$ANDROID_HOME"/build-tools/* | sort -V | tail -1)
ADB=$ANDROID_HOME/platform-tools/adb
export CC_aarch64_linux_android=$BIN/aarch64-linux-android31-clang AR_aarch64_linux_android=$BIN/llvm-ar
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER=$CC_aarch64_linux_android
WORK=${CARGO_TARGET_DIR:-target}/test-android
rm -rf "$WORK"
mkdir -p "$WORK"

TEST=$(cargo test --locked --lib --no-run --target aarch64-linux-android --message-format=json |
  sed -n 's/.*"executable":"\([^"]*\)".*/\1/p' | tail -1)
[ -n "$TEST" ] || need "テストを作れませんでした"
"$BIN/llvm-strip" -o "$WORK/memoris-test" "$TEST"
kotlinc android/src/Http.kt -include-runtime -d "$WORK/http.jar" 2> "$WORK/kotlinc.log" || { cat "$WORK/kotlinc.log" >&2; exit 1; }
"$TOOLS/d8" --min-api 31 --output "$WORK/http-dex.jar" "$WORK/http.jar"

ON=/data/local/tmp/memoris-test
"$ADB" shell "rm -rf $ON && mkdir -p $ON"
"$ADB" push "$WORK/memoris-test" "$WORK/http-dex.jar" "$ON/" > /dev/null
trap '"$ADB" shell "rm -rf $ON"' EXIT
run() {
  # libsigchain は、Java を自分で始めるときに、先に読み込んでおく決まり。
  "$ADB" shell "cd $ON && chmod 700 memoris-test && TMPDIR=$ON CLASSPATH=$ON/http-dex.jar LD_PRELOAD=libsigchain.so \
    MEMORIS_SYNC_URL='${MEMORIS_SYNC_URL:-}' MEMORIS_SYNC_KEY='${MEMORIS_SYNC_KEY:-}' ./memoris-test $*" | tee "$WORK/test.log" || true
  # 終わるときに Java を片付けないので、終了コードは当てにならない。1 つも動かないこともあるので、通った数を見る。
  grep -q ' [1-9][0-9]* passed; 0 failed' "$WORK/test.log" || need "テストが通りませんでした"
}
run sync::android
if [ -n "${MEMORIS_SYNC_URL:-}" ]; then
  PORT=${MEMORIS_SYNC_URL##*:}
  "$ADB" reverse "tcp:$PORT" "tcp:$PORT" > /dev/null
  run --ignored speaks_to_a_real_worker
  "$ADB" reverse --remove "tcp:$PORT"
fi
