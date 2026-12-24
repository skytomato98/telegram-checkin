"""Windows GPUI smoke check using an isolated data directory and no network workers.

Run: python scripts/test-gpui-ui.py
Requires Pillow. Only the process created here receives window messages.
"""
import ctypes
from ctypes import wintypes
import json
import os
from pathlib import Path
import subprocess
import time

from PIL import ImageGrab
from gpui_bridge_fixture import FolderBridge

ROOT = Path(__file__).resolve().parents[1]
EXE = ROOT / "target/x86_64-pc-windows-msvc/release/telegram-checkin.exe"
OUTPUT = ROOT / "build-tmp/gpui-ui-smoke"
OUTPUT.mkdir(parents=True, exist_ok=True)
DATA = OUTPUT / "data"
DATA.mkdir(exist_ok=True)
CONFIG = DATA / "config.json"
CONFIG.write_text(json.dumps({"schedules": [], "auto_reply": {"enabled": False, "user_id": "6072269840"}}), encoding="utf-8")
(DATA / "records.json").write_text("{}", encoding="utf-8")
SCRIPT = "// GUI fixture 中文🍎\nawait Promise.resolve();\nreturn { value: 42 };"
SCRIPT_FILE = DATA / "webview-debug.js"
SCRIPT_FILE.write_text(SCRIPT, encoding="utf-8")
user32 = ctypes.windll.user32
user32.SetProcessDPIAware()

env = os.environ.copy()
env["TELEGRAM_CHECKIN_DATA_DIR"] = str(DATA)
report = {}


def window_for(process):
    found = []

    @ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    def visit(hwnd, _):
        pid = wintypes.DWORD()
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
        rect = wintypes.RECT()
        user32.GetClientRect(hwnd, ctypes.byref(rect))
        name = ctypes.create_unicode_buffer(128)
        user32.GetClassNameW(hwnd, name, len(name))
        if pid.value == process.pid and name.value == "Zed::Window" and user32.IsWindowVisible(hwnd) and rect.right > 500:
            found.append(hwnd)
        return True

    for _ in range(50):
        user32.EnumWindows(visit, 0)
        if found:
            # HWND creation precedes view/tray initialization and close-handler registration.
            time.sleep(0.5)
            return wintypes.HWND(found[0])
        if process.poll() is not None:
            raise RuntimeError(f"GPUI exited: {process.returncode}")
        time.sleep(0.1)
    raise RuntimeError("GPUI window did not open")


def click(hwnd, x, y):
    rect = wintypes.RECT()
    user32.GetClientRect(hwnd, ctypes.byref(rect))
    scale = rect.right / 1120
    pos = int(y * scale) << 16 | int(x * scale)
    for message, flags in [(0x0200, 0), (0x0201, 1), (0x0202, 0)]:
        user32.PostMessageW(hwnd, message, flags, pos)
    time.sleep(0.15)


def scroll(hwnd, delta, x=1000, y=650):
    rect = wintypes.RECT()
    user32.GetClientRect(hwnd, ctypes.byref(rect))
    scale = rect.right / 1120
    point = wintypes.POINT(int(x * scale), int(y * scale))
    client_pos = point.y << 16 | point.x
    user32.PostMessageW(hwnd, 0x0200, 0, client_pos)
    user32.ClientToScreen(hwnd, ctypes.byref(point))
    user32.PostMessageW(hwnd, 0x020A, (delta & 0xFFFF) << 16, (point.y & 0xFFFF) << 16 | (point.x & 0xFFFF))
    time.sleep(0.3)


def type_text(hwnd, value):
    data = value.encode("utf-16-le")
    for i in range(0, len(data), 2):
        user32.PostMessageW(hwnd, 0x0102, int.from_bytes(data[i:i+2], "little"), 1)
    time.sleep(0.15)


