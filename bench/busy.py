"""What the features beside a download cost it, and what a download, an import or a burst of searches
costs a page: `fusenet serve` with the large library of `pages.py`.

  python3 -I bench/busy.py --scratch DIR --examples DIR --build NAME=BIN [--build NAME=BIN ...] [PART ...]

  posts   the clean, the missing and the compressed post of `run.py` through each build in turn,
          --rounds times and a warmup, with the library in the store, 500 jobs waiting, five
          indexers, the watchers and Home open: wall time, CPU and peak memory, and every file by
          SHA-256
  pages   the time of each page, of Sonarr's two polls and of the live stream's news while nothing
          runs, while a post downloads and repairs, while one unpacks, while a film of --film-gb GB
          is copied to the library on another file system (--other), while 20 searches run at a time and while
          five phones have Home open: the slowest answer of each run
  idle    CPU, reads and memory in windows of a minute, with nobody there and with one
          and five phones on Home

The stores are those `pages.py` fills, kept in DIR from one run to the next. The posts are those of
`run.py suite --only posts`. Results go to DIR/busy.json and to stdout.
"""

import argparse
import json
import os
import re
import shutil
import sqlite3
import sys
import tempfile
import threading
import time
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(REPO / "bench"))
import pages  # noqa: E402
import run  # noqa: E402

POSTS = {"clean": ("stored", None), "missing": ("stored", 5), "compressed": ("compressed", None)}
FORCE = 2


class Busy(pages.App):
    """A build of `pages.py` whose news server has the posts."""

    def aim(self, port, connections):
        config = self.home / "config.toml"
        text = config.read_text()
        text = re.sub(r"(\[\[server\]\]\nhost = \"127.0.0.1\"\nport = )\d+\ntls = false\nconnections = \d+",
                      rf"\g<1>{port}\ntls = false\nconnections = {connections}", text)
        if "local_roots" not in text:
            text = text.replace("[downloads]\n", f'[downloads]\nlocal_roots = ["{self.home.parent}"]\n')
        config.write_text(text)

    def cpu(self):
        return run.tree_usage(self.process.pid)[1]


class Home(threading.Thread):
    """Home as a browser has it open: its stream, and its poller on each `home` and every 20 s.
    `gaps` are the seconds between two messages of the stream."""

    def __init__(self, app):
        super().__init__(daemon=True)
        self.app, self.done, self.polls, self.gaps = app, threading.Event(), [], []
        _, _, page = app.page("/")
        found = re.search(rb'id="home-poll"[^>]* hx-get="([^"]+)"', page)
        self.poll = found and found[1].decode().replace("&amp;", "&")
        self.stream = pages.http.client.HTTPConnection("127.0.0.1", app.port, timeout=None)
        query = "?page=home" if self.poll else ""
        self.stream.request("GET", f"/native/v1/events{query}",
                            headers={"Cookie": f"fusenet_session={app.cookie}"})
        self.answer = self.stream.getresponse()
        self.start()
        threading.Thread(target=self.every, daemon=True).start()

    def ask(self):
        if self.poll:
            took, status, body = self.app.page(self.poll)
            self.polls.append(took)
            found = re.search(rb'hx-get="([^"]*seen=[^"]+)"', body)
            if found:
                self.poll = found[1].decode().replace("&amp;", "&")

    def every(self):
        while not self.done.wait(20):
            try:
                self.ask()
            except OSError:
                return

    def run(self):
        last = time.perf_counter()
        try:
            while chunk := self.answer.read1(1 << 16):
                now = time.perf_counter()
                self.gaps.append(now - last)
                last = now
                if b"event: home" in chunk:
                    self.ask()
        except (OSError, ValueError, AttributeError, pages.http.client.HTTPException):
            pass

    def close(self):
        self.done.set()
        try:
            self.stream.sock.shutdown(2)
        except (OSError, AttributeError):
            pass


def add(app, nzb):
    return app.api(mode="addlocalfile", name=str(nzb), priority=FORCE)["nzo_ids"][0]


def ended(app, nzo):
    slots = app.api(mode="history", nzo_ids=nzo)["history"]["slots"]
    return slots[0] if slots and slots[0]["status"] in ("Completed", "Failed") else None


def wait(app, nzo):
    while not (slot := ended(app, nzo)):
        time.sleep(0.1)
    return slot


def forget(app, slot):
    """Takes the job and its files away, so that each round meets the same library."""
    app.api(mode="history", name="delete", value=slot["nzo_id"], del_files=1, archive=0)
    shutil.rmtree(app.home / "complete", ignore_errors=True)


