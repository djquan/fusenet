#!/usr/bin/env python3
"""Makes a randomized corpus of RAR 4 archives for an opt-in differential run against unrar.

Usage: python3 -I rar4-campaign.py <repo-root> <out-dir> <seed> <count>

Each case is a directory `<out-dir>/s<seed>-<n>/` holding the archive volumes and the SHA-256 of
every file `unrar` extracts from them (`expected.sha256`), and a file `<out-dir>/s<seed>-<n>.args`
with the `rar` switches. The inputs are the generators of make-fixtures.py with random sizes and
labels; the switches vary the method, dictionary, solid mode, volume size, PPMd order and memory,
and the filter modules. Cases that rar or unrar refuse are dropped. Then run

    FUSENET_RAR4_CAMPAIGN=<out-dir> cargo test -p fusenet-rar --release --lib -- --ignored campaign

Needs rar 6.24 and unrar 7.23 at the paths make-fixtures.py documents.
"""
import hashlib
import importlib.util
import os
import random
import shutil
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True
HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("make_fixtures", os.path.join(HERE, "make-fixtures.py"))
mf = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mf)

KINDS = ["prose", "x86", "pcm", "rgb", "table", "rec16", "random", "zeros", "mixed", "runs"]
SIZES = [100, 3000, 40000, 150000, 400000, 900000]


def content(rnd: random.Random, kind: str, size: int, label: str) -> bytes:
    if kind == "prose":
        return mf.prose(max(10, size // 7), label)[:size]
    if kind == "x86":
        return mf.x86_code(size, label, rnd.choice([0, 0, 24, 100]))
    if kind == "pcm":
        return mf.pcm16(size, label)
    if kind == "rgb":
        width = rnd.choice([16, 64, 100, 257])
        return mf.rgb_bitmap(width, max(1, size // (3 * width)), label)
    if kind == "table":
        return mf.records32(max(1, size // 16), label)
    if kind == "rec16":
        return mf.records16(max(1, size // 16), label)
    if kind == "random":
        return mf.stream(label, size)
    if kind == "zeros":
        return bytes(size)
    if kind == "mixed":
        return mf.mixed(label)[:size]
    out = bytearray()
    runs = random.Random(label)
    while len(out) < size:
        out += bytes([runs.randrange(256)]) * runs.choice([1, 2, 5, 30, 300, 3000])
    return bytes(out[:size])


def switches(rnd: random.Random) -> list:
    args = ["-ma4", f"-m{rnd.randint(1, 5)}", "-ep"]
    if rnd.random() < 0.5:
        args.append("-md" + rnd.choice(["64k", "128k", "256k", "512k", "1024k", "2048k", "4096k"]))
    if rnd.random() < 0.4:
        args.append("-s")
    if rnd.random() < 0.3:
        args.append("-ds")
    if rnd.random() < 0.3:
        args.append(f"-v{rnd.choice([8, 20, 64])}k")
    mode = rnd.random()
    if mode < 0.25:
        args.append(rnd.choice(["-mct+", "-mct", f"-mc{rnd.randint(2, 63)}:{rnd.choice([1, 2, 8, 32])}t+"]))
    elif mode < 0.55:
        modules = ["-mce+", "-mcc+", f"-mc{rnd.randint(1, 8)}a+", f"-mc{rnd.randint(1, 8)}d+",
                   "-mce-", "-mcd-", "-mca-", "-mcc-"]
        args += rnd.sample(modules, rnd.randint(1, 3))
    return args


def first_volume(case: str) -> str:
    names = os.listdir(case)
    for candidate in ("archive.rar", "archive.part1.rar", "archive.part01.rar", "archive.part001.rar"):
        if candidate in names:
            return os.path.join(case, candidate)
    raise SystemExit(f"no first volume in {case}: {sorted(names)}")


def main() -> None:
    repo, out, seed, count = sys.argv[1], sys.argv[2], int(sys.argv[3]), int(sys.argv[4])
    rar, unrar = mf.RAR6, mf.UNRAR7
    rnd = random.Random(seed)
    os.makedirs(out, exist_ok=True)
    for n in range(count):
        case = os.path.join(out, f"s{seed}-{n:03d}")
        shutil.rmtree(case, ignore_errors=True)
        os.makedirs(case)
        with tempfile.TemporaryDirectory() as work:
            names = []
            for j in range(rnd.choice([1, 1, 2, 3, 4])):
                size = int(rnd.choice(SIZES) * rnd.uniform(0.3, 1.3))
                name = f"f{j}.{rnd.choice(['txt', 'bin', 'dat', 'exe', 'wav', 'bmp'])}"
                with open(os.path.join(work, name), "wb") as f:
                    f.write(content(rnd, rnd.choice(KINDS), size, f"{seed}-{n}-{j}"))
                names.append(name)
            args = switches(rnd)
            run = subprocess.run([rar, "a", *args, os.path.join(case, "archive.rar"), *names],
                                 cwd=work, capture_output=True)
            if run.returncode != 0:
                shutil.rmtree(case)
                continue
        with tempfile.TemporaryDirectory() as extracted:
            run = subprocess.run([unrar, "x", "-idq", "-y", first_volume(case), extracted + "/"],
                                 capture_output=True)
            if run.returncode != 0:
                shutil.rmtree(case)
                continue
            lines = []
            for base, _, files in os.walk(extracted):
                for name in files:
                    path = os.path.join(base, name)
                    with open(path, "rb") as f:
                        digest = hashlib.sha256(f.read()).hexdigest()
                    lines.append(f"{digest}  {os.path.relpath(path, extracted)}\n")
        with open(os.path.join(case, "expected.sha256"), "w") as f:
            f.writelines(sorted(lines))
        with open(case + ".args", "w") as f:
            f.write(" ".join(args) + "\n")
    print(f"seed {seed}: cases in {out}")


main()