def snapshot(hwnd, name):
    user32.ShowWindow(hwnd, 9)
    user32.SetWindowPos(hwnd, wintypes.HWND(-1), 100, 70, 0, 0, 0x0001 | 0x0040)
    time.sleep(0.2)
    rect = wintypes.RECT()
    user32.GetWindowRect(hwnd, ctypes.byref(rect))
    if not user32.IsWindow(hwnd) or rect.right <= rect.left or rect.bottom <= rect.top:
        raise RuntimeError(f"Window is unavailable for screenshot: {hwnd.value}")
    ImageGrab.grab(bbox=(rect.left, rect.top, rect.right, rect.bottom)).save(OUTPUT / f"{name}.png")


process = subprocess.Popen([str(EXE), "--offline"], env=env)
try:
    hwnd = window_for(process)
    user32.ShowWindow(hwnd, 9)
    snapshot(hwnd, "initial")
    click(hwnd, 1045, 275)  # Add a custom schedule.
    click(hwnd, 200, 435)
    type_text(hwnd, "saved")
    click(hwnd, 200, 578)
    type_text(hwnd, "中文验收🍎")
    snapshot(hwnd, "edited-schedule")
    click(hwnd, 810, 43)  # Fixed header Save button.
    for _ in range(30):
        config = json.loads(CONFIG.read_text(encoding="utf-8"))
        if config["schedules"]:
            break
        time.sleep(0.1)
    assert len(config["schedules"]) == 1, "Schedule was not saved through the GUI"
    assert config["schedules"][0]["folder_name"] == "saved", config
    assert config["schedules"][0]["message"] == "中文验收🍎", config
    report["native_text_input_and_save"] = True
    for x, name in [(155, "reply"), (245, "tools"), (345, "logs"), (455, "webview-offline")]:
        click(hwnd, x, 221)
        snapshot(hwnd, name)
        assert process.poll() is None
    report["all_pages_render"] = True
    user32.PostMessageW(hwnd, 0x0010, 0, 0)
    process.wait(timeout=5)
    report["offline_window_close_exits"] = process.returncode == 0
finally:
    if process.poll() is None:
        process.terminate()
        process.wait(timeout=5)

# Screenshot diagnostic mode enables the tray but never starts automatic workers.
fixture = FolderBridge()
fixture_directory = OUTPUT / "fixture-localappdata" / "telegram-checkin"
fixture_directory.mkdir(parents=True, exist_ok=True)
(fixture_directory / "kotatogram-bridge-fixture.json").write_text(json.dumps(fixture.discovery()), encoding="utf-8")
env["LOCALAPPDATA"] = str(fixture_directory.parent)
process = subprocess.Popen([str(EXE), "--screenshot-test"], env=env)
try:
    hwnd = window_for(process)
    user32.PostMessageW(hwnd, 0x0010, 0, 0)
    time.sleep(0.3)
    assert process.poll() is None, "Closing the window unexpectedly stopped the tray process"
    assert not user32.IsWindowVisible(hwnd), "Close did not hide the window to the tray"
    report["close_to_tray"] = True
    # Restore via the native window operation used by the tray menu.
    user32.ShowWindow(hwnd, 9)
    snapshot(hwnd, "tray-restored")
    assert user32.IsWindowVisible(hwnd)
    report["restore_window"] = True
    click(hwnd, 155, 221)
    click(hwnd, 120, 526)
    assert fixture.listed.wait(5), "Folder picker did not request chats"
    time.sleep(0.3)
    snapshot(hwnd, "folder-picker")
    click(hwnd, 450, 435)  # “查岗” folder; the other bot belongs to “打卡”.
    snapshot(hwnd, "folder-filtered")
    click(hwnd, 400, 514)  # The only private chat in the selected folder.
    click(hwnd, 810, 43)
    for _ in range(30):
        config = json.loads(CONFIG.read_text(encoding="utf-8"))
        if config["auto_reply"]["user_id"] == "123456789":
            break
        time.sleep(0.1)
    assert config["auto_reply"]["user_id"] == "123456789", config
    assert not config["auto_reply"]["enabled"], config
    assert fixture.operations == ["list_targets"], fixture.operations
    report["folder_picker_saves_private_bot"] = True
