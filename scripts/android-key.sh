#!/bin/bash
# Android 版に署名する鍵を作る。1 度だけ実行する。使い方: scripts/android-key.sh
# 鍵をなくすと、もう入れている人は、アプリを消さないと新しい版にできない（消すとメモも消える）。
# パスワードは自動で作ってキーチェーンに入れ、画面には出さない。
set -euo pipefail
KEY=${MEMORIS_ANDROID_KEY:-$HOME/.memoris/android-release.p12}
NAME=memoris-android
CERT=$(cd "$(dirname "$0")/.." && pwd)/android/release-key.sha256
need() { echo "$1" >&2; exit 1; }
command -v keytool > /dev/null || need "JDK がありません。brew install openjdk で入れてください"
[ ! -e "$CERT" ] || need "配布用の鍵は、もう作ってあります（${CERT}）。控えから戻してください"
[ ! -e "$KEY" ] || need "鍵はもうあります: $KEY"
! security find-generic-password -s "$NAME" > /dev/null 2>&1 ||
  need "鍵のパスワードが、もうキーチェーンにあります（${NAME}）。控えから鍵を $KEY に戻してください"
mkdir -p "$(dirname "$KEY")"
chmod 700 "$(dirname "$KEY")"
PASS=$(openssl rand -hex 24)
export PASS
# 途中で止まったら、作りかけのものを残さない。
trap 'security delete-generic-password -s "$NAME" > /dev/null 2>&1 || true; rm -f "$KEY" "$CERT"' EXIT
trap 'exit 1' HUP INT TERM
# ほかから見える引数には、パスワードを書かない。先に保管できてから、鍵を作る。
security -i <<< "add-generic-password -a memoris -s $NAME -w $PASS"
[ "$(security find-generic-password -s "$NAME" -w)" = "$PASS" ] || need "パスワードをキーチェーンに入れられませんでした"
# 名前は APK を持つ人なら誰でも読めるので、アプリの名前だけにする。
keytool -genkeypair -keystore "$KEY" -storetype PKCS12 -storepass:env PASS -alias memoris \
  -keyalg RSA -keysize 4096 -validity 36500 -dname "CN=Memoris"
chmod 600 "$KEY"
keytool -list -v -keystore "$KEY" -storepass:env PASS -alias memoris |
  sed -n 's/.*SHA256: *//p' | tr -d ':\n' | tr 'A-F' 'a-f' > "$CERT"
[ "$(wc -c < "$CERT")" -eq 64 ] || need "鍵の指紋を読めませんでした"
trap - EXIT
echo "鍵を作りました: $KEY"
echo "指紋（SHA-256）: $(cat "$CERT")"
echo "android/release-key.sha256 をコミットしてください。リリースのたびに、同じ鍵かどうかを確かめます。"
cat <<MESSAGE

次の 2 つを、この Mac のほかに 2 か所以上に控えてください（パスワード管理アプリと、外付けのディスクなど）。
  1. ファイル $KEY
  2. パスワード。次のコマンドで見られます: security find-generic-password -s $NAME -w
MESSAGE
