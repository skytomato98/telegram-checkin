"""Package the webview bridge and GPUI app without changing the installed bin directory."""
from pathlib import Path
import hashlib
import json
import re
import shutil
import subprocess
import zipfile

ROOT = Path(__file__).resolve().parents[1]
PACKAGE = ROOT / "dist/telegram-checkin-oa-open-x64"
CLIENT = Path("E:/CodexBuild/64gram-checkin-release/Release")
APP = ROOT / "target/x86_64-pc-windows-msvc/release/telegram-checkin.exe"


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


if (PACKAGE / "tdata").exists():
    raise SystemExit("This package directory contains login data; select an unused output directory")
ui_checks = json.loads((ROOT / "build-tmp/gpui-ui-smoke/report.json").read_text(encoding="utf-8"))
assert ui_checks.get("webview_select_execute_save_reload_and_error")
assert ui_checks.get("oa_open_then_eval_and_no_eval_after_open_failure")
assert all(ui_checks.values()), ui_checks
rust_log = (ROOT / "build-tmp/oa-open-tests.log").read_text(encoding="utf-8", errors="replace")
assert "test result: FAILED" not in rust_log
rust_tests = sum(map(int, re.findall(r"test result: ok\. (\d+) passed", rust_log)))
assert rust_tests >= 48
client_smoke = json.loads((ROOT / "build-tmp/oa-open-client-smoke.log").read_text(encoding="utf-8").strip())
assert client_smoke["client_empty_profile_startup"] and client_smoke["clean_exit"]
subprocess.run(["node", str(ROOT / "scripts/test-webview-eval.mjs"), "--verify-webview2", str(ROOT / "build-tmp/oa-open-webview2-results.jsonl")], check=True)
PACKAGE.mkdir(parents=True, exist_ok=True)
shutil.copy2(APP, PACKAGE / "telegram-checkin.exe")
shutil.copy2(CLIENT / "64Gram.exe", PACKAGE / "64Gram.exe")
shutil.copytree(CLIENT / "modules", PACKAGE / "modules", dirs_exist_ok=True)
shutil.copy2(ROOT / "README.md", PACKAGE / "README.md")
shutil.copytree(ROOT / "docs", PACKAGE / "docs", dirs_exist_ok=True)
shutil.copytree(ROOT / "licenses", PACKAGE / "licenses", dirs_exist_ok=True)
for name in ("LICENSE", "LEGAL"):
    shutil.copy2(ROOT / "64gram" / name, PACKAGE / "licenses" / ("64Gram-" + name))

instructions = """OA 自动打开版使用说明

1. 退出现有 64Gram 和打卡程序。
2. 将本包的 64Gram.exe、telegram-checkin.exe 和 modules 复制到原程序目录。
   保留原 tdata 文件夹和打卡程序的数据目录，以继续使用现有登录和配置。
   也可在新目录启动，由用户自行登录。本包不包含登录数据。
3. 启动 64Gram，并切换到打卡账号。
4. 启动打卡程序，进入“网页调试”，填写 OA 机器人，点击“打开 OA”。
   默认 @hub_oa_prod_bot；首次使用请在 64Gram 完成打开确认。
5. 点击“进入考勤示例”填入导航脚本，再点击“打开并执行”，自动打开 OA 并进入考勤页面。
   导航脚本返回页面文字、冻结状态和可见按钮信息，不提交上班或下班打卡。
6. 可自行编辑脚本；“执行脚本”使用当前选中的窗口，“打开并执行”按机器人定位菜单窗口后执行。

当前定时任务仍是原有图片打卡模式。OA 实际提交、成功确认和定时调度尚待真实页面联调。
原有跟随人数完整时间窗口修复已包含。

“保存脚本”或此页 Ctrl+S 保存到数据目录的 webview-debug.js；
可在外部编辑器修改后点击“重新读取”。保存和读取不会执行脚本。
“复制结果”复制完整结果，异常时会显示错误和堆栈。

只执行在所选小程序的主页面。超时只停止等待，不会终止已运行的脚本。
详细协议和示例见 docs/webview-debug.md。
真实账号的 OA 打开、页面导航和打卡操作尚未验证。
"""
(PACKAGE / "使用说明.txt").write_text(instructions, encoding="utf-8", newline="\r\n")
source = PACKAGE / "source/checkin"
source.mkdir(parents=True, exist_ok=True)
for name in ("Cargo.toml", "Cargo.lock", "README.md", "build-release.ps1"):
    shutil.copy2(ROOT / name, source / name)
