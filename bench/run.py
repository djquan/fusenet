#!/usr/bin/env python3
"""Benchmarks for fusenet: pipelining, CPU per gigabyte, and whole-job comparisons against
SABnzbd and NZBGet. Run with `python3 -I bench/run.py <command> --help`. docs/benchmarks.md says
what each command measures and how its numbers were read.

Every downloader is driven as a black box against the same `fusenet-testserver` (the `serve`
example) on localhost. Nothing here reads their source.
"""

import argparse
import base64
import hashlib
import json
import os
import platform
import random
import resource
import shutil
import statistics
import subprocess
import sys
import threading
import time
import urllib.parse
import urllib.request
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
SERVE = REPO / "target/release/examples/serve"
FUSENET = REPO / "target/release/fusenet"
SAB = Path("/Applications/SABnzbd.app/Contents/MacOS/SABnzbd")
SAB_PAR2 = Path("/Applications/SABnzbd.app/Contents/Frameworks/macos/par2/par2")
NZBGET = Path(shutil.which("nzbget") or "/opt/homebrew/bin/nzbget")
NZBGET_TEMPLATE = Path("/opt/homebrew/share/nzbget/nzbget.conf")
RAR = Path.home() / ".local/opt/rar-7.23/rar"
UNRAR = Path.home() / ".local/opt/rar-7.23/unrar"

PART_SIZE = 716_800
SAMPLE_EVERY = 0.2


def build_binaries():
    """Builds the release binaries every run times, so a stale build is never measured."""
    subprocess.run(["cargo", "build", "--release", "--quiet", "-p", "fusenet-cli",
                    "-p", "fusenet-testserver", "--example", "serve", "--bin", "fusenet"],
                   cwd=REPO, check=True)


def log(*parts):
    print(time.strftime("%H:%M:%S"), *parts, file=sys.stderr, flush=True)


def load_average():
    return os.getloadavg()


# ---------------------------------------------------------------------------------------------
# The test server

class Server:
    """The `serve` example in the background, with its NZB and its counters."""

    def __init__(self, scratch, *, dir=None, synthetic=(), latency_ms=None, threads=8,
                 cache=False, missing_percent=None, expected=False, slow=None):
        scratch.mkdir(parents=True, exist_ok=True)
        self.nzb = scratch / "post.nzb"
        self.stats = scratch / "server-stats"
        self.expected = scratch / "expected.sha256" if expected else None
        cmd = [str(SERVE), "--nzb", str(self.nzb), "--part-size", str(PART_SIZE),
               "--threads", str(threads), "--stats-file", str(self.stats)]
        if dir:
            cmd += ["--dir", str(dir)]
        for name, size in synthetic:
            cmd += ["--synthetic", f"{name}:{size}"]
        if latency_ms:
            cmd += ["--latency-ms", str(latency_ms)]
        if slow:
            cmd += ["--slow", str(slow)]
        if cache:
            cmd += ["--cache"]
        if missing_percent:
            cmd += ["--missing-percent", str(missing_percent)]
        if self.expected:
            cmd += ["--expected", str(self.expected)]
        self.process = subprocess.Popen(cmd, stdout=subprocess.PIPE, text=True)
        line = self.process.stdout.readline().strip()
        if not line.startswith("listening "):
            self.process.kill()
            raise SystemExit(f"serve did not start: {line!r}")
        self.port = int(line.rsplit(":", 1)[1])

    def counters(self):
        time.sleep(0.25)
        values = {}
        for line in self.stats.read_text().splitlines():
            if "=" in line and not line.startswith("body "):
                key, value = line.split("=", 1)
                values[key] = int(value)
        return values

    def stop(self):
        self.process.terminate()
        self.process.wait()


# ---------------------------------------------------------------------------------------------
# Measuring a process tree

def process_table():
    out = subprocess.run(["ps", "-A", "-o", "pid=,ppid=,rss="], capture_output=True,
                         text=True).stdout
    table = {}
    for line in out.splitlines():
        pid, ppid, rss = line.split()
        table[int(pid)] = (int(ppid), int(rss))
    return table


