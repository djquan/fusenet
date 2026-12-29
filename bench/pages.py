"""What the web server costs a large library: `fusenet serve` with 50,000 rows of history, 500 waiting
jobs, 300 shows of 50 episodes and one of 800, 1,000 movies, 200,000 releases and a week of notifications.

  python3 -I bench/pages.py --scratch DIR --base BIN --new BIN --examples DIR [PART ...]

  migrate   the start of --new on the store --base filled, and the start after it
  pages     each page and poll over HTTP: its time and its bytes, --rounds times, the builds in turn
  phone     each page in Chrome as a phone at a quarter of the CPU, the first visit and the next: the
            time to its first paint and to its load, and the main thread's time, layouts and elements
  priority  change all 500 paused jobs between Normal and High, checking the full order (opt in)
  pause     pause and resume the same 500 jobs, checking every status and the full order (opt in)
  open      CPU, reads and memory over --seconds with nobody there, and with 1 and 5 open
            pages of each kind

The store is filled by the servers' own first start and API and then by SQL, so each build reads a
schema it made. --examples is the folder of fusenet-testserver's built examples. Results go to
DIR/pages.json and to stdout. It uses the standard library, node and Chrome, and Linux's /proc.
"""

import argparse
import contextlib
import hashlib
import html
import http.client
import json
import os
import re
import shutil
import socket
import sqlite3
import statistics
import subprocess
import sys
import tempfile
import threading
import time
import urllib.parse
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(REPO / "bench"))
import run  # noqa: E402

DAY = 86_400
HISTORY, QUEUED, SHOWS, EPISODES, MOVIES, RELEASES = 50_000, 500, 300, 50, 1_000, 200_000
# One show that has run for decades.
LONG = 800
INDEXERS = 5
PASSWORD = "a long enough password"
PHONE = {"width": 390, "height": 844, "mobile": True, "scale": 3}
WORDS = ["Night", "Harbor", "Quiet", "Coast", "Copper", "Lantern", "Field", "Winter", "Signal",
         "Orchard", "Bridge", "Hollow", "Silver", "Garden", "Broken", "Station", "Last", "Ferry"]


def title_of(n):
    return f"The {WORDS[n % 18]} {WORDS[n // 18 % 18]} {n}"


def job_id(kind, n):
    return f"SABnzbd_nzo_{kind}{n:07d}"


def columns(db, table):
    return {row[1] for row in db.execute(f"PRAGMA table_info({table})")}


def insert(db, table, rows):
    """`rows` as dicts, each without the columns this schema does not have."""
    have = columns(db, table)
    names = None
    batch = []
    for row in rows:
        if names is None:
            names = [name for name in row if name in have]
        batch.append([row[name] for name in names])
    marks = ", ".join("?" * len(names))
    db.executemany(f"INSERT INTO {table} ({', '.join(names)}) VALUES ({marks})", batch)


