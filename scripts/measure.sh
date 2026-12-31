#!/bin/bash
# macOS で、起動時間・メモリ・待機中の CPU・サイズを測り、上限を超えたら 1 で終わる。
# 結果は PR に貼ってもらうので、英語で出す（CONTRIBUTING.md）。
# 使い方: cargo build --release && scripts/measure.sh [実行ファイル]
set -euo pipefail
cd "$(dirname "$0")/.."
BIN=${1:-${CARGO_TARGET_DIR:-target}/release/memoris}
T=$(mktemp -d); PID=
trap '[ -z "$PID" ] || kill "$PID" 2>/dev/null || true; rm -rf "$T"' EXIT
mkdir -p "$T/cfg" "$T/notes"
for n in $(seq 100); do echo "$n 行目は **太字** と [リンク](https://example.com) を含みます。"; done > "$T/notes/t.md"
printf 'folder = "%s"\n' "$T/notes" > "$T/cfg/config.toml"
echo "$T/notes/t.md" > "$T/cfg/recent.txt"

now() { /usr/bin/perl -MTime::HiRes=time -e 'printf "%.6f", time'; }
launch() { # 窓が出るまでの秒数を $TOOK に入れる
  : > "$T/out"
  local from; from=$(now)
  MEMORIS_CONFIG_DIR="$T/cfg" RUNE_CREDENTIALS=memory MEMORIS_TIMING=1 "$BIN" > "$T/out" 2>/dev/null & PID=$!
  for _ in $(seq 100); do grep -q '^ready' "$T/out" && break; sleep 0.05; done
  TOOK=$(awk -v a="$from" '/^ready/ { printf "%.3f", $2 - a }' "$T/out")
  [ -n "$TOOK" ] || { echo "The window did not appear" >&2; exit 1; }
}
stop() { kill "$PID"; wait "$PID" 2>/dev/null || true; PID=; }
cpu() { ps -o time= -p "$PID" | awk -F: '{ s = 0; for (i = 1; i <= NF; i++) s = s * 60 + $i; print s }'; }

for n in $(seq 10); do
  launch
  [ "$n" -eq 1 ] || echo "$TOOK" >> "$T/times"   # 1 回目は OS の準備が入るので除く
  [ "$n" -eq 10 ] || { sleep 0.3; stop; }
done
sleep 5
MEM=$(footprint "$PID" | awk '/Footprint:/ { for (i = 1; i < NF; i++) if ($i == "Footprint:") { v = $(i+1); u = $(i+2) } } END { print (u == "KB") ? v / 1024 : (u == "GB") ? v * 1024 : v }')
sleep 20   # 点滅は 5 秒で止まり、約 15 秒後に一度だけ片づけの処理が入る。落ち着いてから測る
A=$(cpu); sleep 10; B=$(cpu)
stop

FAIL=0
check() { # 名前 値 上限 単位
  if awk -v v="$2" -v m="$3" 'BEGIN { exit !(v <= m) }'; then echo "OK  $1: $2 $4 (limit $3)"; else echo "NG  $1: $2 $4 (limit $3)"; FAIL=1; fi
}
check "Launch to window" "$(sort -n "$T/times" | sed -n 5p)" 0.4 s
check "Idle memory" "$MEM" 50 MB
check "Idle CPU over 10 s" "$(awk -v a="$A" -v b="$B" 'BEGIN { print b - a }')" 0.02 s
check "Executable" "$(stat -f %z "$BIN" | awk '{ printf "%.1f", $1 / 1e6 }')" 33 MB
exit $FAIL