def tree_rss(root):
    """Resident kilobytes of `root` and every process below it."""
    table = process_table()
    children = {}
    for pid, (ppid, _) in table.items():
        children.setdefault(ppid, []).append(pid)
    total, stack = 0, [root]
    while stack:
        pid = stack.pop()
        if pid in table:
            total += table[pid][1]
        stack.extend(children.get(pid, []))
    return total


def tree_cpu(root):
    """CPU seconds so far of `root` and every live process below it."""
    out = subprocess.run(["ps", "-A", "-o", "pid=,ppid=,time="], capture_output=True,
                         text=True).stdout
    parent, cpu = {}, {}
    for line in out.splitlines():
        pid, ppid, spent = line.split()
        parent[int(pid)] = int(ppid)
        cpu[int(pid)] = parse_cpu_time(spent)
    total = 0.0
    for pid in cpu:
        walk = pid
        while walk in parent and walk != root and walk > 1:
            walk = parent[walk]
        if walk == root:
            total += cpu[pid]
    return total


def parse_cpu_time(text):
    days, _, clock = text.rpartition("-")
    fields = [float(part) for part in clock.split(":")]
    seconds = 0.0
    for field in fields:
        seconds = seconds * 60 + field
    return seconds + (int(days) * 86400 if days else 0)


class Sampler(threading.Thread):
    """Samples the resident memory of a process tree until stopped."""

    def __init__(self, root):
        super().__init__(daemon=True)
        self.root, self.peak_kb, self.samples = root, 0, []
        self.halt = threading.Event()

    def run(self):
        start = time.monotonic()
        while not self.halt.is_set():
            rss = tree_rss(self.root)
            self.samples.append((round(time.monotonic() - start, 2), rss))
            self.peak_kb = max(self.peak_kb, rss)
            self.halt.wait(SAMPLE_EVERY)

    def stop(self):
        self.halt.set()
        self.join()


def children_cpu():
    usage = resource.getrusage(resource.RUSAGE_CHILDREN)
    return usage.ru_utime + usage.ru_stime


def sha256_of(path):
    digest = hashlib.sha256()
    with open(path, "rb") as file:
        while chunk := file.read(1 << 22):
            digest.update(chunk)
    return digest.hexdigest()


def check_output(directory, expected):
    """Every expected file is in `directory` (at any depth) with the expected bytes. Returns
    what is wrong, and the files that have the right bytes under another name (SABnzbd's
    deobfuscation renames a lone large file after the job)."""
    found = {path: sha256_of(path) for path in Path(directory).rglob("*") if path.is_file()}
    wrong, renamed = [], []
    for name, digest in expected.items():
        same = [path for path, got in found.items() if got == digest]
        if any(path.name == name for path in same):
            continue
        if same:
            renamed.append(f"{name} as {same[0].name}")
        elif any(path.name == name for path in found):
            wrong.append(f"{name}: wrong bytes")
        else:
            wrong.append(f"{name}: missing")
    return wrong, renamed


def read_expected(path):
    expected = {}
    for line in Path(path).read_text().splitlines():
        digest, name = line.split(None, 1)
        expected[name.strip()] = digest
    return expected


# ---------------------------------------------------------------------------------------------
# fusenet

def fusenet_config(path, work, port, connections, depth=1):
    path.write_text(
        f'work_dir = "{work}"\n\n[[server]]\nhost = "127.0.0.1"\nport = {port}\ntls = false\n'
        f"connections = {connections}\npipeline_depth = {depth}\n")
    path.chmod(0o600)


def run_fusenet(nzb, config, out, extra=(), binary=None):
    """Runs one download; returns wall seconds, CPU seconds, peak RSS and the completed event,
    with when (on this harness's clock, from the start) the download ended and unpacking while
    downloading began: `download_end` is when the `downloading` state was left."""
    cpu_before = children_cpu()
    started = time.monotonic()
    process = subprocess.Popen(
        [str(binary or FUSENET), "download", "--json", "--config", str(config), "-o", str(out),
         *extra, str(nzb)], stdout=subprocess.PIPE, text=True)
    sampler = Sampler(process.pid)
    sampler.start()
    completed = None
    download_end = direct_began = None
    for line in process.stdout:
        event = json.loads(line)
        seen = time.monotonic() - started
        if event.get("event") == "completed":
            completed = event
        elif (event.get("event") == "state" and event.get("from") == "downloading"
              and download_end is None):
            download_end = seen
        elif event.get("event") == "direct_unpack_started":
            direct_began = seen
    process.wait()
    wall = time.monotonic() - started
    sampler.stop()
    cpu = children_cpu() - cpu_before
    if process.returncode != 0 or completed is None:
        raise SystemExit(f"fusenet exited {process.returncode}")
    return {"wall": wall, "cpu": cpu, "peak_rss_mb": sampler.peak_kb / 1024,
            "completed": completed, "rss_samples": sampler.samples,
            "download_end": download_end, "direct_began": direct_began}