def fill(path, now):
    """Fills the tables this schema has and that are empty."""
    db = sqlite3.connect(path)
    db.execute("PRAGMA foreign_keys = OFF")
    empty = lambda table: (columns(db, table)
                           and not db.execute(f"SELECT 1 FROM {table} LIMIT 1").fetchone())
    grabs = 10_000
    if empty("release"):
        insert(db, "release", (dict(
            id=n, indexer_id=n % INDEXERS + 1, guid=f"guid-{n}",
            title=f"{title_of(n % 5000).replace(' ', '.')}.S01E{n % 24 + 1:02}.1080p.WEB.H264-GRP{n}",
            size=2_000_000_000 + n, posted=now - n * 30, category=5040,
            upstream_url=f"http://127.0.0.1:1/api?t=get&id={n}&apikey={{{{indexer_key}}}}",
            info_url=f"http://127.0.0.1:1/details/{n}", last_seen=now - n * 12,
            indexer_url="http://127.0.0.1:1") for n in range(1, RELEASES + 1)))
        insert(db, "grab", (dict(
            release_id=n * 10, indexer_id=n % INDEXERS + 1, at=now - n * 260, origin="ui", ok=1,
            content=hashlib.sha256(b"grab%d" % n).digest()) for n in range(1, grabs + 1)))
        insert(db, "indexer_event", (dict(
            indexer_id=n % INDEXERS + 1, at=now - n * 30, kind="rss" if n % 3 else "query", ok=1,
            millis=120, user_agent="fusenet") for n in range(1, 20_001)))
    if empty("series"):
        insert(db, "series", (dict(
            id=s, tvmaze=s, tvdb=70_000 + s, imdb=f"tt{s:07}", title=title_of(s), year=2015 + s % 10,
            status="Running" if s % 3 else "Ended", network="Northlight", country="US",
            folder=f"{title_of(s)} ({2015 + s % 10})", resolution="1080p", monitored=1,
            monitor_new=1, added=now - 200 * DAY + s, refreshed=now - s * 60, numbering="seasons")
            for s in range(1, SHOWS + 2)))
        insert(db, "episode", (episode(s, e, now) for s in range(1, SHOWS + 1)
                               for e in range(EPISODES)))
        insert(db, "episode", (dict(
            episode(SHOWS + 1, e % EPISODES, now), id=SHOWS * EPISODES + e + 1, tvmaze=10**7 + e,
            season=e // 22 + 1, number=e % 22 + 1, aired=now - (LONG - e) * 14 * DAY,
            title=title_of(e)) for e in range(LONG)))
        # The shows' history: the newest `grabs` episodes that are here, a job each.
        had = db.execute("SELECT id, series, season, number FROM episode WHERE file IS NOT NULL "
                         "ORDER BY aired DESC LIMIT ?", [grabs]).fetchall()
        insert(db, "series_grab", (dict(
            nzo_id=job_id("s", n), series=row[1], indexer=1, guid=f"guid-{n}",
            title=f"{title_of(row[1]).replace(' ', '.')}.S{row[2]:02}E{row[3]:02}.1080p.WEB.H264-GRP",
            quality="1080p", grabbed=now - n * 900 - 600, settled=now - n * 900, outcome="imported")
            for n, row in enumerate(had)))
        insert(db, "series_grab_episode",
               (dict(nzo_id=job_id("s", n), episode=row[0]) for n, row in enumerate(had)))
        insert(db, "series_search", (dict(
            series=n % SHOWS + 1, season=None, episode=None, asked=now - n * 900 - 60,
            finished=now - n * 900, grabbed=n % 2, note=None if n % 2 else "nothing found")
            for n in range(600)))
    if not db.execute("SELECT 1 FROM job WHERE phase = 'finished' LIMIT 1").fetchone():
        insert(db, "job", (finished(n, grabs, now) for n in range(HISTORY)))
    if "file_at" in columns(db, "episode") and not db.execute(
            "SELECT 1 FROM episode WHERE file_first IS NOT NULL LIMIT 1").fetchone():
        db.execute("UPDATE episode SET airdate = date(aired, 'unixepoch')")
        db.execute("UPDATE episode SET file_first = file_at WHERE file_at > ?", [now - 60 * DAY])
        db.execute("UPDATE series SET numbering = 'seasons', refreshed = ? - id * 60", [now])
    if empty("movie"):
        insert(db, "movie", (movie(m, now) for m in range(1, MOVIES + 1)))
        insert(db, "movie_grab", (dict(
            nzo_id=job_id("m", m), movie=m, indexer=1, guid=f"guid-m{m}",
            title=f"{title_of(m).replace(' ', '.')}.2020.1080p.WEB.H264-GRP", quality="1080p",
            grabbed=now - m * 4000 - 600, settled=now - m * 4000, outcome="imported")
            for m in range(1, 851)))
        insert(db, "movie_search", (dict(
            movie=m, asked=now - m * 600 - 60, finished=now - m * 600, grabbed=0,
            note="nothing found") for m in range(851, 1001)))
        insert(db, "replaced_file", (dict(
            library="/nowhere", path=f"Old {n}/Old {n}.mkv", size=1, at=now - n * 3600,
            moved=now - n * 3600) for n in range(100)))
    # A start writes events of its own, of the services that work, and tells of none.
    if columns(db, "notice_event") and not db.execute(
            "SELECT 1 FROM notice_event WHERE told = 1 LIMIT 1").fetchone():
        events = [(f"series:{n % SHOWS + 1}", dict(event="episodes_ready", series=n % SHOWS + 1,
                                                   show=title_of(n % SHOWS + 1), episodes=[]))
                  for n in range(1_000)]
        insert(db, "notice_event", (dict(
            topic=topic, data=json.dumps(data), at=now - (1000 - n) * 600,
            routed=now - (1000 - n) * 600, told=1) for n, (topic, data) in enumerate(events)))
        insert(db, "notice_message", (dict(
            destination="Phone", data=json.dumps(data), at=now - (1000 - n) * 600,
            due=now - (1000 - n) * 600, tries=1, ended=now - (1000 - n) * 600)
            for n, (_, data) in enumerate(events)))
    db.commit()
    db.close()


