#!/usr/bin/env python3
"""Times par2cmdline-turbo's `par2 repair` against this crate's `repair` example on one large set.

Usage: python3 -I par2_turbo_compare.py <scratch directory> [runs] [GiB]

Defaults: 3 runs of each command, 10 GiB. The set is ten random files, 5 MiB slices (2048 for
10 GiB), 128 recovery blocks (6.25%) made by turbo, and 5% of the slices zeroed before every
run, spread over every file. The scratch directory must be empty or new; it holds the set plus
its recovery data (about 1.07x the set size) and is deleted at the end.

Both commands do the same work: verify every file, rebuild the lost slices, verify again. Both
read the files from the page cache (the machine needs enough RAM to hold the set). Runs alternate
between the commands so that drift in machine load hits both. Each run's wall time, CPU time
(user + system of the child) and the load average before it are printed; the medians, the
spread and the ratio come last.

Environment: TURBO (default ~/.local/opt/par2cmdline-turbo-1.5.0/par2), FUSENET_REPAIR (default
target/release/examples/repair under the repository; build it with
`cargo build --release -p fusenet-par2 --example repair`), FUSENET_ARGS (extra arguments for it,
for example `--memory-mib 2048`).
"""
import os
import resource
import shutil
import statistics
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.realpath(__file__))
TURBO = os.environ.get("TURBO", os.path.expanduser("~/.local/opt/par2cmdline-turbo-1.5.0/par2"))
OURS = os.environ.get(
    "FUSENET_REPAIR", os.path.join(HERE, "../../../target/release/examples/repair")
)
OURS_ARGS = os.environ.get("FUSENET_ARGS", "").split()
MIB = 1024 * 1024
FILES, SLICE, RECOVERY, DAMAGE = 10, 5 * MIB, 128, 0.05


def child_cpu():
    r = resource.getrusage(resource.RUSAGE_CHILDREN)
    return r.ru_utime + r.ru_stime


def timed(cmd, cwd):
    load = os.getloadavg()[0]
    cpu = child_cpu()
    started = time.perf_counter()
    proc = subprocess.run(cmd, cwd=cwd, capture_output=True)
    wall = time.perf_counter() - started
    assert proc.returncode == 0, (cmd, proc.stdout.decode()[-2000:], proc.stderr.decode()[-2000:])
    return wall, child_cpu() - cpu, load, proc.stdout.decode()


def main():
    scratch = os.path.realpath(sys.argv[1])
    runs = int(sys.argv[2]) if len(sys.argv) > 2 else 3
    gib = float(sys.argv[3]) if len(sys.argv) > 3 else 10
    os.makedirs(scratch, exist_ok=True)
    assert not os.listdir(scratch), "scratch directory must be empty"
    file_size = int(gib * 1024 * MIB / FILES) // SLICE * SLICE
    names = [f"part{i:02}.bin" for i in range(FILES)]
    print(f"turbo: {subprocess.run([TURBO, '-V'], capture_output=True).stdout.decode().strip()}")
    print(f"set: {FILES} files of {file_size / MIB:.0f} MiB, {SLICE // MIB} MiB slices")

    started = time.perf_counter()
    for name in names:
        with open(os.path.join(scratch, name), "wb") as f:
            for _ in range(file_size // (64 * MIB)):
                f.write(os.urandom(64 * MIB))
            f.write(os.urandom(file_size % (64 * MIB)))
    print(f"generate: {time.perf_counter() - started:.1f} s")
    wall, cpu, _, _ = timed(
        [TURBO, "c", f"-s{SLICE}", f"-c{RECOVERY}", "-n8", "-q", "set.par2", *names], scratch
    )
    print(f"turbo create: {wall:.1f} s")

    per_file = file_size // SLICE
    slices = FILES * per_file
    lost = int(slices * DAMAGE)
    damaged = [i * slices // lost + 3 for i in range(lost)]
    assert len(set(damaged)) == lost and max(damaged) < slices
    pristine = {}
    for g in damaged:
        with open(os.path.join(scratch, names[g // per_file]), "rb") as f:
            f.seek((g % per_file) * SLICE)
            pristine[g] = f.read(SLICE)
    print(f"damage: {lost} of {slices} slices ({DAMAGE:.0%}), {RECOVERY} recovery blocks")

    def damage():
        for g in damaged:
            with open(os.path.join(scratch, names[g // per_file]), "r+b") as f:
                f.seek((g % per_file) * SLICE)
                f.write(bytes(SLICE))

    def check():
        for g in damaged:
            with open(os.path.join(scratch, names[g // per_file]), "rb") as f:
                f.seek((g % per_file) * SLICE)
                assert f.read(SLICE) == pristine[g], f"slice {g} not restored"
        for stale in os.listdir(scratch):
            if stale.endswith(".1"):
                os.remove(os.path.join(scratch, stale))

    commands = {
        "turbo": [TURBO, "r", "-q", "set.par2"],
        "fusenet": [OURS, scratch, *OURS_ARGS],
    }
    results = {label: [] for label in commands}
    for run in range(runs):
        for label, cmd in commands.items():
            damage()
            wall, cpu, load, out = timed(cmd, scratch)
            check()
            results[label].append(wall)
            print(f"run {run} {label:8} wall {wall:6.2f} s  cpu {cpu:7.2f} s  load {load:5.1f}")
            if label == "fusenet" and run == 0:
                print("  " + out.strip().replace("\n", "\n  "))

    print()
    for label, times in results.items():
        print(
            f"{label:8} median {statistics.median(times):6.2f} s  "
            f"min {min(times):6.2f}  max {max(times):6.2f}  ({runs} runs)"
        )
    ratio = statistics.median(results["fusenet"]) / statistics.median(results["turbo"])
    print(f"fusenet / turbo: {ratio:.2f}x")
    shutil.rmtree(scratch)


if __name__ == "__main__":
    main()
