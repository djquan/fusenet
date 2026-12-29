#!/usr/bin/env python3
"""Benchmarks for fusenet: criterion component benches, pipelining, CPU per gigabyte at line
rate, memory, and whole jobs against SABnzbd and NZBGet.

    python3 -I bench/run.py suite                 # the whole recipe, results to one JSON file
    python3 -I bench/run.py report RESULTS.json   # the Markdown tables of docs/benchmarks.md
    python3 -I bench/run.py diff OLD.json NEW.json

docs/benchmarks.md says what each section measures, what each platform needs, and how the
numbers were read. Every downloader is driven as a black box against the same
`fusenet-testserver` (the `serve` example) on localhost. Nothing here reads their source.
"""

import argparse
import base64
import concurrent.futures
import contextlib
import datetime
import hashlib
import http.client
import itertools
import json
import os
import platform
import random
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
import urllib.request
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
HOME = Path.home()
BENCH_DIR = HOME / "fusenet-bench"

PART_SIZE = 716_800
SAMPLE_EVERY = 0.2
GNU_TIME = Path("/usr/bin/time")
CRITERION_BENCHES = ("decode", "body", "gf", "verify", "repair", "unpack5", "download")
SECTIONS = ("binary", "criterion", "pipeline", "cpu", "memory", "posts", "compare", "overlap",
            "api", "serve-idle")


class RunFailed(Exception):
    """One measured run went wrong; the suite records it and goes on."""


def log(*parts):
    print(time.strftime("%H:%M:%S"), *parts, file=sys.stderr, flush=True)


def now():
    return datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds")


def load_average():
    return os.getloadavg()


# ---------------------------------------------------------------------------------------------
# Tools: one place says where each comes from

# name: (names to look for on PATH, then paths to try)
TOOLS = {
    "sabnzbd": (("sabnzbdplus", "SABnzbd", "sabnzbd"),
                ("/Applications/SABnzbd.app/Contents/MacOS/SABnzbd",)),
    "nzbget": (("nzbget",), ("/opt/homebrew/bin/nzbget", "/usr/local/bin/nzbget")),
    "rar": (("rar",), (HOME / ".local/opt/rar-7.23/rar",)),
    "unrar": (("unrar",), (HOME / ".local/opt/rar-7.23/unrar",)),
    "par2": (("par2",), ("/Applications/SABnzbd.app/Contents/Frameworks/macos/par2/par2",)),
    "openssl": (("openssl",), ()),
}


def tool(name):
    """`$FUSENET_BENCH_<NAME>`, else the first of the tool's names on PATH, else the first
    platform default that exists, else None."""
    override = os.environ.get(f"FUSENET_BENCH_{name.upper()}")
    if override:
        return Path(override) if Path(override).is_file() else None
    names, defaults = TOOLS[name]
    for candidate in names:
        if found := shutil.which(candidate):
            return Path(found)
    return next((Path(path) for path in defaults if Path(path).is_file()), None)


def nzbget_template(nzbget):
    """The config template NZBGet ships, beside its binary: `<prefix>/share/nzbget/nzbget.conf`
    (`/usr` on Linux, the Homebrew prefix or its Cellar on macOS)."""
    override = os.environ.get("FUSENET_BENCH_NZBGET_TEMPLATE")
    if override:
        return Path(override) if Path(override).is_file() else None
    if nzbget is None:
        return None
    for binary in (nzbget, nzbget.resolve()):
        template = binary.parent.parent / "share/nzbget/nzbget.conf"
        if template.is_file():
            return template
    return None


def sab_par2(sab):
    """The par2 SABnzbd runs: the macOS app's own, else the one this harness puts first on
    SABnzbd's PATH."""
    if sab is not None:
        bundled = sab.parent.parent / "Frameworks/macos/par2/par2"
        if bundled.is_file():
            return bundled
    return tool("par2")


def first_line(cmd):
    try:
        out = subprocess.run(cmd, capture_output=True, text=True, timeout=20)
    except (OSError, subprocess.TimeoutExpired):
        return "unknown"
    lines = [line.strip() for line in (out.stdout + out.stderr).splitlines() if line.strip()]
    return lines[0] if lines else "unknown"


VERSION_ARGS = {"sabnzbd": ["--version"], "nzbget": ["-v"], "rar": [], "unrar": [],
                "par2": ["-V"], "openssl": ["version"]}


def tool_version(name, path):
    return first_line([str(path), *VERSION_ARGS[name]]) if path else None


class Kit:
    """Everything the sections run, resolved once."""

    def __init__(self, fusenet, serve, indexer, base=None):
        self.fusenet, self.serve, self.indexer, self.base = fusenet, serve, indexer, base
        self.tools = {name: tool(name) for name in TOOLS}
        self.nzbget_template = nzbget_template(self.tools["nzbget"])
        self.sab_par2 = sab_par2(self.tools["sabnzbd"])


# ---------------------------------------------------------------------------------------------
# Building what is measured

def target_dir(cwd=REPO):
    out = subprocess.run(["cargo", "metadata", "--format-version", "1", "--no-deps"], cwd=cwd,
                         capture_output=True, text=True, check=True).stdout
    return Path(json.loads(out)["target_directory"])


def build_current(criterion):
    """Release binaries of this checkout, rebuilt every time so a stale build is never timed,
    and the criterion benches compiled so their build is not inside the section."""
    log("building fusenet and the test server (release)")
    subprocess.run(["cargo", "build", "--release", "--quiet", "-p", "fusenet-cli",
                    "-p", "fusenet-testserver", "--example", "serve", "--example", "serve-indexer",
                    "--bin", "fusenet"], cwd=REPO, check=True)
    if criterion:
        log("compiling the criterion benches")
        subprocess.run(["cargo", "bench", "--no-run", "--quiet", "--workspace",
                        *[f"--bench={name}" for name in CRITERION_BENCHES]], cwd=REPO, check=True)
    target = target_dir()
    release = target / "release"
    return release / "fusenet", release / "examples/serve", release / "examples/serve-indexer"


def git(*args, cwd=REPO):
    return subprocess.run(["git", *args], cwd=cwd, capture_output=True, text=True,
                          check=True).stdout.strip()


def build_base(rev, scratch):
    """A release `fusenet` of `rev`, built in a temporary worktree and kept as
    `scratch/fusenet-<commit>`, so a second run with the same rev builds nothing."""
    commit = git("rev-parse", "--verify", f"{rev}^{{commit}}")
    binary = scratch / f"fusenet-{commit[:12]}"
    if binary.is_file():
        return binary, commit
    tree = scratch / f"base-worktree-{commit[:12]}"
    if tree.exists():
        subprocess.run(["git", "worktree", "remove", "--force", str(tree)], cwd=REPO)
        shutil.rmtree(tree, ignore_errors=True)
    subprocess.run(["git", "worktree", "prune"], cwd=REPO, check=True)
    log("building fusenet at", rev, f"({commit[:12]}) in", tree)
    subprocess.run(["git", "worktree", "add", "--detach", "--quiet", str(tree), commit],
                   cwd=REPO, check=True)
    try:
        env = dict(os.environ, CARGO_TARGET_DIR=str(scratch / "base-target"))
        subprocess.run(["cargo", "build", "--release", "--quiet", "-p", "fusenet-cli",
                        "--bin", "fusenet"], cwd=tree, env=env, check=True)
        partial = binary.with_suffix(".partial")
        shutil.copy2(scratch / "base-target/release/fusenet", partial)
        os.replace(partial, binary)
    finally:
        subprocess.run(["git", "worktree", "remove", "--force", str(tree)], cwd=REPO)
    return binary, commit


# ---------------------------------------------------------------------------------------------
# Facts about the machine, recorded with every result

def read(path):
    try:
        return Path(path).read_text().strip()
    except OSError:
        return None


def sysctl(name):
    return subprocess.run(["sysctl", "-n", name], capture_output=True, text=True).stdout.strip()


def machine(data):
    facts = {"os": platform.platform(), "kernel": platform.release(),
             "python": platform.python_version(), "logical_cpus": os.cpu_count()}
    if sys.platform == "linux":
        cpuinfo = read("/proc/cpuinfo") or ""
        models = [line.split(":", 1)[1].strip() for line in cpuinfo.splitlines()
                  if line.startswith("model name")]
        cores, physical, core = set(), None, None
        for line in cpuinfo.splitlines() + [""]:
            if line.startswith("physical id"):
                physical = line.split(":", 1)[1].strip()
            elif line.startswith("core id"):
                core = line.split(":", 1)[1].strip()
            elif not line.strip() and core is not None:
                cores.add((physical, core))
                physical = core = None
        meminfo = read("/proc/meminfo") or ""
        total_kb = next((int(line.split()[1]) for line in meminfo.splitlines()
                         if line.startswith("MemTotal:")), 0)
        facts.update(cpu=models[0] if models else "unknown", physical_cores=len(cores),
                     memory_gib=round(total_kb / 2**20, 1), disk=disk(data))
    elif sys.platform == "darwin":
        facts.update(cpu=sysctl("machdep.cpu.brand_string"),
                     physical_cores=int(sysctl("hw.physicalcpu") or 0),
                     performance_cores=int(sysctl("hw.perflevel0.physicalcpu") or 0),
                     efficiency_cores=int(sysctl("hw.perflevel1.physicalcpu") or 0),
                     memory_gib=round(int(sysctl("hw.memsize") or 0) / 2**30, 1))
    return facts


def disk(path):
    """The filesystem and device under `path` (Linux)."""
    out = subprocess.run(["findmnt", "-no", "SOURCE,FSTYPE", "-T", str(path)],
                         capture_output=True, text=True).stdout.split()
    if len(out) != 2:
        return None
    source, fstype = out
    device = Path(source).name
    model = None
    for block in Path("/sys/block").glob("*"):
        if device.startswith(block.name):
            model = read(block / "device/model")
    return {"source": source, "fstype": fstype, "model": model}


def power():
    """What sets the clock speed now: governor, EPP, boost, power profile, and AC."""
    if sys.platform == "linux":
        cpufreq = Path("/sys/devices/system/cpu/cpu0/cpufreq")
        profile = None
        if shutil.which("powerprofilesctl"):
            profile = subprocess.run(["powerprofilesctl", "get"], capture_output=True,
                                     text=True).stdout.strip() or None
        supplies = list(Path("/sys/class/power_supply").glob("*"))
        mains = [p for p in supplies if read(p / "type") == "Mains"]
        batteries = [p for p in supplies if read(p / "type") == "Battery"]
        chargers = [int(read(p / "voltage_max") or 0) * int(read(p / "current_max") or 0) / 1e12
                    for p in supplies if read(p / "type") == "USB" and read(p / "online") == "1"]
        return {"governor": read(cpufreq / "scaling_governor"),
                "epp": read(cpufreq / "energy_performance_preference"),
                "driver": read(cpufreq / "scaling_driver"),
                "amd_pstate": read("/sys/devices/system/cpu/amd_pstate/status"),
                "power_profile": profile, **clocks(),
                "ac": any(read(p / "online") == "1" for p in mains) if mains else None,
                "charger_watts": max(chargers) if chargers else None,
                "battery": [{"capacity": read(p / "capacity"), "status": read(p / "status")}
                            for p in batteries]}
    if sys.platform == "darwin":
        batt = subprocess.run(["pmset", "-g", "batt"], capture_output=True, text=True).stdout
        return {"ac": "AC Power" in batt}
    return {}


def clocks():
    """What caps the clock and can change in the middle of a section without anyone asking:
    the boost switch, the platform profile (which a desktop may lower on low battery) and the
    highest frequency allowed."""
    if sys.platform != "linux":
        return {}
    return {"boost": read("/sys/devices/system/cpu/cpufreq/boost"),
            "platform_profile": read("/sys/firmware/acpi/platform_profile"),
            "scaling_max_freq": read("/sys/devices/system/cpu/cpu0/cpufreq/scaling_max_freq")}


def check_clocks(section):
    """Stops the section if the clocks are not what they were when it started, so no section
    mixes runs at different clock speeds."""
    started = {key: section["context"]["power"].get(key) for key in clocks()}
    if clocks() != started:
        raise RunFailed(f"the clocks changed in the middle of the section: {started} became "
                        f"{clocks()}; rerun it with --only once they are back")


def versions(kit):
    status = git("status", "--porcelain")
    facts = {"fusenet": {"commit": git("rev-parse", "HEAD"),
                         "subject": git("log", "-1", "--format=%s"),
                         "dirty": bool(status), "changed_paths": len(status.splitlines())},
             "rustc": first_line(["rustc", "-V"]),
             "tools": {name: {"path": str(path) if path else None,
                              "version": tool_version(name, path)}
                       for name, path in kit.tools.items()},
             "sabnzbd_par2": {"path": str(kit.sab_par2) if kit.sab_par2 else None,
                              "version": tool_version("par2", kit.sab_par2)},
             "nzbget_template": str(kit.nzbget_template) if kit.nzbget_template else None}
    if kit.base:
        facts["fusenet_base"] = {"commit": kit.base[1], "binary": str(kit.base[0])}
    return facts


def settle(max_load, timeout):
    """Waits until the one-minute load average is under `max_load`, at most `timeout` s."""
    started, first = time.monotonic(), load_average()[0]
    if first >= max_load:
        log(f"waiting for the load average ({first:.2f}) to fall under {max_load}")
    while load_average()[0] >= max_load and time.monotonic() - started < timeout:
        time.sleep(5)
    last = load_average()
    if last[0] >= max_load:
        log(f"load still {last[0]:.2f} after {timeout} s; going on, and recording it")
    return {"load_when_asked": first, "waited_s": round(time.monotonic() - started, 1),
            "load": last, "settled": last[0] < max_load, "max_load": max_load}


# ---------------------------------------------------------------------------------------------
# Results: one JSON file, written after every run

class Results:
    """Every section writes into one file as it goes, so a crash keeps what finished. Running
    a section again into the same file replaces that section and keeps the others."""

    def __init__(self, path):
        self.path = Path(path)
        if self.path.exists():
            self.doc = json.loads(self.path.read_text())
        else:
            self.doc = {"format": 1, "sections": {}, "invocations": []}

    def start(self, name, params, context):
        section = {"status": "running", "started": now(), "params": params,
                   "context": context, "runs": []}
        self.doc["sections"][name] = section
        self.save()
        return section

    def finish(self, section, status, reason=None):
        section.update(status=status, finished=now(), load_end=load_average())
        if reason:
            section["reason"] = reason
        self.save()

    def save(self):
        self.path.parent.mkdir(parents=True, exist_ok=True)
        partial = self.path.with_suffix(".partial")
        partial.write_text(json.dumps(self.doc, indent=1, default=str))
        os.replace(partial, self.path)


# ---------------------------------------------------------------------------------------------
# The test server