# ---------------------------------------------------------------------------------------------
# pipeline: throughput of one connection by depth and round trip

def command_pipeline(args):
    scratch = Path(args.scratch)
    results = []
    for latency in args.latency:
        articles = args.articles
        server = Server(scratch / f"pipeline-{latency}", latency_ms=latency, threads=4,
                        synthetic=[("bench.bin", articles * PART_SIZE)])
        try:
            for round_number in range(args.rounds):
                for depth in args.depth:
                    run_dir = scratch / "pipeline-run"
                    shutil.rmtree(run_dir, ignore_errors=True)
                    run_dir.mkdir(parents=True)
                    config = run_dir / "config.toml"
                    fusenet_config(config, run_dir / "work", server.port, 1, depth)
                    before = server.counters().get("bodies", 0)
                    run = run_fusenet(server.nzb, config, run_dir / "out", ["--download-only"])
                    after = server.counters()
                    download = run["completed"]["timings"]["download"]
                    row = {"latency_ms": latency, "depth": depth, "round": round_number,
                           "seconds": download, "mb_per_s": articles * PART_SIZE / download / 1e6,
                           "bodies": after["bodies"] - before,
                           "cpu": run["cpu"], "load": load_average()[0]}
                    log(json.dumps(row))
                    results.append(row)
                    shutil.rmtree(run_dir, ignore_errors=True)
        finally:
            server.stop()
    write_results(args.results, {"command": "pipeline", "machine": machine(), "runs": results})
    table = ["| RTT (ms) | depth | MB/s median | range | runs |", "|---|---|---|---|---|"]
    for latency in args.latency:
        for depth in args.depth:
            rates = [r["mb_per_s"] for r in results
                     if r["latency_ms"] == latency and r["depth"] == depth]
            table.append(f"| {latency} | {depth} | {statistics.median(rates):.1f} | "
                         f"{min(rates):.1f} to {max(rates):.1f} | {len(rates)} |")
    print("\n".join(table))


# ---------------------------------------------------------------------------------------------
# cpu: CPU seconds per gigabyte at a fixed download rate

def command_cpu(args):
    scratch = Path(args.scratch)
    size = int(args.gigabytes * 1e9) // PART_SIZE * PART_SIZE
    server = Server(scratch / "cpu", synthetic=[("cpu.bin", size)], threads=args.server_threads)
    results = []
    try:
        for round_number in range(args.rounds):
            for connections in args.connections:
                run_dir = scratch / "cpu-run"
                shutil.rmtree(run_dir, ignore_errors=True)
                run_dir.mkdir(parents=True)
                config = run_dir / "config.toml"
                fusenet_config(config, run_dir / "work", server.port, connections)
                extra = ["--download-only"] + (["--rate", args.rate] if args.rate else [])
                run = run_fusenet(server.nzb, config, run_dir / "out", extra, args.binary)
                wall = run["completed"]["timings"]["download"]
                row = {"connections": connections, "round": round_number, "rate": args.rate,
                       "seconds": wall, "mb_per_s": size / wall / 1e6, "cpu": run["cpu"],
                       "cpu_s_per_gb": run["cpu"] / (size / 1e9), "cores": run["cpu"] / run["wall"],
                       "peak_rss_mb": run["peak_rss_mb"], "load": load_average()[0]}
                log(json.dumps(row))
                results.append(row)
                shutil.rmtree(run_dir, ignore_errors=True)
    finally:
        server.stop()
    write_results(args.results, {"command": "cpu", "machine": machine(), "bytes": size,
                                 "runs": results})