def episode(s, e, now):
    # Weekly, the last of a running show three weeks ahead; one in thirty that aired is missing.
    ahead = 3 if s % 3 else -30
    aired = now - now % DAY + 72_000 + (s % 7) * DAY - (EPISODES - 1 - e - ahead) * 7 * DAY
    here = aired < now and (s * 7 + e) % 30 != 0
    season, number = e // 10 + 1, e % 10 + 1
    name = f"{title_of(s)} ({2015 + s % 10})"
    return dict(
        id=(s - 1) * EPISODES + e + 1, series=s, tvmaze=s * 1000 + e, season=season, number=number,
        title=title_of(s * 31 + e), aired=aired, monitored=1,
        file=f"{name}/Season {season:02}/{name} - S{season:02}E{number:02}.mkv" if here else None,
        file_size=2_000_000_000 + e if here else None, file_quality="1080p" if here else None,
        searched=now - 3600 if aired < now and not here else None)


def movie(m, now):
    have = m <= 850
    out = now - now % DAY - (m % 900 + 100) * DAY if m <= 920 else now + (m - 940) * DAY
    path = f"{title_of(m)} (2020)/{title_of(m)} (2020) [1080p].mkv"
    return dict(
        id=m, tmdb=m, imdb=f"tt{m:07}", title=title_of(m), year=2020, status="Released", runtime=110,
        cinemas=out - 90 * DAY, digital=out, folder=f"{title_of(m)} (2020)", resolution="1080p",
        monitored=1, added=now - 100 * DAY, refreshed=now - m * 60,
        searched=now - 3600 if not have else None, file=path if have else None,
        file_size=8_000_000_000 + m if have else None, file_quality="1080p" if have else None,
        file_first=now - m * 4000 if have else None, file_at=now - m * 4000 if have else None)


def finished(n, grabs, now):
    kind = "s" if n < grabs else "m" if grabs < n <= grabs + 850 else "h"
    of = n if n < grabs else n - grabs if kind == "m" else n
    failed = kind == "h" and n % 20 == 0
    name = f"{title_of(n % 5000).replace(' ', '.')}.S01E{n % 24 + 1:02}.1080p.WEB.H264-GRP{n}"
    grabbed = kind != "h"
    return dict(
        nzo_id=job_id(kind, of), content=hashlib.sha256(name.encode()).digest(), name=name,
        output_dir="/nowhere/tv", folder=name, category="series" if grabbed else "tv", priority=0,
        position=-n - 1, pp=3, source="grab" if grabbed else "upload",
        source_name=None if grabbed else f"{name}.nzb",
        grab_origin={"s": "series", "m": "movie"}.get(kind), bytes_total=2_000_000_000,
        bytes_done=2_000_000_000, files_total=30, added=now - n * 300 - 900, phase="finished",
        outcome="failed" if failed else "completed", fail_kind="incomplete" if failed else None,
        fail_message="Articles are missing." if failed else None,
        storage=None if failed else f"/nowhere/tv/{name}", finished=now - n * 300,
        download_secs=300, postproc_secs=20, bytes_fetched=2_000_000_000,
        stage_log=json.dumps([{"name": "Download", "actions": ["Downloaded in 5 min"]},
                              {"name": "Unpack", "actions": ["Unpacked 30 files"]}]))


class Fakes:
    """The news server and the indexers every server under test is given."""

    def __init__(self, examples, scratch):
        with contextlib.ExitStack() as stack:
            folder = Path(stack.enter_context(tempfile.TemporaryDirectory(dir=scratch)))
            self.news = run.Server(examples / "serve", folder / "news",
                                   synthetic=[("a.bin", run.PART_SIZE)], threads=1)
            stack.callback(self.news.stop)
            self.indexers = run.FakeIndexers(examples / "serve-indexer", folder / "indexers",
                                             INDEXERS, releases=100)
            stack.callback(self.indexers.stop)
            self.resources = stack.pop_all()

    def stop(self):
        self.resources.close()


def ports(count):
    """Choose distinct loopback ports. A child still has to prove it bound its own."""
    with contextlib.ExitStack() as stack:
        sockets = [stack.enter_context(socket.socket()) for _ in range(count)]
        for sock in sockets:
            sock.bind(("127.0.0.1", 0))
        return [sock.getsockname()[1] for sock in sockets]


