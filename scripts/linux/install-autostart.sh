#!/usr/bin/env bash
set -euo pipefail
directory=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
python3 - "$directory" <<'PY'
import os, pathlib, shlex, sys
directory = pathlib.Path(sys.argv[1])
home = pathlib.Path.home()
startup = directory / 'start.sh'
if '\n' in str(startup) or '\r' in str(startup):
    raise SystemExit('安装路径不能含换行')
# POSIX shell wrapper for IceWM's documented startup hook; preserve other apps.
marker_start = '# BEGIN telegram-checkin autostart'
marker_end = '# END telegram-checkin autostart'
if (home / '.desktop-session').is_dir() or 'antix' in pathlib.Path('/etc/os-release').read_text().lower():
    hook = home / '.desktop-session/startup'
    hook.parent.mkdir(parents=True, exist_ok=True)
    previous = hook.read_text() if hook.exists() else '#!/bin/sh\n'
    if marker_start not in previous:
        with hook.open('a') as stream:
            if previous and not previous.endswith('\n'): stream.write('\n')
            stream.write(f'{marker_start}\n{shlex.quote(str(startup))} &\n{marker_end}\n')
        hook.chmod(hook.stat().st_mode | 0o100)
    print('已添加 antiX 桌面启动项：', hook)
else:
    autostart = pathlib.Path(os.environ.get('XDG_CONFIG_HOME', home / '.config')) / 'autostart'
    autostart.mkdir(parents=True, exist_ok=True)
    # Desktop Entry Exec quoting is not shell quoting.
    quoted = str(startup).replace('\\', '\\\\').replace('"', '\\"').replace('`', '\\`').replace('$', '\\$').replace('%', '%%')
    entry = autostart / 'telegram-checkin.desktop'
    entry.write_text('[Desktop Entry]\nType=Application\nName=Telegram 自动打卡\n'
        f'Exec="{quoted}"\nTerminal=false\nX-GNOME-Autostart-enabled=true\n')
    print('已添加桌面登录启动项：', entry)
print('桌面登录后会启动；仍需在应用中启用定时。')
PY
