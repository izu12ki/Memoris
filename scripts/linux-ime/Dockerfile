FROM debian:trixie
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends ca-certificates curl git build-essential mold pkg-config libxkbcommon-dev libxkbcommon-x11-0 libwayland-dev libx11-6 libx11-xcb1 libxcb1-dev mesa-vulkan-drivers libvulkan1 xvfb openbox xdotool imagemagick x11-utils dbus dbus-x11 fcitx5 fcitx5-mozc fcitx5-frontend-gtk3 ibus-mozc fonts-noto-cjk locales sway grim wtype xclip wl-clipboard procps && sed -i 's/# ja_JP.UTF-8/ja_JP.UTF-8/;s/# en_US.UTF-8/en_US.UTF-8/' /etc/locale.gen && locale-gen
RUN useradd -m u && curl -sSf https://sh.rustup.rs -o /tmp/r.sh && su u -c "sh /tmp/r.sh -y --profile minimal --default-toolchain 1.100.1"
USER u
WORKDIR /home/u