# ---------------------------------------------------------------------------------------------
# Building the scenario posts

def random_file(path, size, seed):
    """Incompressible bytes from AES-CTR over zeros: fast and reproducible from the seed."""
    with open(path, "wb") as out:
        producer = subprocess.Popen(
            ["openssl", "enc", "-aes-128-ctr", "-nosalt", "-pass", f"pass:fusenet-{seed}",
             "-pbkdf2", "-in", "/dev/zero"], stdout=subprocess.PIPE)
        left = size
        while left:
            chunk = producer.stdout.read(min(left, 1 << 24))
            out.write(chunk)
            left -= len(chunk)
        producer.kill()
        producer.wait()


WORDS = ("request", "server", "client", "cache", "miss", "hit", "user", "session", "token",
         "error", "warning", "debug", "info", "timeout", "retry", "connect", "closed", "GET",
         "POST", "/api/v1/items", "/static/app.js", "/index.html", "200", "404", "500", "ok",
         "payload", "bytes", "elapsed", "ms", "queue", "worker", "thread", "lock", "commit")


def text_file(path, size, seed):
    """Log-like text that compresses by a few times, as release text and media metadata do."""
    rng = random.Random(seed)
    with open(path, "w") as out:
        written, stamp = 0, 1_700_000_000
        while written < size:
            lines = []
            for _ in range(20_000):
                stamp += rng.randint(0, 3)
                words = " ".join(rng.choices(WORDS, k=rng.randint(4, 14)))
                lines.append(f"{stamp} {rng.randint(1, 64):02d} {words} "
                             f"id={rng.getrandbits(32):08x} n={rng.randint(0, 99999)}\n")
            block = "".join(lines)
            out.write(block)
            written += len(block)
    with open(path, "r+b") as out:
        out.truncate(size)


def build_post(directory, payload_dir, compress, volume, recovery_percent):
    """RAR volumes of `payload_dir` plus PAR2 recovery data, slices aligned to articles."""
    directory.mkdir(parents=True, exist_ok=True)
    method = "-m3" if compress else "-m0"
    subprocess.run([str(RAR), "a", "-ma5", method, f"-v{volume}", "-ep1", "-idq",
                    str(directory / "post.rar"), str(payload_dir) + "/"], check=True)
    volumes = sorted(str(p) for p in directory.glob("post.part*.rar"))
    subprocess.run([str(SAB_PAR2), "c", "-q", f"-s{PART_SIZE}", f"-r{recovery_percent}",
                    str(directory / "post.par2"), *volumes], check=True)


def command_build(args):
    root = Path(args.data)
    payload = root / "payload-stored"
    if "stored" in args.which:
        shutil.rmtree(payload, ignore_errors=True)
        payload.mkdir(parents=True)
        log("writing the stored payload")
        random_file(payload / "feature.mkv", int(9.6e9), 1)
        random_file(payload / "extras.mkv", int(0.4e9), 2)
        (root / "stored.sha256").write_text(
            "".join(f"{sha256_of(p)}  {p.name}\n" for p in sorted(payload.iterdir())))
        shutil.rmtree(root / "post-stored", ignore_errors=True)
        log("packing the stored post")
        build_post(root / "post-stored", payload, False, "500m", 8)
        shutil.rmtree(payload)
    if "compressed" in args.which:
        payload = root / "payload-compressed"
        shutil.rmtree(payload, ignore_errors=True)
        payload.mkdir(parents=True)
        log("writing the compressible payload")
        text_file(payload / "logs.txt", int(args.compressed_gb * 1e9), 3)
        (root / "compressed.sha256").write_text(
            "".join(f"{sha256_of(p)}  {p.name}\n" for p in sorted(payload.iterdir())))
        shutil.rmtree(root / "post-compressed", ignore_errors=True)
        log("packing the compressed post")
        build_post(root / "post-compressed", payload, True, "200m", 8)
        shutil.rmtree(payload)
    log("built", root)


# ---------------------------------------------------------------------------------------------
# Downloaders for the comparison