def post_of(args, scenario):
    folder, missing = POSTS[scenario]
    expected = run.read_expected(args.data / f"{folder}.sha256")
    server = run.Server(args.examples / "serve", args.scratch / f"news-{scenario}",
                        dir=args.data / f"post-{folder}", threads=8, cache=True,
                        missing_percent=missing)
    return server, expected


def part_posts(args, apps, results):
    rows = results["posts"] = []
    for scenario in args.scenario:
        server, expected = post_of(args, scenario)
        try:
            order = list(apps)
            for round_number in range(-1, args.rounds):
                for app in order:
                    app.configure()
                    app.aim(server.port, 20)
                    os.sync()
                    load = run.load_average()[0]
                    asked = server.counters().get("bodies", 0)
                    app.start()
                    app.login()
                    home = Home(app)
                    time.sleep(args.settle)
                    run.reset_peak(app.process.pid)
                    cpu, started = app.cpu(), time.monotonic()
                    slot = wait(app, add(app, server.nzb))
                    wall, cpu = time.monotonic() - started, app.cpu() - cpu
                    peak = run.proc_status_kb(app.process.pid, "VmHWM") / 1024
                    home.close()
                    wrong, _ = run.check_output(app.home / "complete", expected)
                    forget(app, slot)
                    app.stop()
                    row = dict(scenario=scenario, build=app.label, round=round_number, wall=wall,
                               cpu=cpu, peak_mb=peak, load=load, status=slot["status"], wrong=wrong,
                               download=slot["download_time"], postproc=slot["postproc_time"],
                               asked=server.counters()["bodies"] - asked)
                    rows.append(row)
                    print(f"  {scenario:10} {round_number:2} {app.label:5} {wall:6.2f} s, CPU "
                          f"{cpu:6.1f} s, peak {peak:5.1f} MB, load {load:.1f}, {slot['status']}"
                          f"{' WRONG ' + str(wrong) if wrong else ''}", flush=True)
                order = order[1:] + order[:1]
        finally:
            server.stop()
    print("\n| | wall s | CPU s | peak RSS MB |\n|---|---|---|---|")
    for scenario in args.scenario:
        for app in apps:
            seen = [row for row in rows if row["scenario"] == scenario
                    and row["build"] == app.label and row["round"] >= 0]
            cells = " | ".join(pages.spread([row[key] for row in seen], digits)
                               for key, digits in (("wall", 2), ("cpu", 1), ("peak_mb", 1)))
            print(f"| {scenario} {app.label} | {cells} |")


ASKED = ["/", "/queue", "/history", "/series", "/series/1", "/movies"]


class Readers:
    """What a person and Sonarr ask, one after the other, until it is told to stop."""

    def __init__(self, app):
        self.app = app
        key = f"apikey={run.SERVE_KEY}"
        self.paths = [path for path in ASKED if app.has_movies or path != "/movies"] + [
            f"/api?mode=queue&start=0&limit=0&output=json&{key}",
            f"/api?mode=history&start=0&limit=60&cat=tv&output=json&{key}"]
        self.took = {path: [] for path in self.paths}
        # The first read of each after a start is of a cold cache, whatever else the server does.
        for path in self.paths:
            app.page(path)

    def until(self, over):
        while True:
            for path in self.paths:
                took, status, _ = self.app.page(path)
                if status != 200:
                    raise SystemExit(f"{path} answered {status}")
                self.took[path].append(took)
            if over():
                return
            time.sleep(0.05)


def measure(app, what, over, results, phones=1):
    homes = [Home(app) for _ in range(phones)]
    readers = Readers(app)
    started = time.monotonic()
    readers.until(over)
    seconds = time.monotonic() - started
    for home in homes:
        home.close()
    row = dict(build=app.label, what=what, seconds=seconds, took=readers.took,
               gaps=[gap for home in homes for gap in home.gaps[1:]],
               polls=[took for home in homes for took in home.polls])
    results.append(row)
    row["load"] = run.load_average()[0]
    worst = max(readers.took, key=lambda path: max(readers.took[path]))
    print(f"  {app.label:5} {what:28} {seconds:6.1f} s, load {row['load']:.1f}, "
          f"{len(readers.took['/'])} rounds of pages, the slowest {max(readers.took[worst]):.1f} ms of "
          f"{worst.split('&output')[0]}, {len(row['polls'])} polls of Home", flush=True)


def film_library(other, label):
    other.mkdir(parents=True, exist_ok=True)
    return tempfile.TemporaryDirectory(dir=other.resolve(), prefix=f"films-{label}-")


