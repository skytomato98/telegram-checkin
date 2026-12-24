#!/usr/bin/env bash
set -euo pipefail

if [[ $(uname -m) != x86_64 ]]; then
    echo '本包面向 64 位 x86 Linux，请安装 antiX/Debian 的 amd64 版本。' >&2
    exit 1
fi
if ! command -v apt-get >/dev/null; then
    echo '此依赖脚本适用于 antiX / Debian / Ubuntu。其他系统请按迁移文档安装对应开发库。' >&2
    exit 1
fi
privilege=()
if [[ $EUID != 0 ]]; then privilege=(sudo); fi
"${privilege[@]}" apt-get update
"${privilege[@]}" apt-get install -y --no-install-recommends \
    build-essential pkg-config ca-certificates curl git python3 \
    libxkbcommon-dev libwayland-dev libfontconfig1-dev libgtk-3-dev \
    libayatana-appindicator3-dev libdbus-1-dev libasound2-dev libssl-dev \
    dbus-x11 fonts-noto-cjk tzdata

echo '依赖安装完成。还需 Rust 1.94 或更新版本；请用 rustup 安装 stable，并确认 rustc --version。'
echo '按北京时间打卡，请运行 sudo dpkg-reconfigure tzdata，选择 Asia / Shanghai。'