class Fusenet:
    name = "fusenet"
    binary = None
    extra = ()

    def __init__(self, run_dir, port, connections):
        self.run_dir, self.config = run_dir, run_dir / "fusenet.toml"
        fusenet_config(self.config, run_dir / "work", port, connections)

    def run(self, nzb):
        run = run_fusenet(nzb, self.config, self.run_dir / "out", self.extra, self.binary)
        timings = dict(run["completed"]["timings"])
        timings["direct_unpack"] = run["completed"].get("direct_unpack", False)
        timings["download_end"] = run["download_end"]
        timings["direct_began"] = run["direct_began"]
        timings["after_download"] = (None if run["download_end"] is None
                                     else run["wall"] - run["download_end"])
        return {"wall": run["wall"], "cpu": run["cpu"], "peak_rss_mb": run["peak_rss_mb"],
                "stages": timings, "stage_source": "the --json completed event, and this "
                "harness's clock for download_end (when the downloading state was left)",
                "output": self.run_dir / "out", "rss_samples": run["rss_samples"]}


class FusenetBase(Fusenet):
    """The same downloader built from the commit before direct unpack (`--base-binary`)."""

    name = "fusenet-base"


class FusenetNoDirect(Fusenet):
    """The current build with `--no-direct-unpack`."""

    name = "fusenet-no-direct"
    extra = ("--no-direct-unpack",)


def http_json(url, data=None, auth=None, timeout=30):
    request = urllib.request.Request(url, data=data)
    if auth:
        token = base64.b64encode(f"{auth[0]}:{auth[1]}".encode()).decode()
        request.add_header("Authorization", f"Basic {token}")
    with urllib.request.urlopen(request, timeout=timeout) as response:
        return json.loads(response.read())


def wait_until(what, check, timeout, every=0.5):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            value = check()
            if value:
                return value
        except OSError:
            pass
        time.sleep(every)
    raise SystemExit(f"timed out waiting for {what}")