def film(app, args):
    """A finished job with a film that a movie grabbed, whose library is on another file system."""
    folder = app.home / "complete" / "films" / "Big.Film.2020.1080p.WEB.H264-GRP"
    folder.mkdir(parents=True, exist_ok=True)
    video = folder / "Big.Film.2020.1080p.WEB.H264-GRP.mkv"
    with open(video, "wb") as out:
        block = os.urandom(1 << 20)
        for _ in range(int(args.film_gb * 1024)):
            out.write(block)
    db = sqlite3.connect(pages.database(app.home))
    now = int(time.time())
    db.execute("DELETE FROM job WHERE nzo_id = 'SABnzbd_nzo_f0000001'")
    db.execute("DELETE FROM movie_grab WHERE nzo_id = 'SABnzbd_nzo_f0000001'")
    row = dict(pages.finished(1, 0, now), nzo_id="SABnzbd_nzo_f0000001", storage=str(folder),
               name=folder.name, folder=folder.name, category="films", source="grab",
               grab_origin="movie", output_dir=str(folder.parent), position=-10_000_000)
    pages.insert(db, "job", [row])
    movie = db.execute("SELECT id FROM movie WHERE file IS NULL ORDER BY id LIMIT 1").fetchone()[0]
    pages.insert(db, "movie_grab", [dict(nzo_id=row["nzo_id"], movie=movie, indexer=1, guid="film",
                                         title=folder.name, quality="1080p", grabbed=now)])
    db.commit()
    db.close()
    return movie


def situations(args, app, server, rows):
    """One round of a build: what it is asked while it does each thing in turn."""
    def for_seconds(seconds):
        until = time.monotonic() + seconds
        return lambda: time.monotonic() > until

    for scenario in ("missing", "compressed"):
        app.configure()
        app.aim(server[scenario].port, 20)
        app.start()
        app.login()
        time.sleep(args.settle)
        if scenario == "missing":
            measure(app, "at rest", for_seconds(5), rows)
            measure(app, "five phones on Home", for_seconds(5), rows, phones=5)
            over, answered = for_seconds(5), []

            def search(n):
                while not over():
                    path = f"/api?t=tvsearch&cat=5000&q=burst{n}x{time.time_ns()}"
                    answered.append(app.page(f"{path}&apikey={run.SERVE_KEY}")[1])

            asked = [threading.Thread(target=search, args=(n,)) for n in range(20)]
            for one in asked:
                one.start()
            measure(app, "20 searches at a time", over, rows)
            for one in asked:
                one.join()
            rows[-1]["searches"] = len(answered)
            if set(answered) != {200}:
                raise SystemExit(f"the searches answered {set(answered)}")
            print(f"    {len(answered)} searches", flush=True)
        nzo = add(app, server[scenario].nzb)
        measure(app, f"the {scenario} post", lambda: ended(app, nzo), rows)
        forget(app, ended(app, nzo))
        app.stop()
    if app.has_movies and args.other:
        with film_library(args.other, app.label) as folder:
            library = Path(folder)
            (library / ".fusenet" / "replaced").mkdir(parents=True)
            movie = film(app, args)
            config = app.home / "config.toml"
            config.write_text(config.read_text().replace(str(app.home / "films"), str(library)))
            os.sync()
            try:
                app.start()
                app.login()
                there = lambda: b'class="movie-file"><dl' in app.page(f"/movies/{movie}")[2]
                measure(app, "a film copied between disks", there, rows)
            finally:
                app.stop()
        db = sqlite3.connect(pages.database(app.home))
        db.execute("UPDATE movie SET file = NULL, file_size = NULL, file_at = NULL, "
                   "file_first = NULL, file_placed = 0 WHERE id = ?", [movie])
        db.commit()
        db.close()
        shutil.rmtree(app.home / "complete", ignore_errors=True)


def part_pages(args, apps, results):
    rows = results["busy"] = []
    server = {}
    try:
        for scenario in ("missing", "compressed"):
            server[scenario] = post_of(args, scenario)[0]
        order = list(apps)
        for round_number in range(args.rounds):
            print(f"round {round_number}, load {run.load_average()[0]:.1f}", flush=True)
            for app in order:
                situations(args, app, server, rows)
            order = order[1:] + order[:1]
    finally:
        for one in server.values():
            one.stop()
    print("\nThe slowest answer of each run, ms: the median of the runs and their range\n")
    for what in dict.fromkeys(row["what"] for row in rows):
        print(f"{what}")
        for path in dict.fromkeys(path for row in rows for path in row["took"]):
            cells = []
            for app in apps:
                worst = [max(row["took"][path]) for row in rows
                         if (row["build"], row["what"]) == (app.label, what) and path in row["took"]]
                if worst:
                    cells.append(f"{app.label} {pages.spread(worst)}")
            print(f"  {re.sub(r'[?&](apikey|output)=[^&]*', '', path):40} " + "  |  ".join(cells))
        for app in apps:
            seen = [row for row in rows if (row["build"], row["what"]) == (app.label, what)]
            gaps = [max(row["gaps"]) for row in seen if row["gaps"]]
            if gaps:
                print(f"  the stream's longest silence, s: {app.label} {pages.spread(gaps, 2)}")