finally:
    fixture.shutdown()
    fixture.server_close()
    if process.poll() is None:
        process.terminate()
        process.wait(timeout=5)

fixture = FolderBridge(webview=True)
(fixture_directory / "kotatogram-bridge-fixture.json").write_text(json.dumps(fixture.discovery()), encoding="utf-8")
process = subprocess.Popen([str(EXE), "--screenshot-test"], env=env)
try:
    hwnd = window_for(process)
    click(hwnd, 455, 221)
    assert fixture.listed.wait(5), "Webview page did not list open windows"
    time.sleep(0.3)
    snapshot(hwnd, "webview-windows")
    click(hwnd, 1030, 365)
    assert fixture.opened.wait(5), "Open OA button did not call webview_open"
    assert fixture.open_commands[-1]["target"] == "@hub_oa_prod_bot", fixture.open_commands
    time.sleep(0.3)
    snapshot(hwnd, "webview-opened")
    scroll(hwnd, -2400, x=1105)
    snapshot(hwnd, "webview-editor")
    click(hwnd, 735, 333)
    assert fixture.evaluated.wait(5), "Execute button did not call webview_eval"
    assert fixture.eval_commands[-1]["webview_id"] == "fixture-oa-opened", fixture.eval_commands
    assert fixture.eval_commands[-1]["script"] == SCRIPT, fixture.eval_commands
    assert fixture.eval_commands[-1]["timeout_ms"] == 10000
    time.sleep(0.3)
    SCRIPT_FILE.unlink()
    click(hwnd, 940, 333)
    for _ in range(30):
        if SCRIPT_FILE.exists():
            break
        time.sleep(0.1)
    assert SCRIPT_FILE.read_text(encoding="utf-8") == SCRIPT, "GUI save changed script newlines"
    external_script = "// external 中文🍎\nawait Promise.resolve();\nreturn { external: true };"
    SCRIPT_FILE.write_text(external_script, encoding="utf-8")
    click(hwnd, 1035, 333)
    time.sleep(0.3)
    fixture.evaluated.clear()
    click(hwnd, 735, 333)
    assert fixture.evaluated.wait(5), "Reloaded script did not execute"
    assert fixture.eval_commands[-1]["script"] == external_script, fixture.eval_commands
    snapshot(hwnd, "webview-result")
    time.sleep(0.3)
    fixture.evaluated.clear()
    click(hwnd, 840, 333)
    assert fixture.evaluated.wait(5), "Open-and-execute did not evaluate the script"
    assert fixture.operations[-2:] == ["webview_open", "webview_eval"], fixture.operations
    assert fixture.eval_commands[-1]["webview_id"] == "fixture-oa-opened"
    assert fixture.eval_commands[-1]["script"] == external_script
    snapshot(hwnd, "webview-open-execute")
    SCRIPT_FILE.write_text("throw new Error('fixture expected error');", encoding="utf-8")
    click(hwnd, 1035, 333)
    time.sleep(0.3)
    fixture.evaluated.clear()
    click(hwnd, 735, 333)
    assert fixture.evaluated.wait(5), "Error fixture did not execute"
    assert fixture.eval_commands[-1]["script"].startswith("throw"), fixture.eval_commands
    snapshot(hwnd, "webview-error")
    fixture.open_error = True
    fixture.opened.clear()
    evaluated_count = len(fixture.eval_commands)
    click(hwnd, 840, 333)
    assert fixture.opened.wait(5), "Failed opening was not requested"
    time.sleep(0.5)
    assert len(fixture.eval_commands) == evaluated_count, "Script ran after opening failed"
    snapshot(hwnd, "webview-open-error")
    assert process.poll() is None
    report["webview_select_execute_save_reload_and_error"] = True
    report["oa_open_then_eval_and_no_eval_after_open_failure"] = True
finally:
    fixture.shutdown()
    fixture.server_close()
    if process.poll() is None:
        process.terminate()
        process.wait(timeout=5)

(OUTPUT / "report.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
print(json.dumps(report, indent=2))