class Server:
    """The `serve` example in the background, with its NZB and its counters."""

    def __init__(self, serve, scratch, *, dir=None, synthetic=(), latency_ms=None, threads=8,
                 cache=False, missing_percent=None, expected=False, slow=None):
        scratch.mkdir(parents=True, exist_ok=True)
        self.nzb = scratch / "post.nzb"
        self.stats = scratch / "server-stats"
        self.expected = scratch / "expected.sha256" if expected else None
        cmd = [str(serve), "--nzb", str(self.nzb), "--part-size", str(PART_SIZE),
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
        try:
            line = self.process.stdout.readline().strip()
            if not line.startswith("listening "):
                raise RunFailed(f"serve did not start: {line!r}")
            self.port = int(line.rsplit(":", 1)[1])
        except BaseException:
            self.stop()
            raise

    def counters(self):
        time.sleep(0.25)
        values = {}
        for line in self.stats.read_text().splitlines():
            if "=" in line and not line.startswith("body "):
                key, value = line.split("=", 1)
                values[key] = int(value)
        return values

    def stop(self):
        with self.process:
            self.process.terminate()


# ---------------------------------------------------------------------------------------------
# Measuring a process tree

if sys.platform == "linux":
    PAGE_KB = os.sysconf("SC_PAGE_SIZE") // 1024
    TICKS = os.sysconf("SC_CLK_TCK")

    def tree_usage(root):
        """Resident KB of `root` and every process below it, and their CPU seconds so far
        (with what their reaped children used), from /proc."""
        rss, cpu, stack = 0, 0.0, [root]
        while stack:
            pid = stack.pop()
            try:
                with open(f"/proc/{pid}/stat") as file:
                    fields = file.read().rpartition(")")[2].split()
                tasks = os.listdir(f"/proc/{pid}/task")
            except OSError:
                continue
            cpu += sum(int(value) for value in fields[11:15]) / TICKS
            rss += int(fields[21]) * PAGE_KB
            for task in tasks:
                try:
                    with open(f"/proc/{pid}/task/{task}/children") as file:
                        stack.extend(int(child) for child in file.read().split())
                except OSError:
                    pass
        return rss, cpu
else:
    def tree_usage(root):
        """Resident KB of `root` and every live process below it, and their CPU seconds."""
        out = subprocess.run(["ps", "-A", "-o", "pid=,ppid=,rss=,time="], capture_output=True,
                             text=True).stdout
        children, usage = {}, {}
        for line in out.splitlines():
            pid, ppid, rss, spent = line.split()
            children.setdefault(int(ppid), []).append(int(pid))
            usage[int(pid)] = (int(rss), parse_cpu_time(spent))
        rss, cpu, stack = 0, 0.0, [root]
        while stack:
            pid = stack.pop()
            if pid in usage:
                rss += usage[pid][0]
                cpu += usage[pid][1]
            stack.extend(children.get(pid, []))
        return rss, cpu

    def parse_cpu_time(text):
        days, _, clock = text.rpartition("-")
        seconds = 0.0
        for field in clock.split(":"):
            seconds = seconds * 60 + float(field)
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
            rss = tree_usage(self.root)[0]
            self.samples.append((round(time.monotonic() - start, 2), rss))
            self.peak_kb = max(self.peak_kb, rss)
            self.halt.wait(SAMPLE_EVERY)

    def stop(self):
        self.halt.set()
        self.join()


def ended(process):
    """None while `process` runs, else how it ended; it is not reaped, so `reap` still gets
    its usage."""
    info = os.waitid(os.P_PID, process.pid, os.WEXITED | os.WNOHANG | os.WNOWAIT)
    if info is None:
        return None
    if info.si_code == os.CLD_EXITED:
        return f"exited {info.si_status}"
    return f"killed by signal {info.si_status}"


def reap(process, timeout=None):
    """Waits for `process` (killing it after `timeout` s) and returns the CPU seconds it and
    the children it reaped used, and the peak resident MB of the largest of them, from
    wait4, where sampling can miss a peak between samples. On Linux that peak is at least this
    harness's own (see `peak_probe`)."""
    deadline = None if timeout is None else time.monotonic() + timeout
    while True:
        pid, status, usage = os.wait4(process.pid, 0 if deadline is None else os.WNOHANG)
        if pid:
            break
        if time.monotonic() > deadline:
            process.kill()
            deadline = None
        else:
            time.sleep(0.05)
    process.returncode = os.waitstatus_to_exitcode(status)
    peak_mb = usage.ru_maxrss / (1024 if sys.platform == "linux" else 1024 * 1024)
    return usage.ru_utime + usage.ru_stime, peak_mb


def tail_of(file, size=600):
    file.seek(0)
    return file.read().decode(errors="replace")[-size:].strip()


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
    paths = [path for path in Path(directory).rglob("*") if path.is_file()]
    with concurrent.futures.ThreadPoolExecutor(8) as pool:
        found = dict(zip(paths, pool.map(sha256_of, paths)))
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


def fresh(directory):
    shutil.rmtree(directory, ignore_errors=True)
    directory.mkdir(parents=True)
    return directory


# ---------------------------------------------------------------------------------------------
# fusenet

def fusenet_config(path, work, port, connections, depth=1):
    path.write_text(
        f'work_dir = "{work}"\n\n[[server]]\nhost = "127.0.0.1"\nport = {port}\ntls = false\n'
        f"connections = {connections}\npipeline_depth = {depth}\n")
    path.chmod(0o600)


def peak_probe():
    """A command prefix that reports the peak RSS of the program it runs, in KB, to a file,
    and that file; or (None, None) off Linux.

    On Linux a child of this harness starts as a copy of it, and the kernel keeps the larger of
    that copy's high-water mark and the new program's across exec, so `wait4` would report
    at least this harness's own peak (114 MB by the large post). GNU time forks the program
    from its own small image and reads its `wait4`."""
    if sys.platform != "linux":
        return None, None
    if not GNU_TIME.is_file():
        raise RunFailed(f"no {GNU_TIME}: install GNU time to measure fusenet's peak RSS")
    report = tempfile.NamedTemporaryFile(prefix="fusenet-peak-", suffix=".txt")
    return [str(GNU_TIME), "-f", "%M", "-o", report.name], report


def probed_peak_mb(report):
    report.seek(0)
    return int(report.read().split()[-1]) / 1024


def run_fusenet(binary, nzb, config, out, extra=()):
    """Runs one download; returns wall seconds, CPU seconds, peak RSS and the completed event,
    with when (on this harness's clock, from the start) the download ended and unpacking while
    downloading began: `download_end` is when the `downloading` state was left."""
    started = time.monotonic()
    stderr = tempfile.TemporaryFile()
    probe, report = peak_probe()
    process = subprocess.Popen(
        [*(probe or []), str(binary), "download", "--json", "--config", str(config),
         "-o", str(out), *extra, str(nzb)], stdout=subprocess.PIPE, stderr=stderr, text=True)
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
    cpu, peak_mb = reap(process)
    wall = time.monotonic() - started
    sampler.stop()
    if process.returncode != 0 or completed is None:
        raise RunFailed(f"fusenet exited {process.returncode}: {tail_of(stderr)}")
    if report:
        peak_mb = probed_peak_mb(report)
    return {"wall": wall, "cpu": cpu, "peak_rss_mb": peak_mb,
            "sampled_peak_rss_mb": sampler.peak_kb / 1024,
            "completed": completed, "rss_samples": sampler.samples,
            "download_end": download_end, "direct_began": direct_began}


def fusenet_counts(completed):
    """What the completed event says went wrong or was repaired."""
    servers = completed.get("servers") or []
    return {"missing_files": len(completed.get("missing") or []),
            "damaged_files": completed.get("damaged_files"),
            "repair": completed.get("repair"),
            "articles_fetched": sum(s.get("articles_fetched", 0) for s in servers),
            "articles_missing": sum(s.get("articles_missing", 0) for s in servers),
            "retries": sum(s.get("retries", 0) for s in servers),
            "buffers_allocated": completed.get("buffers_allocated"),
            "exit_code": completed.get("exit_code")}


# ---------------------------------------------------------------------------------------------
# Section: criterion component benches

def section_criterion(args, kit, results, section):
    """`cargo bench` of the workspace's [[bench]] targets; each benchmark's median and its
    confidence interval come from criterion's own estimates."""
    started = time.time()
    output = Path(args.scratch) / "criterion.log"
    section["log"] = str(output)
    with open(output, "w") as file:
        done = subprocess.run(["cargo", "bench", "--quiet", "--workspace",
                               *[f"--bench={name}" for name in CRITERION_BENCHES]],
                              cwd=REPO, stdout=file, stderr=subprocess.STDOUT)
    for estimates in sorted((target_dir() / "criterion").rglob("new/estimates.json")):
        if estimates.stat().st_mtime < started:
            continue
        meta = json.loads((estimates.parent / "benchmark.json").read_text())
        median = json.loads(estimates.read_text())["median"]
        throughput = meta.get("throughput") or {}
        section["runs"].append({
            "id": meta["full_id"], "median_ns": median["point_estimate"],
            "ci_low_ns": median["confidence_interval"]["lower_bound"],
            "ci_high_ns": median["confidence_interval"]["upper_bound"],
            "confidence": median["confidence_interval"]["confidence_level"],
            "throughput": throughput})
    results.save()
    if done.returncode != 0:
        raise RunFailed(f"cargo bench exited {done.returncode}; see {output}")


# ---------------------------------------------------------------------------------------------
# Section: one connection's throughput by depth and round trip

def section_pipeline(args, kit, results, section):
    scratch = Path(args.scratch)
    for latency in args.latency:
        server = Server(kit.serve, scratch / f"pipeline-{latency}", latency_ms=latency, threads=4,
                        synthetic=[("bench.bin", args.articles * PART_SIZE)])
        try:
            for round_number in range(args.rounds):
                for depth in args.depth:
                    run_dir = fresh(scratch / "pipeline-run")
                    config = run_dir / "config.toml"
                    fusenet_config(config, run_dir / "work", server.port, 1, depth)
                    before = server.counters().get("bodies", 0)
                    check_clocks(section)
                    started, load = now(), load_average()[0]
                    run = run_fusenet(kit.fusenet, server.nzb, config, run_dir / "out",
                                      ["--download-only"])
                    download = run["completed"]["timings"]["download"]
                    row = {"latency_ms": latency, "depth": depth, "round": round_number,
                           "started": started,
                           "seconds": download,
                           "mb_per_s": args.articles * PART_SIZE / download / 1e6,
                           "bodies": server.counters()["bodies"] - before,
                           "articles": args.articles, "cpu": run["cpu"], "load": load,
                           **fusenet_counts(run["completed"])}
                    log(json.dumps(row))
                    section["runs"].append(row)
                    results.save()
                    shutil.rmtree(run_dir, ignore_errors=True)
        finally:
            server.stop()


# ---------------------------------------------------------------------------------------------
# Sections: CPU seconds per gigabyte at a download rate, and memory without one

def fusenet_binaries(kit):
    return [("fusenet", kit.fusenet)] + ([("fusenet-base", kit.base[0])] if kit.base else [])


def download_only(args, kit, results, section, *, name, gigabytes, connections, rate,
                  binaries):
    """Synthetic downloads with `--download-only`: every binary at every connection count,
    interleaved within each round."""
    scratch = Path(args.scratch)
    size = int(gigabytes * 1e9) // PART_SIZE * PART_SIZE
    server = Server(kit.serve, scratch / name, synthetic=[(f"{name}.bin", size)],
                    threads=args.server_threads, expected=True)
    expected = read_expected(server.expected)
    try:
        for round_number in range(args.rounds):
            for count in connections:
                for label, binary in binaries:
                    run_dir = fresh(scratch / f"{name}-run")
                    config = run_dir / "config.toml"
                    fusenet_config(config, run_dir / "work", server.port, count)
                    extra = ["--download-only"] + (["--rate", rate] if rate else [])
                    check_clocks(section)
                    started, load = now(), load_average()[0]
                    before = server.counters().get("bodies", 0)
                    run = run_fusenet(binary, server.nzb, config, run_dir / "out", extra)
                    wrong, _ = check_output(run_dir / "out", expected)
                    wall = run["completed"]["timings"]["download"]
                    samples = run["rss_samples"]
                    late = [kb for at, kb in samples if at >= run["wall"] / 2]
                    row = {"binary": label, "gigabytes": gigabytes, "connections": count,
                           "started": started,
                           "round": round_number, "rate": rate, "seconds": wall,
                           "mb_per_s": size / wall / 1e6, "cpu": run["cpu"],
                           "cpu_s_per_gb": run["cpu"] / (size / 1e9),
                           "cores": run["cpu"] / run["wall"],
                           "peak_rss_mb": run["peak_rss_mb"],
                           "second_half_rss_mb": statistics.median(late) / 1024 if late else None,
                           "bodies": server.counters()["bodies"] - before,
                           "output_errors": wrong, "load": load,
                           **fusenet_counts(run["completed"]),
                           "rss_samples": samples[::5]}
                    log(json.dumps({k: v for k, v in row.items() if k != "rss_samples"}))
                    section["runs"].append(row)
                    results.save()
                    shutil.rmtree(run_dir, ignore_errors=True)
    finally:
        server.stop()


def section_cpu(args, kit, results, section):
    download_only(args, kit, results, section, name="cpu", gigabytes=args.cpu_gigabytes,
                  connections=args.cpu_connections, rate=args.rate,
                  binaries=fusenet_binaries(kit))


def section_memory(args, kit, results, section):
    for gigabytes in args.memory_gigabytes:
        download_only(args, kit, results, section, name=f"memory-{gigabytes:g}",
                      gigabytes=gigabytes, connections=[args.memory_connections], rate=None,
                      binaries=[("fusenet", kit.fusenet)])


# ---------------------------------------------------------------------------------------------
# Section: the RAR and PAR2 posts of the comparison, built when absent or out of date

def random_file(openssl, path, size, seed):
    """Incompressible bytes from AES-CTR over zeros: fast and reproducible from the seed."""
    with open(path, "wb") as out:
        producer = subprocess.Popen(
            [str(openssl), "enc", "-aes-128-ctr", "-nosalt", "-pass", f"pass:fusenet-{seed}",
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


# name: the payload's files (name, bytes, kind, seed), and how it is packed
# Keep the recipes in JSON types so the next run can match the saved manifest.
POSTS = {
    "stored": {"files": [["feature.mkv", 9_600_000_000, "random", 1],
                         ["extras.mkv", 400_000_000, "random", 2]],
               "rar": ["-ma5", "-m0", "-v500m"], "recovery_percent": 8},
    "compressed": {"files": [["logs.txt", 4_000_000_000, "text", 3]],
                   "rar": ["-ma5", "-m3", "-v200m"], "recovery_percent": 8},
}


def post_recipe(name, kit):
    """What a post is made from; a post whose manifest entry differs is built again."""
    return {**POSTS[name], "part_size": PART_SIZE,
            "rar_version": tool_version("rar", kit.tools["rar"]),
            "par2_version": tool_version("par2", kit.tools["par2"])}


def section_posts(args, kit, results, section):
    root = Path(args.data)
    root.mkdir(parents=True, exist_ok=True)
    manifest_path = root / "manifest.json"
    manifest = json.loads(manifest_path.read_text()) if manifest_path.exists() else {}
    for name in POSTS:
        recipe = post_recipe(name, kit)
        if (manifest.get(name) == recipe and (root / f"{name}.sha256").is_file()
                and (root / f"post-{name}/post.par2").is_file()):
            section["runs"].append({"post": name, "built": False})
            continue
        missing = [tool_name for tool_name in ("rar", "par2", "openssl")
                   if kit.tools[tool_name] is None]
        if missing:
            raise RunFailed(f"the {name} post needs {', '.join(missing)}")
        manifest.pop(name, None)
        manifest_path.write_text(json.dumps(manifest, indent=1))
        started = time.monotonic()
        payload = fresh(root / f"payload-{name}")
        log("writing the", name, "payload")
        for file_name, size, kind, seed in recipe["files"]:
            if kind == "random":
                random_file(kit.tools["openssl"], payload / file_name, size, seed)
            else:
                text_file(payload / file_name, size, seed)
        (root / f"{name}.sha256").write_text(
            "".join(f"{sha256_of(p)}  {p.name}\n" for p in sorted(payload.iterdir())))
        post = fresh(root / f"post-{name}")
        log("packing the", name, "post")
        subprocess.run([str(kit.tools["rar"]), "a", *recipe["rar"], "-ep1", "-idq",
                        str(post / "post.rar"), str(payload) + "/"], check=True)
        volumes = sorted(str(p) for p in post.glob("post.part*.rar"))
        subprocess.run([str(kit.tools["par2"]), "c", "-q", f"-s{PART_SIZE}",
                        f"-r{recipe['recovery_percent']}", str(post / "post.par2"), *volumes],
                       check=True)
        shutil.rmtree(payload)
        manifest[name] = recipe
        manifest_path.write_text(json.dumps(manifest, indent=1))
        section["runs"].append({"post": name, "built": True,
                                "seconds": time.monotonic() - started})
        results.save()
    section["manifest"] = manifest


# ---------------------------------------------------------------------------------------------
# Downloaders for the comparison

class Fusenet:
    name = "fusenet"
    extra = ()

    @staticmethod
    def missing(kit):
        return None

    def __init__(self, kit, run_dir, port, connections):
        self.binary = self.pick(kit)
        self.run_dir, self.config = run_dir, run_dir / "fusenet.toml"
        fusenet_config(self.config, run_dir / "work", port, connections)

    @staticmethod
    def pick(kit):
        return kit.fusenet

    def run(self, nzb):
        run = run_fusenet(self.binary, nzb, self.config, self.run_dir / "out", self.extra)
        timings = dict(run["completed"]["timings"])
        timings["direct_unpack"] = run["completed"].get("direct_unpack", False)
        timings["download_end"] = run["download_end"]
        timings["direct_began"] = run["direct_began"]
        timings["after_download"] = (None if run["download_end"] is None
                                     else run["wall"] - run["download_end"])
        return {"wall": run["wall"], "cpu": run["cpu"], "peak_rss_mb": run["peak_rss_mb"],
                "stages": timings, "stage_source": "the --json completed event, and this "
                "harness's clock for download_end (when the downloading state was left)",
                "counts": fusenet_counts(run["completed"]), "failed": None,
                "output": self.run_dir / "out", "rss_samples": run["rss_samples"]}


class FusenetBase(Fusenet):
    """The same downloader built from `--base-rev` (or `--base-binary`)."""

    name = "fusenet-base"

    @staticmethod
    def missing(kit):
        return None if kit.base else "no --base-rev or --base-binary given"

    @staticmethod
    def pick(kit):
        return kit.base[0]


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


def wait_until(what, check, timeout, process, stderr, every=0.5):
    """Polls `check` until it returns something, failing at once if `process` has died."""
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if how := ended(process):
            raise RunFailed(f"{how} while waiting for {what}: {tail_of(stderr)}")
        try:
            value = check()
            if value:
                return value
        except OSError:
            pass
        time.sleep(every)
    raise RunFailed(f"timed out waiting for {what}")


# How often SABnzbd, NZBGet and fusenet serve are asked whether the job has finished. A run's wall time
# ends at the first answer that says so, up to this much after the job ended.
HISTORY_POLL_EVERY = 0.25

# The settings recorded with each SABnzbd run, so the tuning shows in the results.
SAB_SETTINGS = ("cache_limit", "direct_unpack", "direct_unpack_threads", "receive_threads",
                "par_option", "pipelining_requests", "enable_unrar", "ignore_samples")


class Sabnzbd:
    """SABnzbd in the foreground with a fresh config per run: its defaults, one server,
    folders in the run directory, and Direct Unpack on as SABnzbd turns it on itself after its
    first job on a fast disk. Driven through its HTTP API. On Linux it finds par2 and unrar on
    PATH, so the resolved par2's folder goes first on it."""

    name = "sabnzbd"
    http_port = 18081

    @staticmethod
    def missing(kit):
        needs = {"sabnzbd": kit.tools["sabnzbd"], "par2": kit.sab_par2,
                 "unrar": kit.tools["unrar"]}
        absent = [name for name, path in needs.items() if path is None]
        return f"not found: {', '.join(absent)}" if absent else None

    def __init__(self, kit, run_dir, port, connections):
        self.kit, self.run_dir, self.port, self.connections = kit, run_dir, port, connections
        self.ini = run_dir / "sab/sabnzbd.ini"
        self.ini.parent.mkdir(parents=True, exist_ok=True)

    def api(self, **params):
        params.update(apikey=self.key, output="json")
        url = f"http://127.0.0.1:{self.http_port}/api?" + urllib.parse.urlencode(params)
        return http_json(url)

    def start(self):
        path = os.pathsep.join([str(self.kit.sab_par2.parent), str(self.kit.tools["unrar"].parent),
                                os.environ.get("PATH", "")])
        self.stderr = tempfile.TemporaryFile()
        self.process = subprocess.Popen(
            [str(self.kit.tools["sabnzbd"]), "-f", str(self.ini), "-s",
             f"127.0.0.1:{self.http_port}", "-b", "0", "--disable-file-log"],
            stdout=self.stderr, stderr=subprocess.STDOUT, env=dict(os.environ, PATH=path))
        wait_until("the SABnzbd config", lambda: self.ini.exists() and "api_key" in
                   self.ini.read_text(), 60, self.process, self.stderr)
        self.key = next(line.split("=", 1)[1].strip() for line in
                        self.ini.read_text().splitlines() if line.startswith("api_key"))
        wait_until("the SABnzbd API", lambda: self.api(mode="version"), 60, self.process,
                   self.stderr)

    def configure(self):
        downloads = self.run_dir / "sab-downloads"
        for keyword, value in (("download_dir", downloads / "incomplete"),
                               ("complete_dir", downloads / "complete"),
                               ("direct_unpack", 1), ("direct_unpack_tested", 1)):
            self.api(mode="set_config", section="misc", keyword=keyword, value=str(value))
        self.api(mode="set_config", section="servers", keyword="bench", host="127.0.0.1",
                 port=self.port, connections=self.connections, ssl=0, enable=1)
        self.output = downloads / "complete"
        misc = self.api(mode="get_config", section="misc")["config"]["misc"]
        self.settings = {key: misc.get(key) for key in SAB_SETTINGS}

    def stop(self):
        """Asks SABnzbd to shut down and returns the CPU seconds it and its reaped children
        used in all."""
        try:
            self.api(mode="shutdown")
        except (OSError, http.client.HTTPException):
            pass
        return reap(self.process, timeout=60)[0]

    def run(self, nzb):
        self.start()
        sampler = None
        try:
            self.configure()
            idle_cpu = tree_usage(self.process.pid)[1]
            sampler = Sampler(self.process.pid)
            sampler.start()
            started = time.monotonic()
            nzo = self.api(mode="addlocalfile", name=str(nzb))["nzo_ids"][0]

            def finished():
                history = self.api(mode="history", nzo_ids=nzo)["history"]["slots"]
                if history and history[0]["status"] in ("Completed", "Failed"):
                    return history[0]
                return None

            slot = wait_until("SABnzbd to finish", finished, 7200, self.process, self.stderr,
                              every=HISTORY_POLL_EVERY)
            wall = time.monotonic() - started
        finally:
            if sampler:
                sampler.stop()
            total_cpu = self.stop()
        cpu = total_cpu - idle_cpu
        stages = {"download": slot.get("download_time"), "postproc": slot.get("postproc_time"),
                  "stage_log": slot.get("stage_log"), "status": slot["status"],
                  "fail_message": slot.get("fail_message")}
        return {"wall": wall, "cpu": cpu, "peak_rss_mb": sampler.peak_kb / 1024,
                "stages": stages, "stage_source": "the history API (download_time, "
                "postproc_time, stage_log)", "settings": self.settings,
                "failed": slot.get("fail_message") or (None if slot["status"] == "Completed"
                                                       else slot["status"]),
                "output": self.output, "rss_samples": sampler.samples}


# The settings recorded with each NZBGet run.
NZBGET_SETTINGS = ("ArticleCache", "DirectWrite", "WriteBuffer", "DirectUnpack", "ParCheck",
                   "ParRepair", "ParQuick", "ParScan", "ParBuffer", "ParThreads", "UnrarCmd")


class Nzbget:
    """NZBGet in server mode in the foreground with its shipped config template, one server,
    folders in the run directory and the resolved unrar. Driven through JSON-RPC."""

    name = "nzbget"
    control_port = 16789
    auth = ("bench", "bench")

    @staticmethod
    def missing(kit):
        needs = {"nzbget": kit.tools["nzbget"], "its nzbget.conf template": kit.nzbget_template,
                 "unrar": kit.tools["unrar"]}
        absent = [name for name, path in needs.items() if path is None]
        return f"not found: {', '.join(absent)}" if absent else None

    def __init__(self, kit, run_dir, port, connections, extra=None):
        self.kit, self.run_dir = kit, run_dir
        self.conf = run_dir / "nzbget.conf"
        main = run_dir / "nzbget"
        main.mkdir(parents=True, exist_ok=True)
        overrides = {
            "MainDir": str(main), "ControlIP": "127.0.0.1", "ControlPort": str(self.control_port),
            "ControlUsername": self.auth[0], "ControlPassword": self.auth[1],
            "Server1.Host": "127.0.0.1", "Server1.Port": str(port),
            "Server1.Encryption": "no", "Server1.Username": "", "Server1.Password": "",
            "Server1.Connections": str(connections), "UnrarCmd": str(kit.tools["unrar"]),
            "OutputMode": "log", "LogFile": str(main / "nzbget.log"),
            "DestDir": str(main / "dst"), **(extra or {}),
        }
        lines, values = [], {}
        for line in kit.nzbget_template.read_text().splitlines():
            key = line.split("=", 1)[0]
            if "=" in line and not line.startswith("#"):
                if key in overrides:
                    line = f"{key}={overrides.pop(key)}"
                values[key] = line.split("=", 1)[1]
            lines.append(line)
        lines += [f"{key}={value}" for key, value in overrides.items()]
        self.conf.write_text("\n".join(lines) + "\n")
        self.settings = {key: values.get(key) for key in NZBGET_SETTINGS}
        self.output = main / "dst"

    def rpc(self, method, *params):
        body = json.dumps({"method": method, "params": list(params)}).encode()
        reply = http_json(f"http://127.0.0.1:{self.control_port}/jsonrpc", body, self.auth)
        return reply["result"]

    def start(self):
        self.stderr = tempfile.TemporaryFile()
        self.process = subprocess.Popen([str(self.kit.tools["nzbget"]), "-c", str(self.conf),
                                         "-s"], stdout=self.stderr, stderr=subprocess.STDOUT,
                                        env=dict(os.environ, LIBC_FATAL_STDERR_="1"))
        wait_until("the NZBGet API", lambda: self.rpc("version"), 60, self.process, self.stderr)

    def stop(self):
        """Asks NZBGet to shut down and returns the CPU seconds it and its reaped children used
        in all."""
        try:
            self.rpc("shutdown")
        except (OSError, http.client.HTTPException):
            pass
        return reap(self.process, timeout=60)[0]

    def run(self, nzb):
        self.start()
        sampler = None
        try:
            idle_cpu = tree_usage(self.process.pid)[1]
            sampler = Sampler(self.process.pid)
            sampler.start()
            started = time.monotonic()
            content = base64.b64encode(Path(nzb).read_bytes()).decode()
            nzb_id = self.rpc("append", Path(nzb).name, content, "", 0, False, False, "", 0,
                              "SCORE", [])
            if nzb_id <= 0:
                raise RunFailed(f"NZBGet refused the NZB ({nzb_id})")

            def finished():
                for item in self.rpc("history", False):
                    if item["NZBID"] == nzb_id:
                        return item
                return None

            item = wait_until("NZBGet to finish", finished, 7200, self.process, self.stderr,
                              every=HISTORY_POLL_EVERY)
            wall = time.monotonic() - started
        finally:
            if sampler:
                sampler.stop()
            total_cpu = self.stop()
        cpu = total_cpu - idle_cpu
        keys = ("Status", "DownloadTimeSec", "PostTotalTimeSec", "ParTimeSec", "RepairTimeSec",
                "UnpackTimeSec", "ParStatus", "UnpackStatus", "Health", "FailedArticles",
                "SuccessArticles")
        status = item.get("Status", "")
        return {"wall": wall, "cpu": cpu, "peak_rss_mb": sampler.peak_kb / 1024,
                "stages": {key: item.get(key) for key in keys},
                "stage_source": "the history JSON-RPC call", "settings": self.settings,
                "failed": None if status.startswith("SUCCESS") else status,
                "output": self.output, "rss_samples": sampler.samples}


# The full key every `fusenet serve` of the bench is given; the servers listen on loopback only.
SERVE_KEY = "be4c4be4c4be4c4be4c4be4c4be4c4be"


def package_env():
    """The glibc malloc settings the packages give `fusenet serve`, which every server the bench
    starts runs with: the `MALLOC_*` variables of the systemd unit and the Dockerfile, which
    must agree, or the bench would measure a server that no package runs."""
    def found(name, pattern):
        return dict(re.findall(pattern, (REPO / name).read_text(), re.M))
    sources = {
        "packaging/systemd/fusenet.service": found("packaging/systemd/fusenet.service",
                                                   r"^Environment=(MALLOC_\w+)=(\S+)$"),
        "Dockerfile": found("Dockerfile", r"^ENV (MALLOC_\w+)=(\S+)$"),
    }
    first = next(iter(sources.values()))
    if not first or any(env != first for env in sources.values()):
        raise RunFailed(f"the packages disagree on the malloc settings: {sources}")
    return first


def child_of(pid):
    """The one child process of `pid` (the program GNU time runs), or None."""
    for task in os.listdir(f"/proc/{pid}/task"):
        children = read(f"/proc/{pid}/task/{task}/children")
        if children:
            return int(children.split()[0])
    return None


def proc_status_kb(pid, field):
    """`VmRSS`, `VmHWM` and the like of /proc/<pid>/status, in KB."""
    for line in (read(f"/proc/{pid}/status") or "").splitlines():
        if line.startswith(field + ":"):
            return int(line.split()[1])
    return None


def reset_peak(pid):
    """Sets the process's VmHWM back to its VmRSS (Linux, `clear_refs` 5), so the next read of
    VmHWM is the peak since now."""
    Path(f"/proc/{pid}/clear_refs").write_text("5")


class Serve:
    """`fusenet serve` with a fresh data folder: a config file with the bench's full key, a
    `[downloads]` folder pair, an optional news server, `local_roots` and `[[indexer]]`s. It runs
    under GNU time, as `fusenet download` does in `run_fusenet`, so its peak RSS is exact."""

    def __init__(self, binary, home, port, *, news_port=None, connections=20, local_roots=(),
                 indexers=()):
        self.binary, self.home, self.port = binary, fresh(home), port
        self.url = f"http://127.0.0.1:{port}"
        self.home.chmod(0o700)
        self.complete = home / "complete"
        lines = [f'work_dir = "{home / "work"}"', "", "[web]", f'listen = "127.0.0.1:{port}"',
                 f'api_key = "{SERVE_KEY}"', "", "[downloads]",
                 f'complete_dir = "{self.complete}"']
        if local_roots:
            lines.append("local_roots = [" + ", ".join(f'"{root}"' for root in local_roots) + "]")
        if news_port:
            lines += ["", "[[server]]", 'host = "127.0.0.1"', f"port = {news_port}", "tls = false",
                      f"connections = {connections}", "pipeline_depth = 1"]
        for number, (indexer_port, key) in enumerate(indexers, 1):
            lines += ["", "[[indexer]]", f"id = {number}", f'name = "Fake {number}"',
                      f'url = "http://127.0.0.1:{indexer_port}"', f'api_key = "{key}"',
                      "allow_private = true"]
        self.config = home / "config.toml"
        self.config.write_text("\n".join(lines) + "\n")
        self.config.chmod(0o600)

    def start(self):
        probe, self.report = peak_probe()
        self.stderr = tempfile.TemporaryFile()
        self.process = subprocess.Popen(
            [*(probe or []), str(self.binary), "serve", "--config", str(self.config)],
            stdout=self.stderr, stderr=subprocess.STDOUT, env=dict(os.environ, **package_env()))
        wait_until("fusenet serve", lambda: self.get("/ping") == 200, 60, self.process,
                   self.stderr, every=0.05)
        self.pid = child_of(self.process.pid) if probe else self.process.pid

    def get(self, path, timeout=30):
        with urllib.request.urlopen(self.url + path, timeout=timeout) as response:
            response.read()
            return response.status

    def api(self, **params):
        params.update(apikey=SERVE_KEY, output="json")
        return http_json(f"{self.url}/api?" + urllib.parse.urlencode(params))

    def rss_kb(self):
        return proc_status_kb(self.pid, "VmRSS")

    def stop(self):
        """SIGTERM to the server, as a service manager stops it; returns the CPU seconds it used
        in all and its peak RSS in MB (GNU time's on Linux, else `wait4`'s)."""
        os.kill(self.pid, 15)
        cpu, peak_mb = reap(self.process, timeout=60)
        if self.report:
            peak_mb = probed_peak_mb(self.report)
        if self.process.returncode != 0:
            raise RunFailed(f"fusenet serve exited {self.process.returncode} on SIGTERM: "
                            f"{tail_of(self.stderr)}")
        return cpu, peak_mb


class FusenetServe:
    """`fusenet serve` driven through its SABnzbd API exactly as `Sabnzbd` drives SABnzbd: a
    fresh config per run with one server, `addlocalfile` of the NZB (its folder is the one
    `local_roots` entry), and `history&nzo_ids=` until the job is Completed or Failed. The wall
    time starts and ends at the same API events as SABnzbd's and holds the `Moving` step.
    Stopped with SIGTERM."""

    name = "fusenet-serve"
    http_port = 17272

    @staticmethod
    def missing(kit):
        return None if sys.platform == "linux" else "fusenet serve is measured on Linux only"

    def __init__(self, kit, run_dir, port, connections):
        self.kit, self.run_dir, self.port, self.connections = kit, run_dir, port, connections

    @staticmethod
    def pick(kit):
        return kit.fusenet

    def run(self, nzb):
        serve = Serve(self.pick(self.kit), self.run_dir / "serve", self.http_port,
                      news_port=self.port, connections=self.connections,
                      local_roots=[Path(nzb).parent])
        serve.start()
        sampler = None
        try:
            idle_cpu = tree_usage(serve.process.pid)[1]
            sampler = Sampler(serve.process.pid)
            sampler.start()
            started = time.monotonic()
            nzo = serve.api(mode="addlocalfile", name=str(nzb))["nzo_ids"][0]

            def finished():
                history = serve.api(mode="history", nzo_ids=nzo)["history"]["slots"]
                if history and history[0]["status"] in ("Completed", "Failed"):
                    return history[0]
                return None

            slot = wait_until("fusenet serve to finish", finished, 7200, serve.process,
                              serve.stderr, every=HISTORY_POLL_EVERY)
            wall = time.monotonic() - started
        finally:
            if sampler:
                sampler.stop()
            total_cpu, peak_mb = serve.stop()
        stages = {"download": slot.get("download_time"), "postproc": slot.get("postproc_time"),
                  "stage_log": slot.get("stage_log"), "status": slot["status"],
                  "fail_message": slot.get("fail_message")}
        return {"wall": wall, "cpu": total_cpu - idle_cpu, "peak_rss_mb": peak_mb,
                "sampled_peak_rss_mb": sampler.peak_kb / 1024, "stages": stages,
                "stage_source": "the history API (download_time, postproc_time, stage_log)",
                "failed": slot.get("fail_message") or (None if slot["status"] == "Completed"
                                                       else slot["status"]),
                "output": serve.complete, "rss_samples": sampler.samples}


class FusenetServeBase(FusenetServe):
    """`fusenet serve` built from `--base-rev` (or `--base-binary`)."""

    name = "fusenet-serve-base"

    @staticmethod
    def missing(kit):
        return FusenetBase.missing(kit) or FusenetServe.missing(kit)

    @staticmethod
    def pick(kit):
        return kit.base[0]


DOWNLOADERS = {d.name: d for d in (Fusenet, FusenetBase, FusenetNoDirect, FusenetServe,
                                   FusenetServeBase, Sabnzbd, Nzbget)}

SCENARIOS = {
    "clean": {"post": "stored"},
    "missing": {"post": "stored", "missing_percent": 5},
    "compressed": {"post": "compressed"},
    "large": {"synthetic": [(f"large.{n:02d}.bin", 5_000_000_000) for n in range(10)]},
}


# ---------------------------------------------------------------------------------------------
# Section: whole jobs, every scenario against every installed downloader

def section_compare(args, kit, results, section):
    data, scratch = Path(args.data), Path(args.scratch)
    names = []
    for name in args.downloader:
        reason = DOWNLOADERS[name].missing(kit)
        if reason:
            log(f"skipping {name}: {reason}")
            section.setdefault("skipped", {})[name] = reason
        else:
            names.append(name)
    for scenario_name in args.scenario:
        scenario = SCENARIOS[scenario_name]
        server_dir = scratch / f"server-{scenario_name}"
        if "synthetic" in scenario:
            server = Server(kit.serve, server_dir, synthetic=scenario["synthetic"],
                            threads=args.server_threads, expected=True, slow=args.slow)
            expected = read_expected(server.expected)
        else:
            post = data / f"post-{scenario['post']}"
            if not (post / "post.par2").is_file():
                reason = f"no {post}; run the posts section"
                log(f"skipping {scenario_name}: {reason}")
                section.setdefault("skipped", {})[scenario_name] = reason
                continue
            server = Server(kit.serve, server_dir, dir=post, threads=args.server_threads,
                            cache=True, missing_percent=scenario.get("missing_percent"),
                            slow=args.slow)
            expected = read_expected(data / f"{scenario['post']}.sha256")
        log(scenario_name, "server on port", server.port)
        try:
            order = list(names)
            for round_number in range(-args.warmup, args.rounds):
                for name in order:
                    check_clocks(section)
                    row = compare_run(args, kit, server, expected, scenario_name, name,
                                      round_number)
                    section["runs"].append(row)
                    if row["warmup"] and row.get("failed"):
                        reason = f"its warmup run failed: ...{row['failed'][-200:]}"
                        log(f"leaving {name} out of {scenario_name}: {reason}")
                        section.setdefault("skipped", {})[f"{scenario_name} {name}"] = reason
                    results.save()
                order = [name for name in order[1:] + order[:1]
                         if f"{scenario_name} {name}" not in section.get("skipped", {})]
        finally:
            server.stop()
    print(markdown_compare(section["runs"]))


def compare_run(args, kit, server, expected, scenario_name, name, round_number):
    run_dir = fresh(Path(args.scratch) / "run")
    # The run before left gigabytes of its output in the page cache; written back during this
    # run, they would be charged to it, most of all to fusenet serve, which syncs its own.
    os.sync()
    load = load_average()[0]
    before = server.counters()
    log(scenario_name, name, "round", round_number, "load", f"{load:.1f}")
    row = {"scenario": scenario_name, "downloader": name, "round": round_number,
           "warmup": round_number < 0, "slow_bytes_per_s_per_connection": args.slow,
           "connections": args.connections, "started": now(), "load_before": load}
    try:
        downloader = DOWNLOADERS[name](kit, run_dir, server.port, args.connections)
        result = downloader.run(server.nzb)
        after = server.counters()
        wrong, renamed = check_output(result["output"], expected)
        row.update({key: result.get(key) for key in
                    ("wall", "cpu", "peak_rss_mb", "stages", "stage_source", "counts",
                     "settings", "failed")})
        row.update(articles_asked=after["bodies"] - before.get("bodies", 0),
                   connections_opened=after["connections_opened"]
                   - before.get("connections_opened", 0),
                   output_errors=wrong, renamed=renamed,
                   rss_samples=result["rss_samples"][::5])
    except (RunFailed, OSError, http.client.HTTPException, KeyError, ValueError) as error:
        row.update(failed=f"{type(error).__name__}: {error}", output_errors=["not checked"])
    row["load_after"] = load_average()[0]
    log(json.dumps({k: v for k, v in row.items() if k != "rss_samples"}))
    shutil.rmtree(run_dir, ignore_errors=True)
    return row


# ---------------------------------------------------------------------------------------------
# Section: two queued posts through fusenet serve, whose post-processing overlaps the next
# download from M13

OVERLAP_SCENARIO = "missing"


def section_overlap(args, kit, results, section):
    """The missing post queued `--overlap-jobs` times at once through fusenet serve's SABnzbd API,
    as NZBs that differ only in a comment: each job downloads, then repairs and unpacks. The wall
    time runs from the first `addlocalfile` to the last job Completed. fusenet-serve-base (with
    `--base-rev`) runs the same, interleaved; before M13 it downloads each job only once the one
    before has ended. The server paces each session to `--overlap-slow` bytes a second, so the
    download takes about as long as the repair, as on a fast line."""
    data, scratch = Path(args.data), Path(args.scratch)
    scenario = SCENARIOS[OVERLAP_SCENARIO]
    post = data / f"post-{scenario['post']}"
    if not (post / "post.par2").is_file():
        reason = f"no {post}; run the posts section"
        log(f"skipping overlap: {reason}")
        section.setdefault("skipped", {})["overlap"] = reason
        return
    names = [name for name in ("fusenet-serve", "fusenet-serve-base")
             if not DOWNLOADERS[name].missing(kit)]
    expected = read_expected(data / f"{scenario['post']}.sha256")
    server = Server(kit.serve, scratch / "server-overlap", dir=post, threads=args.server_threads,
                    cache=True, missing_percent=scenario["missing_percent"],
                    slow=args.overlap_slow)
    folder = fresh(scratch / "overlap-nzbs")
    text = server.nzb.read_text()
    nzbs = []
    for number in range(1, args.overlap_jobs + 1):
        tag = f"job-{number}"
        nzb = folder / f"queued-{tag}.nzb"
        nzb.write_text(f"{text}\n<!-- {tag} -->\n")
        nzbs.append(nzb)
    try:
        order = list(names)
        for round_number in range(-args.warmup, args.rounds):
            for name in order:
                check_clocks(section)
                section["runs"].append(overlap_run(args, kit, server, expected, nzbs, name,
                                                   round_number))
                results.save()
            order = order[1:] + order[:1]
    finally:
        server.stop()
    print(markdown_overlap(section["runs"]))


def overlap_run(args, kit, server, expected, nzbs, name, round_number):
    run_dir = fresh(Path(args.scratch) / "run")
    os.sync()
    load = load_average()[0]
    before = server.counters()
    log("overlap", name, "round", round_number, "load", f"{load:.1f}")
    row = {"downloader": name, "round": round_number, "warmup": round_number < 0,
           "jobs": len(nzbs), "slow_bytes_per_s_per_connection": args.overlap_slow,
           "connections": args.connections, "started": now(), "load_before": load,
           "power": power()}
    serve = Serve(DOWNLOADERS[name].pick(kit), run_dir / "serve", FusenetServe.http_port,
                  news_port=server.port, connections=args.connections,
                  local_roots=[nzbs[0].parent])
    try:
        serve.start()
        try:
            idle_cpu = tree_usage(serve.process.pid)[1]
            started = time.monotonic()
            ids = [serve.api(mode="addlocalfile", name=str(nzb))["nzo_ids"][0] for nzb in nzbs]
            ended = {}

            def finished():
                history = serve.api(mode="history", nzo_ids=",".join(ids))["history"]
                for slot in history["slots"]:
                    if slot["status"] in ("Completed", "Failed") and slot["nzo_id"] not in ended:
                        ended[slot["nzo_id"]] = (time.monotonic() - started, slot)
                return len(ended) == len(ids) or None

            wait_until("every job to finish", finished, 7200, serve.process, serve.stderr,
                       every=HISTORY_POLL_EVERY)
            wall = time.monotonic() - started
        finally:
            total_cpu, peak_mb = serve.stop()
        after = server.counters()
        ends = [ended[nzo][0] for nzo in ids]
        slots = [ended[nzo][1] for nzo in ids]
        wrong = []
        for number, slot in enumerate(slots, 1):
            if slot["status"] != "Completed":
                wrong.append(f"job {number}: {slot['status']} {slot.get('fail_message')}")
                continue
            errors, _ = check_output(slot["storage"], expected)
            wrong += [f"job {number}: {error}" for error in errors]
        row.update(wall=wall, first_end=ends[0], ends=ends, cpu=total_cpu - idle_cpu,
                   peak_rss_mb=peak_mb, output_errors=wrong,
                   failed="; ".join(wrong) if wrong else None,
                   articles_asked=after["bodies"] - before.get("bodies", 0),
                   stages=[{"download": slot.get("download_time"),
                            "postproc": slot.get("postproc_time")} for slot in slots])
    except (RunFailed, OSError, http.client.HTTPException, KeyError, ValueError) as error:
        row.update(failed=f"{type(error).__name__}: {error}", output_errors=["not checked"])
    row["load_after"] = load_average()[0]
    log(json.dumps(row))
    shutil.rmtree(run_dir, ignore_errors=True)
    return row


def markdown_overlap(runs):
    runs = measured(runs)
    if not runs:
        return ""
    loads = [r["load_before"] for r in runs]
    paced = runs[0]["slow_bytes_per_s_per_connection"]
    jobs = runs[0].get("jobs", 2)
    out = [f"{jobs} jobs. Load before each run {min(loads):.1f} to {max(loads):.1f}; each of "
           f"{runs[0]['connections']} sessions paced to "
           f"{paced / 1e6:g} MB/s." if paced else
           f"{jobs} jobs. Load before each run {min(loads):.1f} to {max(loads):.1f}; sessions not "
           "paced.", "",
           "| | all done s | first done s | CPU s | peak RSS MB | runs | output |",
           "|---|---|---|---|---|---|---|"]
    for name in [n for n in DOWNLOADERS if any(r["downloader"] == n for r in runs)]:
        mine = [r for r in runs if r["downloader"] == name]
        good = [r for r in mine if not r.get("failed")]
        out.append(f"| {name} | {spread([r['wall'] for r in good])} | "
                   f"{spread([r['first_end'] for r in good])} | "
                   f"{spread([r['cpu'] for r in good], 0)} | "
                   f"{spread([r['peak_rss_mb'] for r in good], 0)} | {len(mine)} | "
                   f"{ok_text(mine)} |")
    return "\n".join(out)


def render_overlap(section):
    skipped = [f"- skipped {name}: {why}" for name, why in section.get("skipped", {}).items()]
    return skipped + ([""] if skipped else []) + [markdown_overlap(section["runs"])]


# ---------------------------------------------------------------------------------------------
# Sections: fusenet serve at rest, and its API under an app's polls and searches

INDEXER_KEY = "bench-indexer-key"


def nzb_text(name, segments):
    """An NZB of one file of `segments` articles that no news server serves."""
    subject = f"&quot;{name}.mkv&quot; yEnc (1/{segments})"
    lines = ['<?xml version="1.0" encoding="utf-8"?>',
             '<nzb xmlns="http://www.newzbin.com/DTD/2003/nzb">',
             f'<file poster="bench@fusenet.test" date="1700000000" subject="{subject}">',
             "<groups><group>alt.binaries.fusenet.test</group></groups>", "<segments>"]
    lines += [f'<segment bytes="{PART_SIZE}" number="{k}">{name}.{k}@bench.fusenet.test'
              "</segment>" for k in range(1, segments + 1)]
    return "\n".join(lines + ["</segments>", "</file>", "</nzb>"]) + "\n"


def queue_nzbs(folder, count, segments):
    """`count` NZBs named as episodes: jobs that wait in a paused queue."""
    folder = fresh(folder)
    for n in range(count):
        name = f"Show.S{n // 100 + 1:02d}E{n % 100 + 1:02d}.1080p.WEB.h264-FUSE"
        (folder / f"{name}.nzb").write_text(nzb_text(name, segments))
    return sorted(folder.glob("*.nzb"))


class FakeIndexers:
    """`count` fake Newznab indexers (`serve-indexer`), each listing `releases` episodes of one
    show, the answers of the n-th coming `delays[n]` ms late, every release with a description
    of `description_bytes`. Each writes the requests it gets to a file."""

    def __init__(self, binary, folder, count, *, releases, delays=None, description_bytes=0):
        folder = fresh(folder)
        self.processes, self.ports, self.request_files = [], [], []
        try:
            for n in range(count):
                requests = folder / f"indexer-{n + 1}.requests"
                cmd = [str(binary), "--api-key", INDEXER_KEY, "--releases", str(releases),
                       "--requests-file", str(requests)]
                if delays:
                    cmd += ["--api-delay-ms", str(delays[n])]
                if description_bytes:
                    cmd += ["--description-bytes", str(description_bytes)]
                process = subprocess.Popen(cmd, stdout=subprocess.PIPE, text=True)
                self.processes.append(process)
                line = process.stdout.readline().strip()
                if not line.startswith("listening "):
                    raise RunFailed(f"serve-indexer did not start: {line!r}")
                self.ports.append(int(line.rsplit(":", 1)[1]))
                self.request_files.append(requests)
        except BaseException:
            self.stop()
            raise

    def entries(self):
        return [(port, INDEXER_KEY) for port in self.ports]

    def searches(self):
        """How many searches each indexer has been asked, from its requests file (written
        every 100 ms)."""
        time.sleep(0.25)
        return [sum(line.startswith("search ") for line in (read(path) or "").splitlines())
                for path in self.request_files]

    def stop(self):
        for process in self.processes:
            with process:
                process.terminate()


class EventStream(threading.Thread):
    """One client on the Queue page's live stream (`/native/v1/events`), by the full key,
    reading all it is sent until it is closed."""

    def __init__(self, serve):
        super().__init__(daemon=True)
        self.connection = http.client.HTTPConnection("127.0.0.1", serve.port, timeout=None)
        self.connection.request("GET", "/native/v1/events", headers={"X-Api-Key": SERVE_KEY})
        self.response = self.connection.getresponse()
        if self.response.status != 200:
            raise RunFailed(f"the live stream answered {self.response.status}")
        self.bytes = 0
        self.start()

    def run(self):
        try:
            while chunk := self.response.read1(1 << 16):
                self.bytes += len(chunk)
        except (OSError, ValueError, http.client.HTTPException):
            pass

    def close(self):
        try:
            self.connection.sock.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass
        self.join(5)
        self.connection.close()


def add_local(serve, paths, category):
    """Adds each NZB with `addlocalfile`; returns the seconds it took."""
    started = time.monotonic()
    for path in paths:
        answer = serve.api(mode="addlocalfile", name=str(path), cat=category)
        if not answer.get("nzo_ids"):
            raise RunFailed(f"addlocalfile of {path.name} answered {answer}")
    return time.monotonic() - started


def at_rest(serve, seconds, label):
    """The server's CPU and RSS over `seconds` in which nothing asks anything of it."""
    reset_peak(serve.pid)
    cpu_before, started = tree_usage(serve.process.pid)[1], time.monotonic()
    time.sleep(seconds)
    elapsed = time.monotonic() - started
    cpu = tree_usage(serve.process.pid)[1] - cpu_before
    return {f"{label}_seconds": elapsed, f"{label}_cpu_s": cpu,
            f"{label}_cpu_percent": cpu / elapsed * 100,
            f"{label}_rss_mb": serve.rss_kb() / 1024,
            f"{label}_hwm_mb": proc_status_kb(serve.pid, "VmHWM") / 1024}


def section_serve_idle(args, kit, results, section):
    """`fusenet serve` with no jobs, `--idle-indexers` indexers and one client on the live
    stream, left alone for `--idle-seconds`; then the same with `--queue-jobs` jobs waiting in
    a paused queue. A fresh server each round."""
    scratch = Path(args.scratch)
    news = Server(kit.serve, scratch / "idle-news", synthetic=[("idle.bin", PART_SIZE)],
                  threads=2)
    indexers = None
    try:
        indexers = FakeIndexers(kit.indexer, scratch / "idle-indexers", args.idle_indexers,
                                releases=100)
        nzbs = queue_nzbs(scratch / "idle-nzbs", args.queue_jobs, args.queue_segments)
        for round_number in range(args.rounds):
            check_clocks(section)
            row = {"round": round_number, "started": now(), "load": load_average()[0],
                   "indexers": args.idle_indexers, "jobs": args.queue_jobs}
            serve = Serve(kit.fusenet, scratch / "idle-serve", FusenetServe.http_port,
                          news_port=news.port, local_roots=[nzbs[0].parent],
                          indexers=indexers.entries())
            serve.start()
            stream = None
            try:
                stream = EventStream(serve)
                row.update(at_rest(serve, args.idle_seconds, "idle"))
                serve.api(mode="pause")
                row["add_seconds"] = add_local(serve, nzbs, "tv")
                queue = serve.api(mode="queue", start=0, limit=1)["queue"]
                row["queued"] = int(queue["noofslots"])
                row.update(at_rest(serve, args.idle_seconds, "loaded"))
                row["stream_bytes"] = stream.bytes
            finally:
                if stream:
                    stream.close()
                row["cpu_total"], row["peak_rss_mb"] = serve.stop()
            row["loaded_minus_idle_mb"] = row["loaded_rss_mb"] - row["idle_rss_mb"]
            row["load_after"] = load_average()[0]
            if row["queued"] != args.queue_jobs:
                row["failed"] = f"the queue holds {row['queued']} jobs, not {args.queue_jobs}"
            log(json.dumps(row))
            section["runs"].append(row)
            results.save()
    finally:
        news.stop()
        if indexers:
            indexers.stop()


def clone_history(db, table, count, id_of):
    """Copies the one finished row of `table` in the SQLite file `db` until there are `count`,
    each with its own id (`id_of(n)`), name and time, as if `count` jobs had finished a minute
    apart. Every copy is a row the program wrote itself."""
    with sqlite3.connect(db) as conn:
        columns = [r[1] for r in conn.execute(f"PRAGMA table_info({table})") if r[1] != "id"]
        place = {name: n for n, name in enumerate(columns)}
        rows = conn.execute(f"SELECT {', '.join(columns)} FROM {table}").fetchall()
        if len(rows) != 1:
            raise RunFailed(f"{db} has {len(rows)} rows in {table}, not the one finished job")
        stamp = "finished" if "finished" in place else "completed"
        copies = []
        for n in range(1, count):
            row = list(rows[0])
            row[place["nzo_id"]] = id_of(n)
            row[place["name"]] = f"{row[place['name']]}.{n}"
            row[place[stamp]] = row[place[stamp]] - 60 * n
            copies.append(row)
        conn.executemany(f"INSERT INTO {table} ({', '.join(columns)}) VALUES "
                         f"({', '.join('?' * len(columns))})", copies)


def wait_history(what, ask, process, stderr):
    def done():
        slots = ask()
        return slots and slots[0]["status"] in ("Completed", "Failed") and slots[0]
    slot = wait_until(what, done, 600, process, stderr, every=0.1)
    if slot["status"] != "Completed":
        raise RunFailed(f"{what}: {slot['status']} {slot.get('fail_message')}")


@contextlib.contextmanager
def stopped_on_error(program):
    """Stops `program` (a `Serve`, `Sabnzbd` or `Nzbget`) if the block fails, so a failed
    load leaves nothing running."""
    try:
        yield
    except BaseException:
        try:
            program.stop()
        except (RunFailed, OSError):
            pass
        raise


class ServePolled:
    """`fusenet serve` with `jobs` jobs waiting in a paused queue and `history` rows: one real
    job of the news server's post, copied in the store while the server is stopped."""

    name = "fusenet-serve"

    def __init__(self, kit, scratch, news, nzbs, history):
        self.serve = Serve(kit.fusenet, scratch / "api-serve", FusenetServe.http_port,
                           news_port=news.port, connections=4,
                           local_roots=[news.nzb.parent, nzbs[0].parent])
        self.serve.start()
        with stopped_on_error(self.serve):
            nzo = self.serve.api(mode="addlocalfile", name=str(news.nzb), cat="tv")["nzo_ids"][0]
            wait_history("the seed job", lambda: self.serve.api(mode="history", nzo_ids=nzo)[
                "history"]["slots"], self.serve.process, self.serve.stderr)
        self.serve.stop()
        clone_history(self.serve.home / "fusenet.db", "job", history,
                      lambda n: f"SABnzbd_nzo_bh{n:06d}")
        self.serve.start()
        with stopped_on_error(self.serve):
            self.serve.api(mode="pause")
            add_local(self.serve, nzbs, "tv")
        self.port, self.root = self.serve.port, self.serve.process.pid
        key = urllib.parse.quote(SERVE_KEY)
        self.requests = [
            ("queue", "GET", f"/api?mode=queue&start=0&limit=0&apikey={key}&output=json",
             None, {}),
            ("history", "GET", f"/api?mode=history&start=0&limit=60&cat=tv&apikey={key}"
             "&output=json", None, {})]

    def counts(self):
        return {"queue": int(self.serve.api(mode="queue", limit=1)["queue"]["noofslots"]),
                "history": int(self.serve.api(mode="history", limit=1)["history"]["noofslots"])}

    def stop(self):
        return self.serve.stop()[0]


class SabnzbdPolled:
    """SABnzbd loaded the same way: one real job, its history row copied while it is
    stopped, then the jobs added to its paused queue."""

    name = "sabnzbd"

    def __init__(self, kit, scratch, news, nzbs, history):
        self.sab = Sabnzbd(kit, fresh(scratch / "api-sab"), news.port, 4)
        self.sab.start()
        with stopped_on_error(self.sab):
            self.sab.configure()
            nzo = self.sab.api(mode="addlocalfile", name=str(news.nzb), cat="tv")["nzo_ids"][0]
            wait_history("SABnzbd's seed job", lambda: self.sab.api(
                mode="history", nzo_ids=nzo)["history"]["slots"], self.sab.process,
                self.sab.stderr)
        self.sab.stop()
        clone_history(self.sab.ini.parent / "admin/history1.db", "history", history,
                      lambda n: f"SABnzbd_nzo_bh{n:06d}")
        self.sab.start()
        with stopped_on_error(self.sab):
            self.sab.api(mode="pause")
            for path in nzbs:
                if not self.sab.api(mode="addlocalfile", name=str(path), cat="tv").get(
                        "nzo_ids"):
                    raise RunFailed(f"SABnzbd did not add {path.name}")
            wait_until("SABnzbd's queue", lambda: self.counts()["queue"] == len(nzbs), 600,
                       self.sab.process, self.sab.stderr)
        self.port, self.root = self.sab.http_port, self.sab.process.pid
        key = urllib.parse.quote(self.sab.key)
        self.requests = [
            ("queue", "GET", f"/api?mode=queue&start=0&limit=0&apikey={key}&output=json",
             None, {}),
            ("history", "GET", f"/api?mode=history&start=0&limit=60&cat=tv&apikey={key}"
             "&output=json", None, {})]

    def counts(self):
        return {"queue": int(self.sab.api(mode="queue", limit=1)["queue"]["noofslots"]),
                "history": int(self.sab.api(mode="history", limit=1)["history"]["noofslots"])}

    def stop(self):
        return self.sab.stop()


class NzbgetPolled:
    """NZBGet loaded through its own API: one real job, then `history` NZBs of their own added
    paused and deleted, which NZBGet keeps in its history, then the jobs added paused. Loading
    runs with `FlushQueue=no`, `DupeCheck=no`, 32 adds at a time (NZBGet takes about 0.1 s to
    answer each) and deletes in batches of 500, since an add takes longer the longer the queue.
    Sonarr asks it `listgroups` and `history`."""

    name = "nzbget"

    def __init__(self, kit, scratch, news, nzbs, history):
        self.nzbget = Nzbget(kit, fresh(scratch / "api-nzbget"), news.port, 4,
                             extra={"FlushQueue": "no", "DupeCheck": "no"})
        self.nzbget.start()
        with stopped_on_error(self.nzbget):
            self.load(news, nzbs, history)
        self.port, self.root = self.nzbget.control_port, self.nzbget.process.pid
        auth = base64.b64encode(":".join(self.nzbget.auth).encode()).decode()
        headers = {"Authorization": f"Basic {auth}", "Content-Type": "application/json"}
        self.requests = [
            (name, "POST", "/jsonrpc", json.dumps({"method": method, "params": params}).encode(),
             headers) for name, method, params in (("queue", "listgroups", [0]),
                                                   ("history", "history", [False]))]

    def load(self, news, nzbs, history):
        seed = self.append(news.nzb.read_bytes(), news.nzb.name, paused=False)
        wait_until("NZBGet's seed job", lambda: any(
            item["NZBID"] == seed and item["Status"].startswith("SUCCESS")
            for item in self.nzbget.rpc("history", False)), 600, self.nzbget.process,
            self.nzbget.stderr, every=0.1)
        with concurrent.futures.ThreadPoolExecutor(32) as pool:
            for start in range(1, history, 500):
                batch = list(pool.map(lambda n: self.append(
                    nzb_text(f"History.{n}", 1).encode(), f"History.{n}.nzb", paused=True),
                    range(start, min(start + 500, history))))
                if not self.nzbget.rpc("editqueue", "GroupDelete", "", batch):
                    raise RunFailed("NZBGet did not delete the history jobs")
        self.nzbget.rpc("pausedownload")
        with concurrent.futures.ThreadPoolExecutor(32) as pool:
            list(pool.map(lambda path: self.append(path.read_bytes(), path.name, paused=True),
                          nzbs))

    def append(self, nzb, name, paused):
        """Adds an NZB; NZBGet refuses some of many adds at once (-1), so each is tried again,
        up to five times."""
        for _ in range(5):
            nzb_id = self.nzbget.rpc("append", name, base64.b64encode(nzb).decode(), "tv", 0,
                                     False, paused, "", 0, "SCORE", [])
            if nzb_id > 0:
                return nzb_id
            time.sleep(0.2)
        raise RunFailed(f"NZBGet refused {name} ({nzb_id})")

    def counts(self):
        return {"queue": len(self.nzbget.rpc("listgroups", 0)),
                "history": len(self.nzbget.rpc("history", False))}

    def stop(self):
        return self.nzbget.stop()


POLLED = {target.name: target for target in (ServePolled, SabnzbdPolled, NzbgetPolled)}



def percentile(values, share):
    ordered = sorted(values)
    return ordered[min(len(ordered) - 1, int(share * len(ordered)))]


def poll(target, count, every, idle_seconds, longest):
    """`count` polls of `target`, one every `every` s and none started after `longest` s, each
    the requests a Sonarr poll makes,
    on one kept-alive connection as Sonarr's HTTP client keeps it. Latency is from sending a
    request to having read its whole answer. CPU is the target's process tree's over the polls,
    less what it uses idle (measured just before, over `idle_seconds`)."""
    idle_before = tree_usage(target.root)[1]
    time.sleep(idle_seconds)
    idle_rate = (tree_usage(target.root)[1] - idle_before) / idle_seconds
    connection = http.client.HTTPConnection("127.0.0.1", target.port, timeout=120)
    latency = {name: [] for name, *_ in target.requests}
    sizes = {name: 0 for name, *_ in target.requests}
    errors = 0
    sampler = Sampler(target.root)
    sampler.start()
    cpu_before, started = tree_usage(target.root)[1], time.monotonic()
    done = 0
    while done < count and time.monotonic() - started < longest:
        wait = started + done * every - time.monotonic()
        if wait > 0:
            time.sleep(wait)
        done += 1
        for name, method, path, body, headers in target.requests:
            sent = time.perf_counter()
            try:
                connection.request(method, path, body=body, headers=headers)
                response = connection.getresponse()
                sizes[name] = len(response.read())
                errors += response.status != 200
            except (OSError, http.client.HTTPException):
                connection.close()
                errors += 1
            latency[name].append(time.perf_counter() - sent)
    elapsed = time.monotonic() - started
    cpu = tree_usage(target.root)[1] - cpu_before
    sampler.stop()
    connection.close()
    row = {"polls": done, "every_s": every, "seconds": elapsed, "errors": errors,
           "cpu_s": cpu, "idle_cpu_per_s": idle_rate,
           "cpu_s_per_1000_polls": (cpu - idle_rate * elapsed) / done * 1000,
           "peak_rss_mb": sampler.peak_kb / 1024, "answer_bytes": sizes}
    for name, values in latency.items():
        row[f"{name}_ms"] = {"p50": percentile(values, 0.5) * 1e3,
                             "p90": percentile(values, 0.9) * 1e3,
                             "p99": percentile(values, 0.99) * 1e3, "max": max(values) * 1e3}
    return row


def api_polls(args, kit, results, section, scratch):
    """Every target loaded with the same queue and history, then polled in turn, round by
    round, the first target rotating."""
    names = []
    for name in args.api_targets:
        reason = DOWNLOADERS[name].missing(kit)
        if reason:
            section.setdefault("skipped", {})[name] = reason
            log(f"skipping {name}: {reason}")
        else:
            names.append(name)
    news = Server(kit.serve, scratch / "api-news", synthetic=[("seed.bin", 3 * PART_SIZE)],
                  threads=2)
    nzbs = queue_nzbs(scratch / "api-nzbs", args.queue_jobs, args.queue_segments)
    targets = {}
    try:
        for name in names:
            log("loading", name, "with", args.queue_jobs, "waiting jobs and", args.history_rows,
                "history rows")
            started = time.monotonic()
            targets[name] = POLLED[name](kit, scratch, news, nzbs, args.history_rows)
            counts = targets[name].counts()
            section.setdefault("loaded", {})[name] = {
                **counts, "seconds": round(time.monotonic() - started, 1)}
            log(name, "holds", json.dumps(counts))
            results.save()
        order = list(targets)
        for round_number in range(args.rounds):
            for name in order:
                check_clocks(section)
                row = {"part": "poll", "target": name, "round": round_number, "started": now(),
                       "load": load_average()[0]}
                row.update(poll(targets[name], args.polls, args.poll_every, 10,
                                args.poll_seconds))
                row["load_after"] = load_average()[0]
                log(json.dumps(row))
                section["runs"].append(row)
                results.save()
            order = order[1:] + order[:1]
    finally:
        for name, target in targets.items():
            try:
                target.stop()
            except RunFailed as error:
                log(f"stopping {name}: {error}")
        news.stop()


def search_queries():
    """Distinct texts that every release's title holds (`Show...-FUSE`, in any case), so each
    search misses both caches."""
    for show in itertools.product(*[(c.lower(), c.upper()) for c in "show"]):
        for fuse in itertools.product(*[(c.lower(), c.upper()) for c in "fuse"]):
            yield f"{''.join(show)} {''.join(fuse)}"


def feed_path(query):
    return "/api?" + urllib.parse.urlencode({"t": "tvsearch", "cat": "5000", "q": query,
                                             "extended": "1", "offset": "0", "limit": "100"})


def timed_get(port, path):
    """Seconds to send `path` and read its whole answer, the status and the size."""
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=120)
    sent = time.perf_counter()
    connection.request("GET", path)
    response = connection.getresponse()
    body = response.read()
    took = time.perf_counter() - sent
    connection.close()
    return took, response.status, body


def api_search(args, kit, results, section, scratch, queries):
    """One aggregate search at a time over `--search-indexers` indexers of 100 releases each,
    answering 20 ms apart; each search is timed beside the same search sent straight to the
    slowest indexer, just before it."""
    count = args.search_indexers
    delays = [20 * (n + 1) for n in range(count)]
    indexers = FakeIndexers(kit.indexer, scratch / "search-indexers", count, releases=100,
                            delays=delays)
    serve = Serve(kit.fusenet, scratch / "search-serve", FusenetServe.http_port + 1,
                  indexers=indexers.entries())
    serve.start()
    key = urllib.parse.quote(SERVE_KEY)
    slowest = indexers.ports[-1]
    try:
        timed_get(serve.port, feed_path(next(queries)) + f"&apikey={key}")
        for round_number in range(args.rounds):
            check_clocks(section)
            for _ in range(args.searches):
                query = next(queries)
                path = feed_path(query)
                asked_before = indexers.searches()
                direct, direct_status, _ = timed_get(slowest, path + f"&apikey={INDEXER_KEY}")
                rss_before = serve.rss_kb()
                reset_peak(serve.pid)
                took, status, body = timed_get(serve.port, path + f"&apikey={key}")
                hwm = proc_status_kb(serve.pid, "VmHWM")
                asked = [a - b for a, b in zip(indexers.searches(), asked_before)]
                row = {"part": "search", "target": "fusenet-serve", "round": round_number,
                       "query": query, "indexers": count, "delays_ms": delays,
                       "seconds": took, "slowest_direct_seconds": direct,
                       "beyond_slowest_ms": (took - direct) * 1e3,
                       "transient_rss_mb": (hwm - rss_before) / 1024,
                       "rss_before_mb": rss_before / 1024, "items": body.count(b"<item>"),
                       "answer_bytes": len(body), "indexer_searches": asked,
                       "failed": None if status == direct_status == 200 else
                       f"status {status}, direct {direct_status}"}
                section["runs"].append(row)
            log(json.dumps(row))
            results.save()
    finally:
        serve.stop()
        indexers.stop()


def metric(serve, name):
    """The samples of one family in /metrics: {labels text: value}."""
    request = urllib.request.Request(serve.url + "/metrics", headers={"X-Api-Key": SERVE_KEY})
    with urllib.request.urlopen(request, timeout=30) as response:
        text = response.read().decode()
    found = {}
    for line in text.splitlines():
        if line.startswith(name + "{") or line.startswith(name + " "):
            labels, _, value = line[len(name):].rpartition(" ")
            found[labels.strip()] = float(value)
    return found


def api_burst(args, kit, results, section, scratch, queries):
    """A season search: `--burst-searches` searches at once over `--burst-indexers` indexers
    whose pages are about 300 KB (100 releases with 2 KB descriptions), on a fresh server each
    round that has read the indexers' caps and nothing else. RSS is the peak during the burst
    less the RSS before it; the caches are read from /metrics after it."""
    count = args.burst_indexers
    indexers = FakeIndexers(kit.indexer, scratch / "burst-indexers", count, releases=100,
                            delays=[50] * count, description_bytes=2000)
    key = urllib.parse.quote(SERVE_KEY)
    try:
        page = timed_get(indexers.ports[0], feed_path("show") + f"&apikey={INDEXER_KEY}")[2]
        for round_number in range(args.rounds):
            check_clocks(section)
            serve = Serve(kit.fusenet, scratch / "burst-serve", FusenetServe.http_port + 2,
                          indexers=indexers.entries())
            serve.start()
            try:
                timed_get(serve.port, f"/api?t=caps&apikey={key}")
                time.sleep(1)
                batch = [next(queries) for _ in range(args.burst_searches)]
                asked_before = indexers.searches()
                rss_before = serve.rss_kb()
                reset_peak(serve.pid)
                started = time.perf_counter()
                with concurrent.futures.ThreadPoolExecutor(len(batch)) as pool:
                    answers = list(pool.map(lambda query: timed_get(
                        serve.port, feed_path(query) + f"&apikey={key}"), batch))
                took = time.perf_counter() - started
                hwm = proc_status_kb(serve.pid, "VmHWM")
                asked = [a - b for a, b in zip(indexers.searches(), asked_before)]
                caches = metric(serve, "fusenet_indexer_cache_bytes")
                rss_after = serve.rss_kb()
            finally:
                serve.stop()
            bad = [status for _, status, _ in answers if status != 200]
            row = {"part": "burst", "target": "fusenet-serve", "round": round_number,
                   "searches": len(batch), "indexers": count, "indexer_page_bytes": len(page),
                   "seconds": took, "rss_before_mb": rss_before / 1024,
                   "peak_rss_mb": hwm / 1024, "burst_rss_mb": (hwm - rss_before) / 1024,
                   "rss_after_mb": rss_after / 1024, "cache_bytes": caches,
                   "items": [answer[2].count(b"<item>") for answer in answers],
                   "indexer_searches": asked,
                   "failed": f"statuses {bad}" if bad else None}
            log(json.dumps(row))
            section["runs"].append(row)
            results.save()
    finally:
        indexers.stop()


def section_api(args, kit, results, section):
    """Sonarr-shaped polls of fusenet serve, SABnzbd and NZBGet under the same load; then
    fusenet serve's aggregate search and a season-search burst against fake indexers."""
    scratch = Path(args.scratch)
    queries = search_queries()
    if "poll" in args.api_parts:
        api_polls(args, kit, results, section, scratch)
    if "search" in args.api_parts:
        api_search(args, kit, results, section, scratch, queries)
    if "burst" in args.api_parts:
        api_burst(args, kit, results, section, scratch, queries)


def section_binary(args, kit, results, section):
    """Stripped sizes of the `fusenet` built here and of `--binary-base`, built in a
    temporary worktree as `--base-rev` is."""
    base, commit = build_base(args.binary_base, Path(args.scratch))
    strip = shutil.which("strip")
    if strip is None:
        raise RunFailed("no strip on PATH")
    for label, binary, rev in (("fusenet", kit.fusenet, git("rev-parse", "HEAD")),
                               ("base", base, commit)):
        stripped = Path(args.scratch) / f"{label}.stripped"
        subprocess.run([strip, "-o", str(stripped), str(binary)], check=True)
        section["runs"].append({"binary": label, "commit": rev, "bytes": binary.stat().st_size,
                                "stripped_bytes": stripped.stat().st_size})
        stripped.unlink()
    sizes = {row["binary"]: row["stripped_bytes"] for row in section["runs"]}
    section["growth_bytes"] = sizes["fusenet"] - sizes["base"]


# ---------------------------------------------------------------------------------------------
# Rendering: medians, ranges and the tables of docs/benchmarks.md

def spread(values, digits=1):
    values = [v for v in values if v is not None]
    if not values:
        return "-"
    median = statistics.median(values)
    return f"{median:.{digits}f} ({min(values):.{digits}f} to {max(values):.{digits}f})"


def digits_for(values):
    """Enough decimals that the median shows three significant figures."""
    median = abs(statistics.median(values)) if values else 0
    return 0 if median >= 100 else 1 if median >= 10 else 2 if median >= 1 else 3


def measured(runs):
    """The runs that count: not warmups, and not runs marked invalid afterwards (a run whose
    conditions are later found wrong gets an `invalid` field saying why)."""
    return [r for r in runs if not r.get("warmup") and not r.get("invalid")]


def ok_text(rows):
    if any(r.get("failed") for r in rows):
        return "FAILED"
    return "ok" if not any(r.get("output_errors") for r in rows) else "WRONG"


def stage_text(row):
    stages = row.get("stages") or {}
    if "postproc" in stages:
        return f"download {stages.get('download')}, post-processing {stages.get('postproc')}"
    if row["downloader"].startswith("fusenet"):
        parts = [f"{key} {stages[key]:.2f}" for key in ("download", "verify", "repair",
                                                        "extract") if stages.get(key)]
        if stages.get("direct_unpack"):
            parts.append("direct unpack")
        return ", ".join(parts)
    keys = (("download", "DownloadTimeSec"), ("par", "ParTimeSec"), ("repair", "RepairTimeSec"),
            ("unpack", "UnpackTimeSec"))
    return ", ".join(f"{label} {stages.get(key)}" for label, key in keys if stages.get(key))


def markdown_compare(runs):
    runs = measured(runs)
    out = []
    for scenario in [s for s in SCENARIOS if any(r["scenario"] == s for r in runs)]:
        rows = [r for r in runs if r["scenario"] == scenario]
        loads = [r["load_before"] for r in rows]
        out += [f"#### {scenario}", "",
                f"Load before each run {min(loads):.1f} to {max(loads):.1f}.", "",
                "| | total s | download ends s | after the download s | CPU s | peak RSS MB | "
                "articles asked | runs | output | stages of the median run (s) |",
                "|---|---|---|---|---|---|---|---|---|---|"]
        for name in [n for n in DOWNLOADERS if any(r["downloader"] == n for r in rows)]:
            mine = [r for r in rows if r["downloader"] == name]
            good = [r for r in mine if not r.get("failed")]
            walls = [r["wall"] for r in good]
            ends = [(r.get("stages") or {}).get("download_end") for r in good]
            after = [(r.get("stages") or {}).get("after_download") for r in good]
            middle = sorted(good, key=lambda r: r["wall"])[len(good) // 2] if good else None
            out.append(
                f"| {name} | {spread(walls)} | {spread(ends)} | {spread(after)} | "
                f"{spread([r['cpu'] for r in good], 0)} | "
                f"{spread([r['peak_rss_mb'] for r in good], 0)} | "
                f"{spread([r.get('articles_asked') for r in good], 0)} | {len(mine)} | "
                f"{ok_text(mine)} | {stage_text(middle) if middle else '-'} |")
        out.append("")
    return "\n".join(out)


def format_ns(ns, digits=3):
    for unit, scale in (("s", 1e9), ("ms", 1e6), ("µs", 1e3)):
        if ns >= scale:
            return f"{ns / scale:.{digits}g} {unit}"
    return f"{ns:.{digits}g} ns"


def rate_text(throughput, ns):
    if "Bytes" in throughput:
        return f"{throughput['Bytes'] / ns:.3g} GB/s"
    if "Elements" in throughput:
        return f"{throughput['Elements'] / ns * 1e9:.3g} /s"
    return "-"


def report(doc):
    out = []
    machine_facts, version_facts = doc.get("machine", {}), doc.get("versions", {})
    if machine_facts:
        fusenet = version_facts.get("fusenet", {})
        tools = version_facts.get("tools", {})
        out += ["| | |", "|---|---|",
                f"| CPU | {machine_facts.get('cpu')}, {machine_facts.get('physical_cores')} "
                f"cores, {machine_facts.get('logical_cpus')} threads |",
                f"| Memory | {machine_facts.get('memory_gib')} GiB |",
                f"| Disk | {json.dumps(machine_facts.get('disk'))} |",
                f"| OS | {machine_facts.get('os')} |",
                f"| fusenet | `{fusenet.get('commit', '')[:12]}` {fusenet.get('subject', '')}"
                f"{' (dirty)' if fusenet.get('dirty') else ''} |",
                f"| Rust | {version_facts.get('rustc')} |"]
        if "fusenet_base" in version_facts:
            out.append(f"| fusenet-base | `{version_facts['fusenet_base']['commit'][:12]}` |")
        for name, facts in tools.items():
            out.append(f"| {name} | {facts.get('version')} ({facts.get('path')}) |")
        out.append("")
    for name, section in doc.get("sections", {}).items():
        context = section.get("context", {})
        settle_facts = context.get("settle", {})
        start_load = (settle_facts.get("load") or [float("nan")])[0]
        end_load = (section.get("load_end") or [float("nan")])[0]
        out += [f"### {name}", "",
                f"{section.get('status')}, {section.get('started')} to {section.get('finished')}"
                f" ({section.get('seconds', '?')} s); 1-minute load {start_load:.2f} at the "
                f"start (settled under {settle_facts.get('max_load')}: "
                f"{settle_facts.get('settled')}), {end_load:.2f} at the end; "
                f"power {json.dumps(context.get('power'))}"
                + (f"; {section['reason']}" if section.get("reason") else ""), ""]
        out += RENDERERS.get(name, lambda s: [])(section) + [""]
    judged = budgets(doc)
    if judged:
        out += ["### The plan's budgets", ""] + judged + [""]
    return "\n".join(out)


def render_criterion(section):
    out = ["| benchmark | median | 95% CI | throughput at the median |", "|---|---|---|---|"]
    for row in section["runs"]:
        out.append(f"| {row['id']} | {format_ns(row['median_ns'])} | "
                   f"{format_ns(row['ci_low_ns'], 4)} to {format_ns(row['ci_high_ns'], 4)} | "
                   f"{rate_text(row['throughput'], row['median_ns'])} |")
    return out


def render_pipeline(section):
    runs, params = section["runs"], section["params"]
    out = ["| RTT | " + " | ".join(f"depth {d}" for d in params["depth"]) + " |",
           "|---" * (len(params["depth"]) + 1) + "|"]
    for latency in params["latency"]:
        cells = []
        for depth in params["depth"]:
            rates = [r["mb_per_s"] for r in runs
                     if r["latency_ms"] == latency and r["depth"] == depth]
            cells.append(spread(rates, digits_for(rates)) if rates else "-")
        out.append(f"| {latency} ms | " + " | ".join(cells) + " |")
    count = len(runs) // max(1, len(params["latency"]) * len(params["depth"]))
    out += ["", f"MB/s, median of {count} runs and the range."]
    return out


def render_download_only(section):
    out = ["| binary | post GB | connections | decoded MB/s | CPU s per GB | cores | "
           "peak RSS MB | second-half RSS MB | runs | output |",
           "|---|---|---|---|---|---|---|---|---|---|"]
    keys = sorted({(r["gigabytes"], r["connections"], r["binary"]) for r in section["runs"]})
    for gigabytes, count, binary in keys:
        rows = [r for r in section["runs"] if (r["gigabytes"], r["connections"], r["binary"])
                == (gigabytes, count, binary)]
        out.append(f"| {binary} | {gigabytes:g} | {count} | "
                   f"{spread([r['mb_per_s'] for r in rows])} | "
                   f"{spread([r['cpu_s_per_gb'] for r in rows], 3)} | "
                   f"{spread([r['cores'] for r in rows], 3)} | "
                   f"{spread([r['peak_rss_mb'] for r in rows])} | "
                   f"{spread([r['second_half_rss_mb'] for r in rows])} | {len(rows)} | "
                   f"{ok_text(rows)} |")
    return out


def render_posts(section):
    return [f"- {r['post']}: " + (f"built in {r['seconds']:.0f} s" if r.get("built")
                                   else "up to date") for r in section["runs"]]


def render_compare(section):
    skipped = [f"- skipped {name}: {' / '.join(why.splitlines())}"
               for name, why in section.get("skipped", {}).items()]
    invalid = [r for r in section["runs"] if r.get("invalid")]
    if invalid:
        skipped.append(f"- {len(invalid)} runs left out as invalid: {invalid[0]['invalid']}")
    return skipped + ([""] if skipped else []) + [markdown_compare(section["runs"])]


def render_binary(section):
    out = ["| binary | commit | stripped MB | unstripped MB |", "|---|---|---|---|"]
    for row in section["runs"]:
        out.append(f"| {row['binary']} | `{row['commit'][:12]}` | "
                   f"{row['stripped_bytes'] / 1e6:.2f} | {row['bytes'] / 1e6:.2f} |")
    if "growth_bytes" in section:
        out += ["", f"Stripped growth: {section['growth_bytes'] / 1e6:.2f} MB (10^6 bytes)."]
    return out


def render_serve_idle(section):
    rows = [r for r in section["runs"] if not r.get("failed")]
    out = ["| | median (range) |", "|---|---|"]
    for label, key, digits in (
            ("idle RSS MB", "idle_rss_mb", 1), ("idle CPU % of one core", "idle_cpu_percent", 3),
            ("loaded RSS MB", "loaded_rss_mb", 1),
            ("loaded less idle MB", "loaded_minus_idle_mb", 2),
            ("loaded CPU % of one core", "loaded_cpu_percent", 3),
            ("seconds to add the jobs", "add_seconds", 2),
            ("peak RSS over the run MB", "peak_rss_mb", 1)):
        out.append(f"| {label} | {spread([r.get(key) for r in rows], digits)} |")
    failed = len(section["runs"]) - len(rows)
    out += ["", f"{len(rows)} runs" + (f", {failed} failed" if failed else "") + "; "
            f"{rows[0]['jobs'] if rows else '?'} jobs, {rows[0]['indexers'] if rows else '?'} "
            "indexers, one client on the live stream."]
    return out


def render_api(section):
    out = [f"- loaded {name}: {json.dumps(facts)}" for name, facts in
           section.get("loaded", {}).items()]
    out += [f"- skipped {name}: {why}" for name, why in section.get("skipped", {}).items()]
    polls = [r for r in section["runs"] if r.get("part") == "poll"]
    if polls:
        out += ["", "| target | queue p50 ms | queue p99 ms | history p50 ms | history p99 ms | "
                "CPU s per 1,000 polls | peak RSS MB | polls a round | errors | answer KB "
                "(queue, history) |", "|---|---|---|---|---|---|---|---|---|---|"]
        for name in dict.fromkeys(r["target"] for r in polls):
            rows = [r for r in polls if r["target"] == name]
            sizes = rows[-1]["answer_bytes"]
            out.append(
                f"| {name} | {spread([r['queue_ms']['p50'] for r in rows], 2)} | "
                f"{spread([r['queue_ms']['p99'] for r in rows], 2)} | "
                f"{spread([r['history_ms']['p50'] for r in rows], 2)} | "
                f"{spread([r['history_ms']['p99'] for r in rows], 2)} | "
                f"{spread([r['cpu_s_per_1000_polls'] for r in rows], 2)} | "
                f"{spread([r['peak_rss_mb'] for r in rows], 1)} | "
                f"{spread([r['polls'] for r in rows], 0)} | "
                f"{sum(r['errors'] for r in rows)} | "
                f"{sizes['queue'] / 1e3:.0f}, {sizes['history'] / 1e3:.0f} |")
    searches = [r for r in section["runs"] if r.get("part") == "search"]
    if searches:
        good = [r for r in searches if not r.get("failed")]
        out += ["", "| aggregate search | median (range) |", "|---|---|",
                f"| beyond the slowest indexer ms | "
                f"{spread([r['beyond_slowest_ms'] for r in good], 2)} |",
                f"| whole search ms | {spread([r['seconds'] * 1e3 for r in good], 1)} |",
                f"| slowest indexer alone ms | "
                f"{spread([r['slowest_direct_seconds'] * 1e3 for r in good], 1)} |",
                f"| transient RSS MB | {spread([r['transient_rss_mb'] for r in good], 2)} |",
                f"| items in the answer | {spread([r['items'] for r in good], 0)} |", "",
                f"{len(good)} searches of {len(searches)} answered 200, each over "
                f"{good[0]['indexers'] if good else '?'} indexers answering "
                f"{good[0]['delays_ms'] if good else '?'} ms late."]
    bursts = [r for r in section["runs"] if r.get("part") == "burst"]
    if bursts:
        good = [r for r in bursts if not r.get("failed")]
        out += ["", "| season-search burst | median (range) |", "|---|---|",
                f"| RSS over the RSS before MB | {spread([r['burst_rss_mb'] for r in good], 1)} |",
                f"| RSS before MB | {spread([r['rss_before_mb'] for r in good], 1)} |",
                f"| response cache MiB | {spread([cache_mib(r, 'responses') for r in good], 2)} |",
                f"| search cache MiB | {spread([cache_mib(r, 'searches') for r in good], 2)} |",
                f"| burst s | {spread([r['seconds'] for r in good], 2)} |", "",
                f"{len(good)} bursts of {len(bursts)} answered 200, each "
                f"{good[0]['searches'] if good else '?'} searches over "
                f"{good[0]['indexers'] if good else '?'} indexers with pages of "
                f"{good[0]['indexer_page_bytes'] / 1e3 if good else 0:.0f} KB."]
    return out


def cache_mib(row, cache):
    value = row.get("cache_bytes", {}).get(f'{{cache="{cache}"}}')
    return None if value is None else value / 2**20


def budgets(doc):
    """The plan's performance and footprint budgets, judged from a results file: every row
    names its number, its spread and pass or fail."""
    sections = doc.get("sections", {})
    out = ["| budget | limit | measured: median (range) | verdict |", "|---|---|---|---|"]

    def verdict(ok):
        return "pass" if ok else "FAIL"

    idle = [r for r in sections.get("serve-idle", {}).get("runs", []) if not r.get("failed")]
    if idle:
        rss = [r["idle_rss_mb"] for r in idle]
        cpu = [r["idle_cpu_percent"] for r in idle]
        extra = [r["loaded_minus_idle_mb"] for r in idle]
        out += [f"| Idle RSS | at most 20 MB | {spread(rss, 1)} MB | {verdict(max(rss) <= 20)} |",
                f"| Idle CPU | at most 0.2 % of one core | {spread(cpu, 3)} % | "
                f"{verdict(max(cpu) <= 0.2)} |",
                f"| {idle[0]['jobs']} waiting jobs | RSS at most idle + 5 MB | +{spread(extra, 2)}"
                f" MB | {verdict(max(extra) <= 5)} |"]
    runs = [r for r in measured(sections.get("compare", {}).get("runs", []))
            if not r.get("failed")]
    for scenario in [s for s in SCENARIOS if any(r["scenario"] == s for r in runs)]:
        side = {name: [r for r in runs if r["scenario"] == scenario and r["downloader"] == name]
                for name in ("fusenet", "fusenet-serve", "sabnzbd", "nzbget")}
        if not side["fusenet-serve"] or not side["fusenet"]:
            continue
        for key, label, unit in (("wall", "wall", "s"), ("cpu", "CPU", "s")):
            cli = statistics.median(r[key] for r in side["fusenet"])
            serve = [r[key] for r in side["fusenet-serve"]]
            ratio = statistics.median(serve) / cli
            out.append(f"| {scenario}: {label} through the API | within 3 % of the CLI's "
                       f"{cli:.2f} {unit} | {spread(serve, 2)} {unit}, "
                       f"{(ratio - 1) * 100:+.1f} % | {verdict(ratio <= 1.03)} |")
        cli = statistics.median(r["peak_rss_mb"] for r in side["fusenet"])
        serve = [r["peak_rss_mb"] for r in side["fusenet-serve"]]
        out.append(f"| {scenario}: peak RSS through the API | at most the CLI's {cli:.1f} + 10 "
                   f"MB | {spread(serve, 1)} MB | {verdict(statistics.median(serve) <= cli + 10)} |")
        for key, label in (("wall", "wall"), ("cpu", "CPU"), ("peak_rss_mb", "peak RSS")):
            rivals = [r[key] for name in ("sabnzbd", "nzbget") for r in side[name]]
            if not rivals:
                continue
            worst = max(r[key] for r in side["fusenet-serve"])
            out.append(f"| {scenario}: {label}, every run better than SABnzbd and NZBGet | "
                       f"below their best, {min(rivals):.1f} | worst run {worst:.1f} | "
                       f"{verdict(worst < min(rivals))} |")
    api = sections.get("api", {}).get("runs", [])
    polls = [r for r in api if r.get("part") == "poll" and r["target"] == "fusenet-serve"]
    if polls:
        for name in ("queue", "history"):
            p99 = [r[f"{name}_ms"]["p99"] for r in polls]
            out.append(f"| Sonarr poll, {name}: p99 | under 25 ms | {spread(p99, 2)} ms | "
                       f"{verdict(max(p99) < 25)} |")
        others = [f"{name} {spread([r['cpu_s_per_1000_polls'] for r in api if r.get('part') == 'poll' and r['target'] == name], 2)}"
                  for name in dict.fromkeys(r["target"] for r in api if r.get("part") == "poll")]
        out.append(f"| Sonarr poll: CPU s per 1,000 polls | reported | {'; '.join(others)} | "
                   "reported |")
    searches = [r for r in api if r.get("part") == "search" and not r.get("failed")]
    if searches:
        beyond = [r["beyond_slowest_ms"] for r in searches]
        transient = [r["transient_rss_mb"] for r in searches]
        out += [f"| Aggregate search: time beyond the slowest indexer | under 10 ms | "
                f"{spread(beyond, 2)} ms | {verdict(statistics.median(beyond) < 10)} "
                f"(median; worst {max(beyond):.1f}) |",
                f"| Aggregate search: transient RSS | under 5 MB | {spread(transient, 2)} MB | "
                f"{verdict(max(transient) < 5)} |"]
    bursts = [r for r in api if r.get("part") == "burst" and not r.get("failed")]
    if bursts:
        extra = [r["burst_rss_mb"] for r in bursts]
        cache = [cache_mib(r, "responses") for r in bursts]
        out.append(f"| Season-search burst: RSS | at most idle + 20 MB | +{spread(extra, 1)} MB | "
                   f"{verdict(max(extra) <= 20)} |")
        if None not in cache:
            out.append(f"| Season-search burst: shared cache | at most 8 MiB | "
                       f"{spread(cache, 2)} MiB | {verdict(max(cache) <= 8)} |")
    binary = sections.get("binary", {})
    if "growth_bytes" in binary:
        growth = binary["growth_bytes"] / 1e6
        out.append(f"| Binary: stripped growth | at most 6 MB | {growth:.2f} MB (one build) | "
                   f"{verdict(growth <= 6)} |")
    return out if len(out) > 2 else []


RENDERERS = {"binary": render_binary, "criterion": render_criterion,
             "pipeline": render_pipeline, "cpu": render_download_only,
             "memory": render_download_only, "posts": render_posts, "compare": render_compare,
             "overlap": render_overlap, "api": render_api, "serve-idle": render_serve_idle}


def metrics(doc):
    """Every number `diff` compares: name -> (median, low, high, what the range is, runs)."""
    found = {}
    sections = doc.get("sections", {})

    def add(name, values):
        values = [v for v in values if v is not None]
        if values:
            found[name] = (statistics.median(values), min(values), max(values),
                           f"range of {len(values)}", len(values))

    for row in sections.get("criterion", {}).get("runs", []):
        found[f"criterion {row['id']} ns"] = (row["median_ns"], row["ci_low_ns"],
                                              row["ci_high_ns"], "95% CI", None)
    pipeline = sections.get("pipeline", {}).get("runs", [])
    for key in sorted({(r["latency_ms"], r["depth"]) for r in pipeline}):
        add(f"pipeline {key[0]} ms depth {key[1]} MB/s",
            [r["mb_per_s"] for r in pipeline if (r["latency_ms"], r["depth"]) == key])
    for section_name in ("cpu", "memory"):
        runs = sections.get(section_name, {}).get("runs", [])
        for key in sorted({(r["binary"], r["gigabytes"], r["connections"]) for r in runs}):
            rows = [r for r in runs if (r["binary"], r["gigabytes"], r["connections"]) == key]
            prefix = f"{section_name} {key[0]} {key[1]:g} GB {key[2]} conn"
            add(f"{prefix} CPU s/GB", [r["cpu_s_per_gb"] for r in rows])
            add(f"{prefix} peak RSS MB", [r["peak_rss_mb"] for r in rows])
    runs = [r for r in measured(sections.get("compare", {}).get("runs", []))
            if not r.get("failed")]
    for key in sorted({(r["scenario"], r["downloader"]) for r in runs}):
        rows = [r for r in runs if (r["scenario"], r["downloader"]) == key]
        add(f"compare {key[0]} {key[1]} total s", [r["wall"] for r in rows])
        add(f"compare {key[0]} {key[1]} CPU s", [r["cpu"] for r in rows])
        add(f"compare {key[0]} {key[1]} peak RSS MB", [r["peak_rss_mb"] for r in rows])
        add(f"compare {key[0]} {key[1]} after the download s",
            [(r.get("stages") or {}).get("after_download") for r in rows])
    runs = [r for r in measured(sections.get("overlap", {}).get("runs", []))
            if not r.get("failed")]
    for name in sorted({r["downloader"] for r in runs}):
        rows = [r for r in runs if r["downloader"] == name]
        add(f"overlap {name} both done s", [r["wall"] for r in rows])
        add(f"overlap {name} first done s", [r["first_end"] for r in rows])
        add(f"overlap {name} CPU s", [r["cpu"] for r in rows])
        add(f"overlap {name} peak RSS MB", [r["peak_rss_mb"] for r in rows])
    return found


def diff(old, new):
    before, after = metrics(old), metrics(new)
    out = ["| metric | old median (range) | new median (range) | change | verdict |",
           "|---|---|---|---|---|"]
    for name in [n for n in before if n in after] + [n for n in after if n not in before]:
        if name not in before:
            out.append(f"| {name} | - | {after[name][0]:.4g} | | only in new |")
            continue
        (m0, lo0, hi0, what0, n0), (m1, lo1, hi1, what1, n1) = before[name], after[name]
        change = (m1 - m0) / m0 * 100 if m0 else float("nan")
        if min(n or 3 for n in (n0, n1)) < 3:
            verdict = "too few runs to tell"
        elif lo1 <= hi0 and lo0 <= hi1:
            verdict = "ranges overlap: no difference shown"
        else:
            verdict = "ranges apart: measured difference"
        out.append(f"| {name} | {m0:.4g} ({lo0:.4g} to {hi0:.4g}, {what0}) | "
                   f"{m1:.4g} ({lo1:.4g} to {hi1:.4g}, {what1}) | {change:+.1f}% | {verdict} |")
    out += [f"| {name} | {before[name][0]:.4g} | - | | only in old |"
            for name in before if name not in after]
    return "\n".join(out)


# ---------------------------------------------------------------------------------------------
# Commands

SECTION_RUNNERS = {"binary": section_binary, "criterion": section_criterion,
                   "pipeline": section_pipeline, "cpu": section_cpu, "memory": section_memory,
                   "posts": section_posts, "compare": section_compare,
                   "overlap": section_overlap, "api": section_api,
                   "serve-idle": section_serve_idle}

SECTION_PARAMS = {
    "binary": ("binary_base",),
    "criterion": (),
    "pipeline": ("latency", "depth", "articles", "rounds"),
    "cpu": ("cpu_gigabytes", "cpu_connections", "rate", "rounds", "server_threads"),
    "memory": ("memory_gigabytes", "memory_connections", "rounds", "server_threads"),
    "posts": (),
    "compare": ("scenario", "downloader", "connections", "rounds", "warmup", "server_threads",
                "slow"),
    "overlap": ("connections", "rounds", "warmup", "server_threads", "overlap_slow"),
    "api": ("api_parts", "api_targets", "queue_jobs", "queue_segments", "history_rows", "polls",
            "poll_every", "poll_seconds", "search_indexers", "searches", "burst_indexers", "burst_searches",
            "rounds"),
    "serve-idle": ("idle_indexers", "idle_seconds", "queue_jobs", "queue_segments", "rounds"),
}


def command_suite(args):
    chosen = [s for s in (args.only or SECTIONS) if s not in (args.skip or ())]
    for path in (args.data, args.scratch):
        Path(path).mkdir(parents=True, exist_ok=True)
    results = Results(args.results)
    log("results go to", results.path)
    fusenet, serve, indexer = build_current("criterion" in chosen)
    base = None
    if args.base_rev:
        base = build_base(args.base_rev, Path(args.scratch))
    elif args.base_binary:
        base = (Path(args.base_binary), os.environ.get("FUSENET_BASE_LABEL", "unknown"))
    kit = Kit(fusenet, serve, indexer, base)
    for name, path in kit.tools.items():
        log(f"{name}: {path or 'not found'}")
    results.doc.update(machine=machine(args.data), versions=versions(kit))
    log("power:", json.dumps(power()))
    results.doc["invocations"].append({"started": now(), "argv": sys.argv[1:],
                                       "sections": chosen})
    results.save()
    suite_started = time.monotonic()
    for name in chosen:
        context = {"settle": settle(args.max_load, args.settle_timeout), "power": power()}
        params = {key: getattr(args, key) for key in SECTION_PARAMS[name]}
        section = results.start(name, params, context)
        log("section", name, "load", f"{context['settle']['load'][0]:.2f}")
        started = time.monotonic()
        try:
            SECTION_RUNNERS[name](args, kit, results, section)
        except RunFailed as error:
            log(f"section {name} failed: {error}")
            results.finish(section, "failed", str(error))
            continue
        except BaseException as error:
            results.finish(section, "failed", f"{type(error).__name__}: {error}")
            raise
        section["seconds"] = round(time.monotonic() - started, 1)
        results.finish(section, "done")
    results.doc["invocations"][-1]["seconds"] = round(time.monotonic() - suite_started, 1)
    results.save()
    log("wrote", results.path)
    print(report(results.doc))


def command_report(args):
    print(report(json.loads(Path(args.results).read_text())))


def command_diff(args):
    print(diff(json.loads(Path(args.old).read_text()), json.loads(Path(args.new).read_text())))


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    commands = parser.add_subparsers(dest="command", required=True)

    suite = commands.add_parser(
        "suite", help="the whole recipe: criterion, pipeline, cpu, memory, posts, compare",
        formatter_class=argparse.ArgumentDefaultsHelpFormatter)
    suite.add_argument("--data", default=str(BENCH_DIR / "data"),
                       help="where the comparison's posts are kept between runs")
    suite.add_argument("--scratch", default=str(BENCH_DIR / "scratch"),
                       help="where runs write; emptied run by run")
    suite.add_argument("--results", default=str(
        BENCH_DIR / "results" / f"{time.strftime('%Y%m%d-%H%M%S')}.json"),
        help="the JSON file every run is written to as it finishes; an existing one is "
        "added to, a section run again replacing its old entry")
    suite.add_argument("--only", nargs="+", choices=SECTIONS, help="run only these sections")
    suite.add_argument("--skip", nargs="+", choices=SECTIONS, help="leave these sections out")
    suite.add_argument("--base-rev", help="also measure fusenet built at this git revision, "
                       "as fusenet-base, in the cpu and compare sections")
    suite.add_argument("--base-binary", help="a fusenet binary to use as fusenet-base")
    suite.add_argument("--max-load", type=float, default=1.0,
                       help="wait before each section until the 1-minute load is under this")
    suite.add_argument("--settle-timeout", type=float, default=900,
                       help="seconds to wait for the load before going on anyway")
    suite.add_argument("--rounds", type=int, default=5,
                       help="measured runs per side in pipeline, cpu, memory and compare")
    suite.add_argument("--server-threads", type=int, default=8)
    suite.add_argument("--latency", type=int, nargs="+", default=[0, 20, 100])
    suite.add_argument("--depth", type=int, nargs="+", default=[1, 2, 4, 8, 16])
    suite.add_argument("--articles", type=int, default=150)
    suite.add_argument("--cpu-gigabytes", type=float, default=6)
    suite.add_argument("--cpu-connections", type=int, nargs="+", default=[1, 20, 50])
    suite.add_argument("--rate", default="115MB/s", help="the cpu section's download rate")
    suite.add_argument("--memory-gigabytes", type=float, nargs="+", default=[5, 50])
    suite.add_argument("--memory-connections", type=int, default=50)
    suite.add_argument("--scenario", nargs="+", choices=list(SCENARIOS), default=list(SCENARIOS))
    suite.add_argument("--downloader", nargs="+", choices=list(DOWNLOADERS),
                       default=["fusenet", "fusenet-base", "fusenet-serve", "fusenet-serve-base",
                                "sabnzbd", "nzbget"])
    suite.add_argument("--connections", type=int, default=20)
    suite.add_argument("--warmup", type=int, default=1,
                       help="discarded rounds before the measured ones; each downloader runs "
                       "once per round, and the first also fills the server's cache")
    suite.add_argument("--slow", type=int, help="pace each server session to this many bytes "
                       "per second, so the link carries this times --connections in all")
    suite.add_argument("--overlap-jobs", type=int, default=2,
                       help="the overlap section's queued copies of the missing post")
    suite.add_argument("--overlap-slow", type=int, default=25_000_000,
                       help="the overlap section paces each server session to this many bytes "
                            "a second, so a download lasts about as long as a repair")
    suite.add_argument("--binary-base", default="ef15455",
                       help="the binary section's base: main when the web server plan landed")
    suite.add_argument("--queue-jobs", type=int, default=1000,
                       help="jobs waiting in the paused queue in api and serve-idle")
    suite.add_argument("--queue-segments", type=int, default=100,
                       help="articles in each of those jobs' NZB")
    suite.add_argument("--history-rows", type=int, default=10_000)
    suite.add_argument("--api-parts", nargs="+", choices=("poll", "search", "burst"),
                       default=["poll", "search", "burst"])
    suite.add_argument("--api-targets", nargs="+", choices=("fusenet-serve", "sabnzbd", "nzbget"),
                       default=["fusenet-serve", "sabnzbd", "nzbget"])
    suite.add_argument("--polls", type=int, default=1000, help="Sonarr polls per target a round")
    suite.add_argument("--poll-every", type=float, default=0.05)
    suite.add_argument("--poll-seconds", type=float, default=120,
                       help="no poll of a round starts after this many seconds")
    suite.add_argument("--search-indexers", type=int, default=5)
    suite.add_argument("--searches", type=int, default=20, help="aggregate searches a round")
    suite.add_argument("--burst-indexers", type=int, default=8)
    suite.add_argument("--burst-searches", type=int, default=20)
    suite.add_argument("--idle-indexers", type=int, default=5)
    suite.add_argument("--idle-seconds", type=float, default=60)

    report_parser = commands.add_parser("report", help="the Markdown tables of a results file")
    report_parser.add_argument("results")

    diff_parser = commands.add_parser("diff", help="per-metric medians and ranges of two "
                                      "results files, and whether the ranges overlap")
    diff_parser.add_argument("old")
    diff_parser.add_argument("new")

    args = parser.parse_args()
    {"suite": command_suite, "report": command_report, "diff": command_diff}[args.command](args)


if __name__ == "__main__":
    main()