def part_idle(args, apps, results):
    """What each build costs with nobody there, one and five phones on Home, in windows of a minute."""
    rows = results["idle"] = []
    for app in apps:
        app.configure()
        app.start()
        app.login()
    time.sleep(args.idle_settle)
    for phones in args.phones:
        homes = [Home(app) for app in apps for _ in range(phones)]
        time.sleep(5 if phones else 0)
        seen = {app.label: [] for app in apps}
        for _ in range(args.rounds):
            before = {app.label: app.usage() for app in apps}
            time.sleep(60)
            for app in apps:
                used = app.usage()
                row = {name: used[name] - before[app.label][name] for name in used}
                row.update(build=app.label, phones=phones, rss_mb=app.rss_mb(),
                           anon_mb=run.proc_status_kb(app.process.pid, "RssAnon") / 1024,
                           load=run.load_average()[0])
                rows.append(row)
                seen[app.label].append(row)
        for home in homes:
            home.close()
        for app in apps:
            of = lambda key, by=1: pages.spread([row[key] / by for row in seen[app.label]], 3 if by > 1 else 1)
            print(f"  {phones} phones {app.label:5} CPU {of('run_ms', 600)} % of a core, "
                  f"{of('read_calls')} reads a minute, "
                  f"{of('rss_mb')} MB, {of('anon_mb')} of it anonymous, load {[round(row['load'], 1) for row in seen[app.label]]}",
                  flush=True)
    for app in apps:
        app.stop()


def prepare_stores(apps):
    """Seed only missing stores. Adding a build leaves every earlier home intact."""
    now = int(time.time())
    for app in apps:
        if next(app.home.glob("**/fusenet.db"), None):
            continue
        if app.home.exists() and any(app.home.iterdir()):
            raise SystemExit(f"no benchmark database in nonempty directory {app.home}")
        if app is apps[0]:
            pages.seed(app, now)
        else:
            if app.home.exists():
                app.home.rmdir()
            pages.clone_store(apps[0], app, now)


def main():
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("parts", nargs="*", metavar="PART", help="posts, pages, idle (default: all)")
    parser.add_argument("--scratch", type=Path, required=True)
    parser.add_argument("--examples", type=Path, required=True)
    parser.add_argument("--build", action="append", required=True, metavar="NAME=BIN",
                        help="a build to measure; the first one's store is filled, and copied for "
                             "each other, so name the oldest first")
    parser.add_argument("--data", type=Path, default=run.BENCH_DIR / "data")
    parser.add_argument("--other", type=Path, help="a folder on another file system")
    parser.add_argument("--film-gb", type=float, default=8)
    parser.add_argument("--rounds", type=int, default=5)
    parser.add_argument("--settle", type=float, default=5)
    parser.add_argument("--phones", type=int, nargs="+", default=[0, 1, 5],
                        help="how many phones have Home open in the idle part")
    parser.add_argument("--idle-settle", type=float, default=150)
    parser.add_argument("--scenario", nargs="+", choices=list(POSTS), default=list(POSTS))
    args = parser.parse_args()
    args.scratch, args.examples = args.scratch.resolve(), args.examples.resolve()
    builds = {}
    for build in args.build:
        label, _, binary = build.partition("=")
        home = args.scratch / label
        if (not binary or not re.fullmatch(r"[a-zA-Z0-9_-][a-zA-Z0-9_.-]*", label)
                or label in builds or label in ("fakes", "busy.json", "pages.json")
                or label in {f"news-{name}" for name in POSTS} or home.is_symlink()):
            parser.error(f"--build needs a unique NAME=BIN with a plain directory name: {build!r}")
        builds[label] = binary
    args.scratch.mkdir(parents=True, exist_ok=True)
    results = {"started": time.strftime("%F %T"), "load": [run.load_average()]}
    fakes = pages.Fakes(args.examples, args.scratch)
    apps = []
    try:
        for port, (label, binary) in zip(pages.ports(len(builds)), builds.items(), strict=True):
            apps.append(Busy(label, binary, args.scratch / label, port, fakes))
        prepare_stores(apps)
        for name, part in (("posts", part_posts), ("pages", part_pages),
                           ("idle", part_idle)):
            if not args.parts or name in args.parts:
                print(f"{name}, load {run.load_average()}", flush=True)
                part(args, apps, results)
    finally:
        for app in apps:
            app.stop()
        fakes.stop()
        (args.scratch / "busy.json").write_text(json.dumps(results, indent=1))


if __name__ == "__main__":
    main()