for name in (".cargo", "src", "assets", "tests", "scripts", "licenses", "docs"):
    shutil.copytree(ROOT / name, source / name, dirs_exist_ok=True,
                    ignore=shutil.ignore_patterns("__pycache__", "*.pyc"))
client_source = PACKAGE / "source/client"
for name in (
    "Telegram/SourceFiles/integration/checkin_bridge.cpp",
    "Telegram/SourceFiles/integration/checkin_bridge.h",
    "Telegram/SourceFiles/ui/chat/attach/attach_bot_webview.cpp",
    "Telegram/SourceFiles/ui/chat/attach/attach_bot_webview.h",
    "Telegram/SourceFiles/inline_bots/bot_attach_web_view.cpp",
    "Telegram/cmake/checkin_cached_dependencies.cmake",
):
    target = client_source / name
    target.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(ROOT / "64gram" / name, target)
(client_source / "64gram-bridge.patch").write_bytes(subprocess.check_output(["git", "-C", str(ROOT / "64gram"), "diff", "--binary"]))
info = {
    "application": "telegram-checkin", "version": "2.0.0", "ui": "GPUI 0.3.0 / Windows Direct3D",
    "client": "64Gram protocol 3 with bot-menu Mini App launch and asynchronous eval",
    "client_base_commit": subprocess.check_output(["git", "-C", str(ROOT / "64gram"), "rev-parse", "HEAD"], text=True).strip(),
    "application_sha256": digest(PACKAGE / "telegram-checkin.exe"),
    "client_sha256": digest(PACKAGE / "64Gram.exe"),
    "rust_release_tests_passed": rust_tests, "gui_smoke_checks": ui_checks,
    "webview2_cases_passed": 16, "client_empty_profile_startup_passed": True,
    "live_oa_account_tested": False,
}
(PACKAGE / "build-info.json").write_text(json.dumps(info, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
files = sorted(path for path in PACKAGE.rglob("*") if path.is_file() and path.name != "SHA256SUMS.txt")
assert not any("tdata" in path.relative_to(PACKAGE).parts or "__pycache__" in path.relative_to(PACKAGE).parts for path in files)
(PACKAGE / "SHA256SUMS.txt").write_text("".join(f"{digest(path)}  {path.relative_to(PACKAGE).as_posix()}\n" for path in files), encoding="utf-8")
archive = PACKAGE.with_suffix(".zip")
temporary = archive.with_suffix(".zip.tmp")
with zipfile.ZipFile(temporary, "w", zipfile.ZIP_DEFLATED, compresslevel=6) as output:
    for path in sorted(PACKAGE.rglob("*")):
        if path.is_file():
            output.write(path, path.relative_to(PACKAGE.parent))
with zipfile.ZipFile(temporary) as output:
    assert output.testzip() is None
    for path in files:
        with output.open(path.relative_to(PACKAGE.parent).as_posix()) as stream:
            assert hashlib.file_digest(stream, "sha256").hexdigest() == digest(path), path
assert digest(APP) == info["application_sha256"]
assert digest(CLIENT / "64Gram.exe") == info["client_sha256"]
temporary.replace(archive)
print(json.dumps({**info, "archive": str(archive), "archive_bytes": archive.stat().st_size,
                  "archive_sha256": digest(archive)}, ensure_ascii=False, indent=2))
