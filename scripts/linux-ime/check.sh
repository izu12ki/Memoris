#!/bin/bash
# コンテナの中で、本物の Mozc を使って日本語を入力する。引数: fcitx | ibus | wayland
set -u
KIND=$1; T=$(mktemp -d); NOTE=$T/notes/t.md; OUT=${OUT:-/tmp/out}
export LANG=ja_JP.UTF-8 MEMORIS_CONFIG_DIR=$T/cfg RUNE_CREDENTIALS=memory XDG_RUNTIME_DIR=$T/run
mkdir -p "$T/cfg" "$T/notes" "$XDG_RUNTIME_DIR" "$OUT"; chmod 700 "$XDG_RUNTIME_DIR"
printf 'A\n' > "$NOTE"
printf 'folder = "%s"\n' "$T/notes" > "$T/cfg/config.toml"
echo "$NOTE" > "$T/cfg/recent.txt"
finish() { pkill -x memoris; pkill fcitx5; pkill ibus-daemon; pkill mozc_server; pkill sway; pkill Xvfb; } 2>/dev/null
trap finish EXIT

if [ "$KIND" = wayland ]; then
  export WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1
  unset DISPLAY
  printf 'output HEADLESS-1 resolution 1000x720\nxwayland disable\ndefault_border none\n' > "$T/sway.conf"
  sway -c "$T/sway.conf" > "$OUT/sway.log" 2>&1 &
  sleep 2
  WAYLAND_DISPLAY=$(ls "$XDG_RUNTIME_DIR" | grep -E '^wayland-[0-9]+$' | head -1); export WAYLAND_DISPLAY
  "$MEMORIS" > "$OUT/$KIND.log" 2>&1 &
  sleep 3
  wtype -s 60000 -k Shift_L &   # fcitx5 は、キーボードがつながってから起動しないと入力を受けない
  sleep 1; fcitx5 --replace > "$OUT/fcitx-$KIND.log" 2>&1 &
  sleep 4; wtype -k Shift_L; sleep .5; fcitx5-remote -s mozc; sleep .7
  type_() { wtype -d 120 "$1"; }; key() { wtype -k "$1"; }; shot() { grim "$OUT/$KIND.png"; }
else
  export DISPLAY=:9 XMODIFIERS=@im=$KIND
  Xvfb :9 -screen 0 1000x720x24 > /dev/null 2>&1 &
  sleep 1; openbox > /dev/null 2>&1 &
  if [ "$KIND" = fcitx ]; then fcitx5 -d --replace > "$OUT/fcitx-$KIND.log" 2>&1; sleep 2
  else ibus-daemon -dx > "$OUT/ibus.log" 2>&1; sleep 3; ibus engine mozc-on; fi
  "$MEMORIS" > "$OUT/$KIND.log" 2>&1 &
  W=$(timeout 15 xdotool search --sync --onlyvisible --name '^Memoris$' | head -1)
  xdotool windowactivate --sync "$W"; sleep 1.5
  if [ "$KIND" = fcitx ]; then fcitx5-remote -s mozc; else ibus engine mozc-on; fi
  sleep .7
  type_() { xdotool type --delay 100 "$1"; }; key() { xdotool key "$1"; }; shot() { import -window root "$OUT/$KIND.png"; }
fi

type_ nihongo; sleep .6; key space; sleep .7; shot; key Return; sleep .7   # 変換して確定
key Return; sleep .5                                                      # 改行
type_ kyouha; sleep .4; key Return; sleep 1                               # 変換せずに確定
WANT=$(printf 'A\n日本語\nきょうは')
GOT=$(cat "$NOTE")
if [ "$GOT" = "$WANT" ]; then echo "OK  $KIND"; else echo "NG  $KIND"; echo "--- 期待"; echo "$WANT"; echo "--- 結果"; echo "$GOT"; exit 1; fi