class App:
    """`fusenet serve` of one build in one home."""

    def __init__(self, label, binary, home, port, fakes):
        # A fresh comparison replaces these homes. Only reuse folders created by
        # this harness, including the ones from before the current build.
        if home.is_symlink() or (home.exists() and not home.is_dir()):
            raise SystemExit(f"expected a benchmark directory at {home}")
        if home.exists() and any(home.iterdir()):
            config = home / "config.toml"
            if (any(entry.is_symlink() for entry in home.iterdir()) or not config.is_file()
                    or f'api_key = "{run.SERVE_KEY}"' not in config.read_text().splitlines()):
                raise SystemExit(f"refusing to replace a non-benchmark directory: {home}")
        self.label, self.binary, self.home, self.port = label, Path(binary), home, port
        # The base may be a build from before there were movies, whose settings refuse them.
        self.has_movies = b"/movies/wanted" in Path(binary).read_bytes()
        self.fakes, self.process = fakes, None

    def configure(self):
        salt = b"0123456789abcdef"
        digest = hashlib.pbkdf2_hmac("sha256", PASSWORD.encode(), salt, 600_000)
        self.home.mkdir(mode=0o700, parents=True, exist_ok=True)
        # A library that is empty while the store has its files is a disk that is away.
        (self.home / "tv" / title_of(1)).mkdir(parents=True, exist_ok=True)
        (self.home / "films" / title_of(1)).mkdir(parents=True, exist_ok=True)
        lines = [f'work_dir = "{self.home / "work"}"', "[web]",
                 f'listen = "127.0.0.1:{self.port}"', f'api_key = "{run.SERVE_KEY}"',
                 f'password_hash = "pbkdf2-sha256$600000${salt.hex()}${digest.hex()}"',
                 "[downloads]", f'complete_dir = "{self.home / "complete"}"',
                 "[series]", 'metadata_url = "http://127.0.0.1:1"']
        if self.has_movies:
            lines += ["[movies]", 'metadata_url = "http://127.0.0.1:1"', 'api_key = "no-key"',
                      "[pushover]", 'url = "http://127.0.0.1:1"',
                      "[[notify]]", 'name = "Phone"', 'kind = "pushover"',
                      f'user_key = "{"u" * 30}"', f'app_token = "{"a" * 30}"', "events = []",
                      "[[category]]", 'name = "films"', f'dir = "{self.home / "films"}"']
        lines += ["[[category]]", 'name = "series"', f'dir = "{self.home / "tv"}"',
                  "[[server]]", 'host = "127.0.0.1"', f"port = {self.fakes.news.port}",
                  "tls = false", "connections = 4"]
        for number, (port, key) in enumerate(self.fakes.indexers.entries(), 1):
            lines += ["[[indexer]]", f"id = {number}", f'name = "Fake {number}"',
                      f'url = "http://127.0.0.1:{port}"', f'api_key = "{key}"',
                      "allow_private = true"]
        config = self.home / "config.toml"
        config.write_text("\n".join(lines) + "\n")
        config.chmod(0o600)

    def start(self):
        """Starts it and answers the seconds until it takes a request."""
        with (self.home / "stdout.log").open("ab") as log:
            started = time.perf_counter()
            self.process = subprocess.Popen(
                [str(self.binary), "serve", "--config", str(self.home / "config.toml")],
                stdout=log, stderr=subprocess.STDOUT, env=dict(os.environ, **run.package_env()))
        # Another benchmark may have taken this port before the child could
        # bind. Never send requests until this exact process records its listener.
        lock = self.home / "fusenet.lock"
        expected = f"{self.process.pid}\n127.0.0.1:{self.port}\n".encode()
        while True:
            try:
                if lock.read_bytes() == expected and self.get("/ping", timeout=1)[0] == 200:
                    break
            except OSError:
                pass
            if self.process.poll() is not None:
                raise SystemExit(f"{self.label} did not start: {self.home / 'stdout.log'}")
            if time.perf_counter() - started > 300:
                raise SystemExit(f"{self.label} did not answer in 300 s")
            time.sleep(0.002)
        self.cookie = None
        return time.perf_counter() - started

    def stop(self):
        if self.process and self.process.poll() is None:
            self.process.terminate()
            self.process.wait(60)

    def get(self, path, headers=None, timeout=60, method="GET", body=None):
        connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=timeout)
        try:
            connection.request(method, path, body=body, headers=headers or {})
            response = connection.getresponse()
            return response.status, response.read(), response.headers
        finally:
            connection.close()

    def api(self, body=None, headers=None, **params):
        query = urllib.parse.urlencode(dict(params, output="json", apikey=run.SERVE_KEY))
        status, answer, _ = self.get(f"/api?{query}", method="POST" if body else "GET", body=body,
                                     headers=headers)
        if status != 200:
            raise SystemExit(f"{params} answered {status}: {answer[:300]}")
        return json.loads(answer)

    def login(self):
        status, _, headers = self.get("/login", method="POST", body=urllib.parse.urlencode(
            {"password": PASSWORD}), headers={
                "Origin": f"http://127.0.0.1:{self.port}",
                "Content-Type": "application/x-www-form-urlencoded"})
        self.cookie = re.search(r"fusenet_session=([0-9a-f]+)", headers.get("Set-Cookie", ""))[1]
        return self.cookie

    def page(self, path):
        headers = {"Cookie": f"fusenet_session={self.cookie}"}
        if path.startswith("/?"):
            headers["HX-Request"] = "true"
        started = time.perf_counter()
        status, body, _ = self.get(path, headers)
        return (time.perf_counter() - started) * 1000, status, body

    def usage(self):
        """What the process used so far, the threads that ended included: CPU ms, and the read calls
        and the bytes written. A sum over the threads there are goes down when one ends."""
        pid = self.process.pid
        cpu = time.clock_gettime_ns((~pid << 3) | 2)  # the CPU clock of another process
        io = dict(line.split(": ") for line in Path(f"/proc/{pid}/io").read_text().splitlines())
        return {"run_ms": cpu / 1e6, "read_calls": int(io["syscr"]),
                "written": int(io["write_bytes"])}

    def rss_mb(self):
        return run.proc_status_kb(self.process.pid, "VmRSS") / 1024


