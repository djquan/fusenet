"""Measure a complete offline backup check, including the queued NZB.

Use a private local server to create one real backup, then stop the server.
Run on Linux with GNU time. See bench/README.md.
"""

import argparse
import hashlib
import json
import os
from pathlib import Path
import statistics
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
import pages  # noqa: E402
import run  # noqa: E402
import uptime  # noqa: E402


def fixture(binary, root, size):
    home = root / "primary"
    home.mkdir(mode=0o700)
    app = pages.App("primary", binary, home, uptime.port(), None)
    (home / "config.toml").write_text(
        f'work_dir = {json.dumps(str(home / "work"))}\n'
        f'[web]\nlisten = "127.0.0.1:{app.port}"\napi_key = "{run.SERVE_KEY}"\n'
    )
    # Padding keeps the queue, XML and database work constant across input sizes.
    prefix = pages.nzb("Large").encode() + b"<!--"
    post = prefix + b"x" * (size - len(prefix) - 3) + b"-->"
    try:
        app.start()
        uptime.enqueue(app, post, "Large")
        answer = app.api(mode="config", name="create_backup")["value"]
        if not answer["result"]:
            raise RuntimeError("backup failed")
        snapshot = Path(answer["message"])
    finally:
        app.stop()
    if snapshot.parent != home / "backups" or snapshot.is_symlink():
        raise RuntimeError("unexpected backup location")
    nzb, = (snapshot / "nzb").iterdir()
    if nzb.is_symlink() or nzb.stat().st_size != size or nzb.stem != hashlib.sha256(post).hexdigest():
        raise RuntimeError("the backup lacks the expected NZB")
    return snapshot, nzb


def measure(binary, snapshot, profile=False):
    cmd = [binary, "backup", "verify", "--json", snapshot]
    if profile:
        subprocess.run(["strace", "-c", "-e", "read,mmap,munmap,brk", *cmd],
                       check=True, stdout=subprocess.DEVNULL, timeout=120)
    child = subprocess.run(["/usr/bin/time", "-f", "%M", *cmd],
                           capture_output=True, timeout=120, check=True)
    report = json.loads(child.stdout)
    if report["valid"] is not True or report["queued_nzbs"] != 1:
        raise RuntimeError("the measured command did not check the queued NZB")
    return int(child.stderr.strip())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", required=True, type=Path)
    parser.add_argument("--new", required=True, type=Path)
    parser.add_argument("--scratch", required=True, type=Path)
    parser.add_argument("--mib", type=int, default=64)
    parser.add_argument("--rounds", type=int, default=7)
    parser.add_argument("--profile", action="store_true")
    args = parser.parse_args()
    if not 1 <= args.mib <= 99 or args.rounds < 5:
        parser.error("require 1–99 MiB and at least five rounds")
    os.umask(0o077)
    args.scratch.mkdir(parents=True, exist_ok=True)
    builds = {"base": args.base.resolve(), "new": args.new.resolve()}
    with tempfile.TemporaryDirectory(dir=args.scratch.resolve()) as tmp:
        snapshot, nzb = fixture(builds["base"], Path(tmp), args.mib << 20)
        for binary in builds.values():
            measure(binary, snapshot, args.profile)
        result = {"mib": args.mib, "load": [os.getloadavg()]}
        governor = Path("/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor")
        if governor.is_file():
            result["governor"] = governor.read_text().strip()
        samples = {label: [] for label in builds}
        for _ in range(args.rounds):
            for label, binary in builds.items():
                samples[label].append(measure(binary, snapshot))
        result["load"].append(os.getloadavg())
        # A count alone cannot distinguish a real check from inspecting metadata.
        with nzb.open("r+b") as output:
            output.seek(-1, 2)
            output.write(b"!")
        for label, binary in builds.items():
            failed = subprocess.run([binary, "backup", "verify", "--json", snapshot],
                                    capture_output=True, timeout=120)
            if failed.returncode != 2 or json.loads(failed.stdout)["error"] != "queue":
                raise RuntimeError(f"{label} accepted a damaged NZB")
            rss = samples[label]
            result[label] = {"peak_kib": rss, "median": statistics.median(rss),
                             "range": [min(rss), max(rss)]}
        print(json.dumps(result))


if __name__ == "__main__":
    main()
