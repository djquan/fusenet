"""Exercise a single server over sustained uptime, with independent restore drills.

Run on Linux with Python 3.11 or later. See bench/README.md. Only the temporary
directory created by this run is used for downloads, backups and restores.
"""

import argparse
import contextlib
import datetime
import json
import os
import shutil
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import pages  # noqa: E402
import run  # noqa: E402


def port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def sample(app, start, event, cycle):
    pid = app.process.pid
    proc = Path("/proc") / str(pid)
    links = []
    for entry in (proc / "fd").iterdir():
        # A request can finish while /proc is being read.
        with contextlib.suppress(FileNotFoundError):
            links.append(os.readlink(entry))
    db = app.home / "fusenet.db"
    row = dict(event=event, cycle=cycle, pid=pid, elapsed_s=round(time.monotonic() - start, 3),
               utc=datetime.datetime.now(datetime.timezone.utc).isoformat(),
               rss_mb=app.rss_mb(), threads=len(list((proc / "task").iterdir())),
               fds=len(links), sockets=sum(link.startswith("socket:") for link in links),
               db=db.stat().st_size, wal=sum(p.stat().st_size for p in app.home.glob("fusenet.db-wal")),
               **app.usage())
    print(json.dumps(row), flush=True)


def queue(app):
    return app.api(mode="queue", limit=0)["queue"]["slots"]


def enqueue(app, post, name):
    if not app.api(mode="pause")["status"]:
        raise RuntimeError("could not pause the queue")
    body = (b'--uptime\r\nContent-Disposition: form-data; name="name"; filename="test.nzb"\r\n'
            b'Content-Type: application/x-nzb\r\n\r\n' + post + b'\r\n--uptime--\r\n')
    reply = app.api(mode="addfile", nzbname=name, body=body,
                    headers={"Content-Type": "multipart/form-data; boundary=uptime"})
    job, = reply["nzo_ids"]
    return job


def finish(app, job, name, payload):
    if [slot["nzo_id"] for slot in queue(app)] != [job]:
        raise RuntimeError(f"{app.label} lost the queued job")
    if not app.api(mode="resume")["status"]:
        raise RuntimeError(f"{app.label} refused to resume")
    deadline = time.monotonic() + 120
    while True:
        slots = app.api(mode="history", limit=10)["history"]["slots"]
        found = next((slot for slot in slots if slot["nzo_id"] == job), None)
        # History includes jobs still moving files or running a script.
        if found and found["status"] == "Failed":
            raise RuntimeError(f"{app.label} failed {name}")
        if found and found["status"] == "Completed":
            break
        if app.process.poll() is not None or time.monotonic() >= deadline:
            raise RuntimeError(f"{app.label} did not finish {name}")
        time.sleep(0.1)
    saved = list((app.home / "complete" / name).rglob("payload.bin"))
    if len(saved) != 1 or saved[0].read_bytes() != payload or queue(app):
        raise RuntimeError(f"{app.label} did not produce exactly the expected file")
    saved[0].unlink()


def drill(app, job, name, payload, verify):
    value = app.api(mode="config", name="create_backup")["value"]
    if not value["result"]:
        raise RuntimeError("backup failed")
    snapshot = Path(value["message"])
    if snapshot.parent != app.home / "backups" or snapshot.is_symlink():
        raise RuntimeError("unexpected backup location")
    with tempfile.TemporaryDirectory(dir=app.home.parent) as scratch:
        restored = pages.App("restore", app.binary, Path(scratch), port(), None)
        shutil.copytree(snapshot, restored.home, dirs_exist_ok=True)
        if verify:
            check = subprocess.run(
                [app.binary, "backup", "verify", "--json", restored.home],
                check=True, stdout=subprocess.PIPE, timeout=60,
            )
            report = json.loads(check.stdout)
            if report["valid"] is not True or report["queued_nzbs"] != 1:
                raise RuntimeError("unexpected backup verification result")
        # Only relocate the generated scratch paths and listen address. Never
        # share an output, journal or live NZB directory with the primary.
        config = restored.home / "config.toml"
        text = config.read_text().replace(str(app.home), str(restored.home))
        config.write_text(text.replace(f"127.0.0.1:{app.port}", f"127.0.0.1:{restored.port}"))
        # Jobs remember their target at add time. Relocate only this unstarted
        # fixture in the throwaway copy, leaving the snapshot itself untouched.
        with contextlib.closing(sqlite3.connect(restored.home / "fusenet.db")) as db:
            with db:
                updated = db.execute(
                    "UPDATE job SET output_dir=? WHERE nzo_id=? AND output_dir=? AND phase='waiting'",
                    (str(restored.home / "complete"), job, str(app.home / "complete")))
                if updated.rowcount != 1:
                    raise RuntimeError("saved job has an unexpected target or phase")
        try:
            restored.start()
            finish(restored, job, name, payload)
        finally:
            restored.stop()


def exercise(args, root):
    source = root / "source"
    source.mkdir()
    payload = os.urandom(2_400_000)
    (source / "payload.bin").write_bytes(payload)
    with contextlib.ExitStack() as resources:
        news = run.Server(args.news, root / "news", dir=source, threads=2)
        resources.callback(news.stop)
        home = root / "primary"
        home.mkdir(mode=0o700)
        app = pages.App("primary", args.binary, home, port(), None)
        (home / "config.toml").write_text(
            f'work_dir = {json.dumps(str(home / "work"))}\n'
            f'[web]\nlisten = "127.0.0.1:{app.port}"\napi_key = "{run.SERVE_KEY}"\n'
            f'[downloads]\ncomplete_dir = {json.dumps(str(home / "complete"))}\n'
            f'[[server]]\nhost = "127.0.0.1"\nport = {news.port}\ntls = false\nconnections = 2\n')
        resources.callback(app.stop)
        app.start()
        start = time.monotonic()
        for cycle in range(args.cycles):
            if news.process.poll() is not None or app.get("/ping")[0] != 200 or queue(app):
                raise RuntimeError("server stopped or queue was not empty")
            sample(app, start, "before", cycle)
            name = f"Drill.{cycle}"
            # Distinct NZB bytes, same real articles on the local news server.
            post = news.nzb.read_bytes() + f"\n<!-- {cycle} -->\n".encode()
            job = enqueue(app, post, name)
            if cycle % args.restore_every == 0:
                drill(app, job, name, payload, args.verify_backup)
                sample(app, start, "restored", cycle)
            finish(app, job, name, payload)
            sample(app, start, "complete", cycle)
            if cycle + 1 < args.cycles:
                time.sleep(max(0, start + (cycle + 1) * args.interval - time.monotonic()))
        sample(app, start, "finish", args.cycles)


def main():
    release = pages.REPO / "target/release"
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=release / "fusenet")
    parser.add_argument("--news", type=Path, default=release / "examples/serve")
    parser.add_argument("--scratch", type=Path, required=True)
    parser.add_argument("--cycles", type=int, default=2)
    parser.add_argument("--interval", type=int, default=0, help="seconds between cycle starts")
    parser.add_argument("--restore-every", type=int, default=1)
    parser.add_argument("--verify-backup", action="store_true",
                        help="run backup verify on each copy before relocating and restoring it")
    args = parser.parse_args()
    if args.cycles < 1 or args.interval < 0 or args.restore_every < 1:
        parser.error("require positive counts and a nonnegative interval")
    os.umask(0o077)
    args.scratch.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=args.scratch.resolve()) as scratch:
        exercise(args, Path(scratch))


if __name__ == "__main__":
    main()