class Sabnzbd:
    """SABnzbd in the foreground with a fresh config per run: its defaults, one server, and
    folders in the run directory. Driven through its HTTP API."""

    name = "sabnzbd"
    http_port = 18081

    def __init__(self, run_dir, port, connections):
        self.run_dir, self.port, self.connections = run_dir, port, connections
        self.ini = run_dir / "sab/sabnzbd.ini"
        self.ini.parent.mkdir(parents=True, exist_ok=True)

    def api(self, **params):
        params.update(apikey=self.key, output="json")
        url = f"http://127.0.0.1:{self.http_port}/api?" + urllib.parse.urlencode(params)
        return http_json(url)

    def start(self):
        self.process = subprocess.Popen(
            [str(SAB), "-f", str(self.ini), "-s", f"127.0.0.1:{self.http_port}", "-b", "0",
             "--disable-file-log"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        wait_until("the SABnzbd config", lambda: self.ini.exists() and "api_key" in
                   self.ini.read_text(), 60)
        self.key = next(line.split("=", 1)[1].strip() for line in
                        self.ini.read_text().splitlines() if line.startswith("api_key"))
        wait_until("the SABnzbd API", lambda: self.api(mode="version"), 60)

    def configure(self):
        downloads = self.run_dir / "sab-downloads"
        self.api(mode="set_config", section="misc", keyword="download_dir",
                 value=str(downloads / "incomplete"))
        self.api(mode="set_config", section="misc", keyword="complete_dir",
                 value=str(downloads / "complete"))
        self.api(mode="set_config", section="servers", keyword="bench", host="127.0.0.1",
                 port=self.port, connections=self.connections, ssl=0, enable=1)
        self.output = downloads / "complete"

    def stop(self):
        try:
            self.api(mode="shutdown")
        except OSError:
            pass
        try:
            self.process.wait(timeout=60)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait()

    def run(self, nzb):
        self.start()
        self.configure()
        cpu_before = children_cpu()
        idle_cpu = tree_cpu(self.process.pid)
        sampler = Sampler(self.process.pid)
        sampler.start()
        started = time.monotonic()
        added = self.api(mode="addlocalfile", name=str(nzb))
        nzo = added["nzo_ids"][0]

        def finished():
            history = self.api(mode="history", nzo_ids=nzo)["history"]["slots"]
            if history and history[0]["status"] in ("Completed", "Failed"):
                return history[0]
            return None

        slot = wait_until("SABnzbd to finish", finished, 7200, every=0.25)
        wall = time.monotonic() - started
        sampler.stop()
        self.stop()
        cpu = children_cpu() - cpu_before - idle_cpu
        stages = {"download": slot.get("download_time"), "postproc": slot.get("postproc_time"),
                  "stage_log": slot.get("stage_log"), "status": slot["status"],
                  "fail_message": slot.get("fail_message")}
        return {"wall": wall, "cpu": cpu, "peak_rss_mb": sampler.peak_kb / 1024,
                "stages": stages, "stage_source": "the history API (download_time, "
                "postproc_time, stage_log)", "output": self.output,
                "rss_samples": sampler.samples}


class Nzbget:
    """NZBGet in server mode in the foreground with its shipped config template, one server,
    folders in the run directory and rar 7.23's unrar. Driven through JSON-RPC."""

    name = "nzbget"
    control_port = 16789
    auth = ("bench", "bench")

    def __init__(self, run_dir, port, connections):
        self.run_dir, self.port, self.connections = run_dir, port, connections
        self.conf = run_dir / "nzbget.conf"
        main = run_dir / "nzbget"
        main.mkdir(parents=True, exist_ok=True)
        overrides = {
            "MainDir": str(main), "ControlIP": "127.0.0.1", "ControlPort": str(self.control_port),
            "ControlUsername": self.auth[0], "ControlPassword": self.auth[1],
            "Server1.Host": "127.0.0.1", "Server1.Port": str(port),
            "Server1.Encryption": "no", "Server1.Username": "", "Server1.Password": "",
            "Server1.Connections": str(connections), "UnrarCmd": str(UNRAR),
            "OutputMode": "log", "LogFile": str(main / "nzbget.log"),
        }
        lines = []
        for line in NZBGET_TEMPLATE.read_text().splitlines():
            key = line.split("=", 1)[0]
            if "=" in line and not line.startswith("#") and key in overrides:
                line = f"{key}={overrides.pop(key)}"
            lines.append(line)
        lines += [f"{key}={value}" for key, value in overrides.items()]
        self.conf.write_text("\n".join(lines) + "\n")
        self.output = main / "dst"

    def rpc(self, method, *params):
        body = json.dumps({"method": method, "params": list(params)}).encode()
        reply = http_json(f"http://127.0.0.1:{self.control_port}/jsonrpc", body, self.auth)
        return reply["result"]

    def run(self, nzb):
        self.process = subprocess.Popen([str(NZBGET), "-c", str(self.conf), "-s"],
                                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        wait_until("the NZBGet API", lambda: self.rpc("version"), 60)
        cpu_before = children_cpu()
        idle_cpu = tree_cpu(self.process.pid)
        sampler = Sampler(self.process.pid)
        sampler.start()
        started = time.monotonic()
        content = base64.b64encode(Path(nzb).read_bytes()).decode()
        nzb_id = self.rpc("append", Path(nzb).name, content, "", 0, False, False, "", 0,
                          "SCORE", [])

        def finished():
            for item in self.rpc("history", False):
                if item["NZBID"] == nzb_id:
                    return item
            return None

        item = wait_until("NZBGet to finish", finished, 7200, every=0.25)
        wall = time.monotonic() - started
        sampler.stop()
        try:
            self.rpc("shutdown")
        except OSError:
            pass
        self.process.wait(timeout=60)
        cpu = children_cpu() - cpu_before - idle_cpu
        keys = ("Status", "DownloadTimeSec", "PostTotalTimeSec", "ParTimeSec", "RepairTimeSec",
                "UnpackTimeSec", "ParStatus", "UnpackStatus", "Health")
        return {"wall": wall, "cpu": cpu, "peak_rss_mb": sampler.peak_kb / 1024,
                "stages": {key: item.get(key) for key in keys},
                "stage_source": "the history JSON-RPC call", "output": self.output,
                "rss_samples": sampler.samples}


DOWNLOADERS = {"fusenet": Fusenet, "fusenet-base": FusenetBase,
               "fusenet-no-direct": FusenetNoDirect, "sabnzbd": Sabnzbd, "nzbget": Nzbget}

SCENARIOS = {
    "clean": {"post": "post-stored", "expected": "stored.sha256"},
    "missing": {"post": "post-stored", "expected": "stored.sha256", "missing_percent": 5},
    "compressed": {"post": "post-compressed", "expected": "compressed.sha256"},
    "large": {"synthetic": [(f"large.{n:02d}.bin", 5_000_000_000) for n in range(10)]},
}


def command_compare(args):
    data, scratch = Path(args.data), Path(args.scratch)
    FusenetBase.binary = Path(args.base_binary) if args.base_binary else None
    if "fusenet-base" in args.downloader and not args.base_binary:
        raise SystemExit("fusenet-base needs --base-binary")
    results = []
    for scenario_name in args.scenario:
        scenario = SCENARIOS[scenario_name]
        server_dir = scratch / f"server-{scenario_name}"
        if "synthetic" in scenario:
            server = Server(server_dir, synthetic=scenario["synthetic"], threads=args.server_threads,
                            expected=True, slow=args.slow)
            expected = read_expected(server.expected)
        else:
            server = Server(server_dir, dir=data / scenario["post"], threads=args.server_threads,
                            cache=True, missing_percent=scenario.get("missing_percent"),
                            slow=args.slow)
            expected = read_expected(data / scenario["expected"])
        log(scenario_name, "server on port", server.port)
        try:
            order = [name for name in args.downloader]
            for round_number in range(-1 if args.warmup else 0, args.rounds):
                for name in order:
                    if round_number < 0 and name != order[0]:
                        continue
                    run_dir = scratch / "run"
                    shutil.rmtree(run_dir, ignore_errors=True)
                    run_dir.mkdir(parents=True)
                    downloader = DOWNLOADERS[name](run_dir, server.port, args.connections)
                    load = load_average()[0]
                    before = server.counters().get("bodies", 0)
                    log(scenario_name, name, "round", round_number, "load", f"{load:.1f}")
                    result = downloader.run(server.nzb)
                    asked = server.counters().get("bodies", 0) - before
                    wrong, renamed = check_output(result["output"], expected)
                    row = {"scenario": scenario_name, "downloader": name, "round": round_number,
                           "slow_bytes_per_s_per_connection": args.slow,
                           "connections": args.connections,
                           "wall": result["wall"], "cpu": result["cpu"],
                           "peak_rss_mb": result["peak_rss_mb"], "stages": result["stages"],
                           "stage_source": result["stage_source"], "articles_asked": asked,
                           "output_errors": wrong, "renamed": renamed, "load_before": load,
                           "load_after": load_average()[0],
                           "rss_samples": result["rss_samples"][::5]}
                    log(json.dumps({k: v for k, v in row.items() if k != "rss_samples"}))
                    if round_number >= 0:
                        results.append(row)
                    shutil.rmtree(run_dir, ignore_errors=True)
                order = order[1:] + order[:1]
        finally:
            server.stop()
        write_results(args.results, {"command": "compare", "machine": machine(),
                                     "versions": versions(), "connections": args.connections,
                                     "runs": results})
    print(markdown(results))


def markdown(results):
    lines = ["| scenario | downloader | total s (median, range) | download ends s (median, "
             "range) | after the download s (median, range) | CPU s (median) | "
             "peak RSS MB (median, range) | runs | output |", "|---|---|---|---|---|---|---|---|---|"]
    keys = sorted({(r["scenario"], r["downloader"]) for r in results})
    for scenario, name in keys:
        rows = [r for r in results if r["scenario"] == scenario and r["downloader"] == name]
        walls = [r["wall"] for r in rows]
        rss = [r["peak_rss_mb"] for r in rows]
        ok = "ok" if not any(r["output_errors"] for r in rows) else "WRONG"
        ends = [r["stages"].get("download_end") for r in rows
                if isinstance(r["stages"], dict) and r["stages"].get("download_end") is not None]
        after = [r["stages"]["after_download"] for r in rows
                 if isinstance(r["stages"], dict) and r["stages"].get("after_download") is not None]
        end_text = (f"{statistics.median(ends):.1f} ({min(ends):.1f} to {max(ends):.1f})"
                    if ends else "-")
        after_text = (f"{statistics.median(after):.1f} ({min(after):.1f} to {max(after):.1f})"
                      if after else "-")
        lines.append(
            f"| {scenario} | {name} | {statistics.median(walls):.1f} ({min(walls):.1f} to "
            f"{max(walls):.1f}) | {end_text} | {after_text} | "
            f"{statistics.median([r['cpu'] for r in rows]):.0f} | "
            f"{statistics.median(rss):.0f} ({min(rss):.0f} to {max(rss):.0f}) | {len(rows)} | "
            f"{ok} |")
    return "\n".join(lines)


def versions():
    def first_line(cmd):
        try:
            out = subprocess.run(cmd, capture_output=True, text=True, timeout=20)
            return (out.stdout or out.stderr).strip().splitlines()[0]
        except (OSError, IndexError, subprocess.TimeoutExpired):
            return "unknown"
    git = subprocess.run(["git", "-C", str(REPO), "rev-parse", "--short", "HEAD"],
                         capture_output=True, text=True).stdout.strip()
    return {"fusenet": git or os.environ.get("FUSENET_LABEL", "unknown"), "sabnzbd": first_line([str(SAB), "--version"]),
            "sabnzbd_par2": first_line([str(SAB_PAR2), "-V"]),
            "nzbget": first_line([str(NZBGET), "-v"]), "unrar": first_line([str(UNRAR)])}


def machine():
    def sysctl(name):
        return subprocess.run(["sysctl", "-n", name], capture_output=True, text=True).stdout.strip()
    return {"cpu": sysctl("machdep.cpu.brand_string"), "cores": os.cpu_count(),
            "memory_gb": int(sysctl("hw.memsize") or 0) / 2**30, "os": platform.platform()}


def write_results(path, document):
    if not path:
        return
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(document, indent=1, default=str))


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    commands = parser.add_subparsers(dest="command", required=True)

    pipeline = commands.add_parser("pipeline", help="one connection's throughput by depth and RTT")
    pipeline.add_argument("--scratch", required=True)
    pipeline.add_argument("--latency", type=int, nargs="+", default=[0, 20, 100])
    pipeline.add_argument("--depth", type=int, nargs="+", default=[1, 2, 4, 8])
    pipeline.add_argument("--articles", type=int, default=100)
    pipeline.add_argument("--rounds", type=int, default=3)
    pipeline.add_argument("--results")

    cpu = commands.add_parser("cpu", help="CPU seconds per GB at a download rate")
    cpu.add_argument("--scratch", required=True)
    cpu.add_argument("--gigabytes", type=float, default=6)
    cpu.add_argument("--rate", default="115MB/s")
    cpu.add_argument("--connections", type=int, nargs="+", default=[20])
    cpu.add_argument("--rounds", type=int, default=3)
    cpu.add_argument("--server-threads", type=int, default=4)
    cpu.add_argument("--binary", help="the fusenet to run instead of this checkout's build")
    cpu.add_argument("--results")

    build = commands.add_parser("build", help="make the RAR and PAR2 posts of scenarios 1 to 3")
    build.add_argument("--data", required=True)
    build.add_argument("--which", nargs="+", default=["stored", "compressed"])
    build.add_argument("--compressed-gb", type=float, default=4)

    compare = commands.add_parser("compare", help="whole jobs against SABnzbd and NZBGet")
    compare.add_argument("--data", required=True)
    compare.add_argument("--scratch", required=True)
    compare.add_argument("--scenario", nargs="+", default=list(SCENARIOS))
    compare.add_argument("--downloader", nargs="+", default=list(DOWNLOADERS))
    compare.add_argument("--connections", type=int, default=20)
    compare.add_argument("--rounds", type=int, default=3)
    compare.add_argument("--warmup", action="store_true",
                         help="one discarded run first, which also fills the server's cache")
    compare.add_argument("--server-threads", type=int, default=8)
    compare.add_argument("--slow", type=int, help="pace each server session to this many bytes "
                         "per second, so the link carries this times --connections in all")
    compare.add_argument("--base-binary", help="the fusenet that `fusenet-base` runs")
    compare.add_argument("--results")

    args = parser.parse_args()
    if args.command != "build":
        build_binaries()
    {"pipeline": command_pipeline, "cpu": command_cpu, "build": command_build,
     "compare": command_compare}[args.command](args)


if __name__ == "__main__":
    main()
