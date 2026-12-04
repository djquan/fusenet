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
import datetime
import hashlib
import http.client
import json
import os
import platform
import random
import shutil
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
SECTIONS = ("criterion", "pipeline", "cpu", "memory", "posts", "compare")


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

    def __init__(self, fusenet, serve, base=None):
        self.fusenet, self.serve, self.base = fusenet, serve, base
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
                    "-p", "fusenet-testserver", "--example", "serve", "--bin", "fusenet"],
                   cwd=REPO, check=True)
    if criterion:
        log("compiling the criterion benches")
        subprocess.run(["cargo", "bench", "--no-run", "--quiet", "--workspace",
                        *[f"--bench={name}" for name in CRITERION_BENCHES]], cwd=REPO, check=True)
    target = target_dir()
    return target / "release/fusenet", target / "release/examples/serve"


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
        line = self.process.stdout.readline().strip()
        if not line.startswith("listening "):
            self.process.kill()
            raise RunFailed(f"serve did not start: {line!r}")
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
POSTS = {
    "stored": {"files": [("feature.mkv", 9_600_000_000, "random", 1),
                         ("extras.mkv", 400_000_000, "random", 2)],
               "rar": ["-ma5", "-m0", "-v500m"], "recovery_percent": 8},
    "compressed": {"files": [("logs.txt", 4_000_000_000, "text", 3)],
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
                              every=0.25)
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

    def __init__(self, kit, run_dir, port, connections):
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
            "DestDir": str(main / "dst"),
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

    def run(self, nzb):
        stderr = tempfile.TemporaryFile()
        self.process = subprocess.Popen([str(self.kit.tools["nzbget"]), "-c", str(self.conf),
                                         "-s"], stdout=stderr, stderr=subprocess.STDOUT,
                                        env=dict(os.environ, LIBC_FATAL_STDERR_="1"))
        sampler = None
        try:
            wait_until("the NZBGet API", lambda: self.rpc("version"), 60, self.process, stderr)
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

            item = wait_until("NZBGet to finish", finished, 7200, self.process, stderr,
                              every=0.25)
            wall = time.monotonic() - started
        finally:
            if sampler:
                sampler.stop()
            try:
                self.rpc("shutdown")
            except (OSError, http.client.HTTPException):
                pass
            total_cpu = reap(self.process, timeout=60)[0]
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


DOWNLOADERS = {d.name: d for d in (Fusenet, FusenetBase, FusenetNoDirect, Sabnzbd, Nzbget)}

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
    if row["downloader"].startswith("fusenet"):
        parts = [f"{key} {stages[key]:.2f}" for key in ("download", "verify", "repair",
                                                        "extract") if stages.get(key)]
        if stages.get("direct_unpack"):
            parts.append("direct unpack")
        return ", ".join(parts)
    if row["downloader"] == "sabnzbd":
        return f"download {stages.get('download')}, post-processing {stages.get('postproc')}"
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


RENDERERS = {"criterion": render_criterion, "pipeline": render_pipeline,
             "cpu": render_download_only, "memory": render_download_only,
             "posts": render_posts, "compare": render_compare}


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

SECTION_RUNNERS = {"criterion": section_criterion, "pipeline": section_pipeline,
                   "cpu": section_cpu, "memory": section_memory, "posts": section_posts,
                   "compare": section_compare}

SECTION_PARAMS = {
    "criterion": (),
    "pipeline": ("latency", "depth", "articles", "rounds"),
    "cpu": ("cpu_gigabytes", "cpu_connections", "rate", "rounds", "server_threads"),
    "memory": ("memory_gigabytes", "memory_connections", "rounds", "server_threads"),
    "posts": (),
    "compare": ("scenario", "downloader", "connections", "rounds", "warmup", "server_threads",
                "slow"),
}


def command_suite(args):
    chosen = [s for s in (args.only or SECTIONS) if s not in (args.skip or ())]
    for path in (args.data, args.scratch):
        Path(path).mkdir(parents=True, exist_ok=True)
    results = Results(args.results)
    log("results go to", results.path)
    fusenet, serve = build_current("criterion" in chosen)
    base = None
    if args.base_rev:
        base = build_base(args.base_rev, Path(args.scratch))
    elif args.base_binary:
        base = (Path(args.base_binary), os.environ.get("FUSENET_BASE_LABEL", "unknown"))
    kit = Kit(fusenet, serve, base)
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
                       default=["fusenet", "fusenet-base", "sabnzbd", "nzbget"])
    suite.add_argument("--connections", type=int, default=20)
    suite.add_argument("--warmup", type=int, default=1,
                       help="discarded rounds before the measured ones; each downloader runs "
                       "once per round, and the first also fills the server's cache")
    suite.add_argument("--slow", type=int, help="pace each server session to this many bytes "
                       "per second, so the link carries this times --connections in all")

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