def nzb(name):
    return (f'<?xml version="1.0"?><nzb xmlns="http://www.newzbin.com/DTD/2003/nzb"><file poster="p" '
            f'date="1" subject="&quot;{name}.mkv&quot; yEnc (1/1)"><groups><group>a.b</group></groups>'
            f'<segments><segment bytes="700000" number="1">{name}@x</segment></segments></file></nzb>')


def add_queue(app):
    app.api(mode="pause")
    for n in range(QUEUED):
        name = f"{title_of(n).replace(' ', '.')}.S02E{n % 24 + 1:02}.1080p.WEB.H264-GRP"
        edge = "----pages"
        body = (f'--{edge}\r\nContent-Disposition: form-data; name="name"; filename="{name}.nzb"\r\n'
                f"Content-Type: application/x-nzb\r\n\r\n{nzb(name)}\r\n--{edge}--\r\n").encode()
        app.api(body=body, headers={"Content-Type": f"multipart/form-data; boundary={edge}"},
                mode="addfile", cat="tv")


def database(home):
    return next(iter(home.glob("**/fusenet.db")))


def seed(base, now):
    base.configure()
    base.start()
    add_queue(base)
    base.stop()
    fill(database(base.home), now)


def clone_store(base, new, now):
    shutil.copytree(base.home, new.home)
    new.configure()
    # The settings name the folder of the base; the database's own rows name neither.
    first = new.start()
    new.stop()
    fill(database(new.home), now)
    return first


def prepare(args, base, new, results):
    """Fills a home for each build, and times the first start of the new one on the base's."""
    now = int(time.time())
    for app in (base, new):
        if app.home.exists():
            shutil.rmtree(app.home)
    seed(base, now)
    first = clone_store(base, new, now)
    results["migrate"] = {"db_mb": database(base.home).stat().st_size / 1e6, "first_s": first,
                          "after_s": [], "base_s": []}
    for _ in range(args.rounds):
        for app, key in ((base, "base_s"), (new, "after_s")):
            results["migrate"][key].append(app.start())
            app.stop()


HISTORY_FIND = "/history?search=Harbor"
PAGES = ["/", "/queue", "/history", "/history?page=400", HISTORY_FIND, "/search",
         "/search?q=show", "/series", "/series/wanted", "/series/upcoming", "/series/1",
         f"/series/{SHOWS + 1}", "/movies",
         "/movies/wanted", "/movies/1", "/more", "/settings/servers", "/settings/indexers",
         "/settings/notifications", "/settings/movies", "/settings/series", "/system/status",
         "/system/log"]


def polls(app):
    """What an open page asks again and again, a phone's calendar, and what apps poll."""
    key = f"apikey={run.SERVE_KEY}"
    asked = ["/series/1/live", "/movies/live", "/movies/1/live",
             f"/api?mode=queue&start=0&limit=0&output=json&{key}",
             f"/api?mode=history&start=0&limit=60&cat=tv&output=json&{key}",
             f"/api?mode=fullstatus&skip_dashboard=1&output=json&{key}",
             f"/api/v1/indexer?{key}", f"/api/v1/health?{key}", f"/api/v1/indexerstats?{key}",
             f"/api/v1/history?page=1&pageSize=50&{key}", f"/metrics?{key}"]
    # Home's poller and the link of the calendar are in the pages, with what they ask for.
    for page, pattern in (("/", r'id="home-poll"[^>]* hx-get="([^"]+)"'),
                          ("/series/upcoming", r'(/calendar\.ics\?key=\w+)')):
        found = re.search(pattern, app.page(page)[2].decode())
        if found:
            asked.append(html.unescape(found[1]))
    return asked


def spread(values, digits=1):
    values = sorted(values)
    return (f"{statistics.median(values):.{digits}f} "
            f"({values[0]:.{digits}f} to {values[-1]:.{digits}f})")


def part_priority(args, apps, results):
    bulk_edit(args, apps, results, "priority")


def part_pause(args, apps, results):
    bulk_edit(args, apps, results, "pause")


