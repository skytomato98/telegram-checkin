"""Export the complete local 64Gram integration without changing its Git index."""
from pathlib import Path
import hashlib
import json
import os
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
CLIENT = ROOT / "64gram"
BASE = "0cf2411c664d14e67a2b8efbb092969162552aaf"
OUTPUT = ROOT / "patches/64gram"


def git(*args, env=None):
    return subprocess.check_output(["git", "-C", str(CLIENT), *args], env=env)


head = git("rev-parse", "HEAD").decode().strip()
if head != BASE:
    raise SystemExit(f"Expected 64Gram base {BASE}, found {head}; review the export base first")
paths = git("diff", "--name-only", "-z", BASE).split(b"\0")
paths += git("ls-files", "--others", "--exclude-standard", "-z").split(b"\0")
paths = sorted({path.decode("utf-8") for path in paths if path})
if not paths:
    raise SystemExit("No client changes to export")
if any(not path.startswith("Telegram/") for path in paths):
    raise SystemExit("Unexpected client changes outside Telegram/; review before exporting")
with tempfile.TemporaryDirectory(prefix="checkin-git-export-") as temporary:
    env = os.environ.copy()
    env["GIT_INDEX_FILE"] = str(Path(temporary) / "index")
    git("read-tree", BASE, env=env)
    git("add", "--", *paths, env=env)
    patch = git("diff", "--cached", "--binary", "--full-index", BASE, env=env)
OUTPUT.mkdir(parents=True, exist_ok=True)
(OUTPUT / "checkin-bridge.patch").write_bytes(patch)
manifest = {
    "upstream": "https://github.com/TDesktop-x64/tdesktop.git",
    "base_commit": BASE,
    "base_tag": "v1.2.13",
    "patch": "checkin-bridge.patch",
    "patch_sha256": hashlib.sha256(patch).hexdigest(),
    "changed_files": paths,
}
(OUTPUT / "source.json").write_text(json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
print(f"Exported {len(paths)} client files ({len(patch)} bytes) to {OUTPUT}")
