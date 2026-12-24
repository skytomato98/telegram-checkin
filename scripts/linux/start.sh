#!/usr/bin/env bash
set -euo pipefail
directory=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
export TZ=Asia/Shanghai
export SLINT_BACKEND=winit-software
export OXIGRAM_CHECKIN_BRIDGE=1
export TELEGRAM_CHECKIN_DATA_DIR=${TELEGRAM_CHECKIN_DATA_DIR:-"${XDG_DATA_HOME:-$HOME/.local/share}/telegram-checkin/data"}
[[ -n ${DISPLAY:-} || -n ${WAYLAND_DISPLAY:-} ]] || {
    echo '请从 Linux 图形桌面的终端启动；Oxigram 的真实设备窗口需要桌面会话。' >&2; exit 1;
}
# antiX/IceWM may have no D-Bus user session. Do not depend on systemd or elogind.
if [[ -z ${DBUS_SESSION_BUS_ADDRESS:-} && -z ${CHECKIN_DBUS_STARTED:-} ]]; then
    command -v dbus-run-session >/dev/null || { echo '请安装 dbus-x11。' >&2; exit 1; }
    exec dbus-run-session -- env CHECKIN_DBUS_STARTED=1 "$directory/start.sh"
fi
umask 077
mkdir -p "$TELEGRAM_CHECKIN_DATA_DIR/launcher-log"
exec 9>"$TELEGRAM_CHECKIN_DATA_DIR/launcher.lock"
flock -n 9 || { echo '本用户的打卡程序已经启动。'; exit 0; }
for executable in oxigram-native telegram-checkin-native; do
    [[ -x "$directory/$executable" ]] || { echo "找不到 $directory/$executable" >&2; exit 1; }
done
# One launch log per date; do not truncate a previous crash's diagnostics.
logdir="$TELEGRAM_CHECKIN_DATA_DIR/launcher-log"
"$directory/oxigram-native" >>"$logdir/oxigram-$(date +%F).log" 2>&1 &
client_pid=$!
# The checker may open before login is finished. Failed bridge reads remain
# retryable; enable scheduling only after login and a successful screenshot.
"$directory/telegram-checkin-native" >>"$logdir/checkin-$(date +%F).log" 2>&1 &
checkin_pid=$!
trap 'kill "$checkin_pid" "$client_pid" 2>/dev/null || true' INT TERM
# Keep the launcher lock for this desktop session. A client crash must not
# terminate the checker or discard its persisted pending delivery.
wait "$checkin_pid" || true
echo '打卡窗口已退出；Oxigram 保持运行。再次运行 start.sh 可启动打卡窗口。'