def bulk_edit(args, apps, results, part):
    """Compare a real bulk edit. Keep login, rendering and verification outside the timer."""
    out = results[part] = {}
    if part == "priority":
        field, initial = "priority", "Normal"
        steps = [("priority", {"value": 1}, "High"), ("priority", {"value": 0}, "Normal")]
    else:
        field, initial = "status", "Queued"
        steps = [("pause", {}, "Paused"), ("resume", {}, "Queued")]
    requests = {}

    def queue(app):
        return app.api(mode="queue", limit=0)["queue"]["slots"]

    for app in apps:
        app.start()
        app.login()
    time.sleep(args.settle)
    for app in apps:
        _, status, page = app.page("/queue")
        form = re.search(rb'hx-headers="([^"]+)"', page)
        if status != 200 or not form:
            raise SystemExit(f"{app.label}: cannot read the authenticated queue")
        headers = json.loads(html.unescape(form[1].decode()))
        headers.update({"Cookie": f"fusenet_session={app.cookie}", "HX-Request": "true",
                        "Origin": f"http://127.0.0.1:{app.port}",
                        "Content-Type": "application/x-www-form-urlencoded"})
        jobs = queue(app)
        ids = [row["nzo_id"] for row in jobs]
        if len(ids) != QUEUED or len(set(ids)) != QUEUED or any(row[field] != initial for row in jobs):
            raise SystemExit(f"{app.label}: expected {QUEUED} jobs with {field} {initial}")
        requests[app.label] = headers, ids
        out[app.label] = {"ms": [], "cpu_ms": [], "load": [], "jobs": len(ids)}

    # Alternate after the warm-up so every job changes on every pass.
    for i in range(args.rounds + 1):
        action, fields, expected = steps[i % 2]
        for app in apps:
            headers, ids = requests[app.label]
            form = urllib.parse.urlencode({"ids": ",".join(ids), **fields}).encode()
            load = run.load_average()[0]
            cpu = app.usage()["run_ms"]
            start = time.perf_counter()
            status, _, response = app.get(f"/queue/bulk/{action}", headers, method="POST", body=form)
            elapsed = (time.perf_counter() - start) * 1000
            used = app.usage()["run_ms"] - cpu
            jobs = queue(app)
            if (status != 200 or f"{len(ids)} jobs" not in response.get("HX-Trigger", "")
                    or [row["nzo_id"] for row in jobs] != ids
                    or any(row[field] != expected for row in jobs)):
                raise SystemExit(f"{app.label}: incomplete bulk edit or unexpected order ({status})")
            if i:
                out[app.label]["ms"].append(elapsed)
                out[app.label]["cpu_ms"].append(used)
                out[app.label]["load"].append(load)
    for app in apps:
        app.stop()
        row = out[app.label]
        print(f"  {app.label}: {row['jobs']} jobs, {spread(row['ms'])} ms, "
              f"{spread(row['cpu_ms'])} ms CPU", flush=True)


def part_pages(args, apps, results):
    out = results["pages"] = {}
    for app in apps:
        app.start()
        app.login()
    time.sleep(args.settle)
    # Calendar links and Home poll cursors belong to a single store. Pair the
    # requests by their public labels and keep the original paths with each app.
    requests = {}
    for app in apps:
        for path in PAGES + polls(app):
            parts = urllib.parse.urlsplit(path)
            query = urllib.parse.urlencode([
                (key, value) for key, value in urllib.parse.parse_qsl(parts.query, keep_blank_values=True)
                if key not in ("apikey", "key", "jobs", "seen")
            ])
            name = parts.path + ("?" + query if query else "")
            if path.startswith("/?"):
                name += " (poll)"
            requests.setdefault(name, {})[app.label] = path
    for name, paths in requests.items():
        if len(paths) != len(apps):
            print(f"  {name}: skipped, no matching link on both builds")
            continue
        rows = {app.label: [] for app in apps}
        seen = {}
        loads = []
        for _ in range(args.rounds + 1):
            loads.append(run.load_average()[0])
            for app in apps:
                took, status, body = app.page(paths[app.label])
                if status in (401, 403):
                    raise SystemExit(f"{app.label} {name} refused the benchmark request ({status})")
                if name == HISTORY_FIND and not re.search(
                        rb'<input [^>]*id="history-search"[^>]*value="Harbor"', body):
                    raise SystemExit(f"{app.label} did not apply the History filter")
                rows[app.label].append(took)
                seen[app.label] = (status, len(body))
        out[name] = {label: {"ms": took[1:], "status": seen[label][0], "bytes": seen[label][1]}
                     for label, took in rows.items()}
        out[name]["load"] = loads
        cells = [f"{label} {seen[label][0]} {spread(took[1:])} ms {seen[label][1] / 1000:.0f} kB"
                 for label, took in rows.items()]
        print(f"  {name:55} " + "  |  ".join(cells), flush=True)
    for app in apps:
        app.stop()


