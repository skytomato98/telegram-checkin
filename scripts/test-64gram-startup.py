"""Start the specified client with a new, empty profile and ask that instance to quit."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import time

root = Path(__file__).resolve().parents[1]
exe = Path(sys.argv[1]).resolve()
profile = Path(tempfile.mkdtemp(prefix="webview-client-smoke-", dir=root / "build-tmp"))
process = subprocess.Popen([str(exe), "-debug", "-workdir", str(profile)])
try:
    deadline = time.monotonic() + 8
    while time.monotonic() < deadline:
        if process.poll() is not None:
            print("Profile:", profile)
            print("Files:", [str(path.relative_to(profile)) for path in profile.rglob("*")])
            for path in profile.glob("*.txt"):
                print(path.name, path.read_text(encoding="utf-8", errors="replace")[-4000:])
            raise RuntimeError(f"Client exited during startup: {process.returncode}")
        time.sleep(0.2)
    quit_process = subprocess.run([str(exe), "-workdir", str(profile), "-quit"], timeout=15)
    assert quit_process.returncode == 0, quit_process.returncode
    process.wait(timeout=15)
    assert process.returncode == 0, process.returncode
    print(json.dumps({"client_empty_profile_startup": True, "clean_exit": True, "profile": str(profile)}))
finally:
    if process.poll() is None:
        process.terminate()
        process.wait(timeout=5)