class Chrome:
    def __init__(self, port):
        chrome = os.environ.get("FUSENET_CHROME", "/usr/bin/google-chrome")
        self.process = subprocess.Popen(
            [os.environ.get("FUSENET_NODE", "node"),
             str(REPO / "crates/fusenet-cli/tests/browser/drive.mjs"),
             json.dumps({"chrome": chrome, "port": port, "width": 390, "height": 844})],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        self.process.stdout.readline()

    def call(self, cmd, **args):
        self.process.stdin.write(json.dumps(dict(args, cmd=cmd)) + "\n")
        self.process.stdin.flush()
        answer = json.loads(self.process.stdout.readline())
        if not answer["ok"]:
            raise RuntimeError(answer["error"])
        return answer["value"]

    def close(self):
        self.process.communicate(timeout=20)


TIMES = """(() => { const n = performance.getEntriesByType('navigation')[0];
  const paint = performance.getEntriesByName('first-contentful-paint')[0];
  return JSON.stringify({ttfb: n.responseStart, dom: n.domContentLoadedEventEnd, load: n.loadEventEnd,
    paint: paint ? paint.startTime : 0,
    bytes: n.transferSize + performance.getEntriesByType('resource').reduce((s, r) => s + r.transferSize, 0),
    requests: 1 + performance.getEntriesByType('resource').length,
    elements: document.querySelectorAll('*').length}); })()"""


def visit(chrome, url):
    before = chrome.call("metrics")
    chrome.call("goto", url=url)
    time.sleep(1.2)
    after = chrome.call("metrics")
    row = json.loads(chrome.call("eval", expr=TIMES))
    # A script that fails does no work, and its page would be the fastest of all.
    broken = {kind: found for kind, found in chrome.call("problems").items() if found}
    if broken:
        raise SystemExit(f"{url}: {broken}")
    # A new page's process may start its counts from zero.
    of = lambda name: after[name] - before[name] if after[name] >= before[name] else after[name]
    row.update(main_ms=of("TaskDuration") * 1000, script_ms=of("ScriptDuration") * 1000,
               layout_ms=of("LayoutDuration") * 1000, style_ms=of("RecalcStyleDuration") * 1000,
               layouts=of("LayoutCount"), styles=of("RecalcStyleCount"))
    return row


def part_phone(args, apps, results):
    out = results["phone"] = {}
    chrome = Chrome(ports(1)[0])
    try:
        for app in apps:
            app.start()
            app.login()
        chrome.call("viewport", **PHONE)
        chrome.call("throttle", rate=4)
        if args.mbits:
            chrome.call("network", mbits=args.mbits, ms=args.ms)
        time.sleep(args.settle)
        for path in args.path or PAGES:
            if path in ("/history?page=400", "/search?q=show"):
                continue
            rows = {}
            for _ in range(args.rounds):
                for app in apps:
                    if app.page(path)[1] != 200:
                        continue
                    url = f"http://127.0.0.1:{app.port}{path}"
                    # A cookie is of a host whatever its port, and the builds share the host.
                    chrome.call("cookie", name="fusenet_session", value=app.cookie, url=url)
                    for kind in ("first", "next"):
                        chrome.call("goto", url="about:blank")
                        if kind == "first":
                            chrome.call("clearCache")
                        rows.setdefault((app.label, kind), []).append(
                            dict(visit(chrome, url), load_average=run.load_average()[0]))
            out[path] = {f"{label} {kind}": seen for (label, kind), seen in rows.items()}
            loads = [row["load_average"] for seen in rows.values() for row in seen]
            print(f"  {path}, load {min(loads):.1f} to {max(loads):.1f}")
            for (label, kind), seen in rows.items():
                last = seen[-1]
                print(f"    {label:4} {kind:5} paint {spread([r['paint'] for r in seen], 0):18} "
                      f"load {spread([r['load'] for r in seen], 0):18} "
                      f"main {spread([r['main_ms'] for r in seen], 0):18} "
                      f"script {statistics.median(r['script_ms'] for r in seen):.0f} "
                      f"layout {statistics.median(r['layout_ms'] for r in seen):.0f} "
                      f"style {statistics.median(r['style_ms'] for r in seen):.0f} ms, "
                      f"{last['layouts']} layouts, {last['elements']} elements, "
                      f"{last['bytes'] / 1000:.0f} kB in {last['requests']}", flush=True)
        for app in apps:
            app.stop()
    finally:
        chrome.close()


class Stream(threading.Thread):
    def __init__(self, app, query):
        super().__init__(daemon=True)
        self.connection = http.client.HTTPConnection("127.0.0.1", app.port, timeout=None)
        self.connection.request("GET", f"/native/v1/events{query}",
                                headers={"Cookie": f"fusenet_session={app.cookie}"})
        self.response = self.connection.getresponse()
        self.bytes = 0
        self.start()

    def run(self):
        try:
            while chunk := self.response.read1(1 << 16):
                self.bytes += len(chunk)
        except (OSError, ValueError, AttributeError, http.client.HTTPException):
            pass

    def close(self):
        try:
            self.connection.sock.shutdown(2)
        except (OSError, AttributeError):
            pass


def part_open(args, apps, results):
    out = results["open"] = []
    for app in apps:
        app.start()
        app.login()
    time.sleep(args.settle)
    print("  settled", {app.label: f"{app.rss_mb():.1f} MB" for app in apps}, flush=True)
    kinds = [("nobody", "", 0), ("queue", "", 1), ("queue", "", 5), ("home", "?page=home", 1),
             ("home", "?page=home", 5), ("history", "?page=history", 5)]
    for kind, query, count in kinds:
        streams = {app.label: [Stream(app, query) for _ in range(count)] for app in apps}
        time.sleep(3)
        before = {app.label: (app.usage(), sum(s.bytes for s in streams[app.label]))
                  for app in apps}
        time.sleep(args.seconds)
        for app in apps:
            used, was = app.usage(), before[app.label]
            row = {"open": kind, "count": count, "build": app.label, "seconds": args.seconds,
                   "rss_mb": app.rss_mb(),
                   "stream_bytes": sum(s.bytes for s in streams[app.label]) - was[1]}
            row.update({name: used[name] - was[0][name] for name in used})
            out.append(row)
            print(f"  {kind:8} x{count} {app.label:4} CPU {row['run_ms'] / args.seconds / 10:.3f} % "
                  f"of a core, {row['read_calls'] / args.seconds:.1f} reads/s, "
                  f"{row['written'] / 1000:.0f} kB written, {row['stream_bytes']} bytes streamed, "
                  f"{row['rss_mb']:.1f} MB", flush=True)
        for stream in sum(streams.values(), []):
            stream.close()
        time.sleep(2)
    for app in apps:
        app.stop()


def main():
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("parts", nargs="*", metavar="PART",
                        help="migrate, pages, phone, open (default), priority, pause (opt in)")
    for name in ("--scratch", "--base", "--new", "--examples"):
        parser.add_argument(name, type=Path, required=True)
    parser.add_argument("--rounds", type=int, default=5)
    parser.add_argument("--seconds", type=int, default=60)
    parser.add_argument("--mbits", type=float, help="the phone's connection, both ways "
                        "(default: loopback, with no transfer time)")
    parser.add_argument("--ms", type=float, default=100, help="and its round trip")
    parser.add_argument("--path", nargs="+", help="the pages the phone opens (default: all)")
    parser.add_argument("--settle", type=int, default=150,
                        help="seconds after a start before anything is measured: the first steps of "
                             "the watchers, the upkeep and the events of the start are over "
                             "(default 150)")
    parser.add_argument("--reuse", action="store_true", help="keep the stores of the last run")
    args = parser.parse_args()
    args.scratch = args.scratch.resolve()
    args.scratch.mkdir(parents=True, exist_ok=True)
    parts = args.parts or ["migrate", "pages", "phone", "open"]
    if {"priority", "pause"}.intersection(parts) and (args.reuse or args.rounds < 5):
        parser.error("bulk edits need fresh benchmark stores and at least five rounds")
    results = {"load": [run.load_average()], "started": time.strftime("%F %T")}
    fakes = Fakes(args.examples.resolve(), args.scratch)
    apps = []
    try:
        base_port, new_port = ports(2)
        apps.append(App("base", args.base, args.scratch / "base", base_port, fakes))
        apps.append(App("new", args.new, args.scratch / "new", new_port, fakes))
        if not args.reuse:
            prepare(args, *apps, results)
        for app in apps:
            app.configure()
        if "migrate" in results:
            made = results["migrate"]
            print(f"start on a store of {made['db_mb']:.0f} MB: migrated in {made['first_s']:.2f} s, "
                  f"then {spread(made['after_s'], 3)} s, base {spread(made['base_s'], 3)} s")
        for name, part in (("pages", part_pages), ("phone", part_phone), ("open", part_open),
                           ("priority", part_priority), ("pause", part_pause)):
            if name in parts:
                print(f"{name}, load {run.load_average()}")
                part(args, apps, results)
                results["load"].append(run.load_average())
    finally:
        for app in apps:
            app.stop()
        fakes.stop()
        (args.scratch / "pages.json").write_text(json.dumps(results, indent=1))


if __name__ == "__main__":
    main()
