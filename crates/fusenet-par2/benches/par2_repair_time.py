#!/usr/bin/env python3
"""Times `par2 repair` on the same shape as benches/repair.rs: eight 32 MiB files, 1 MiB slices,
16 recovery blocks, 13 slices zeroed.

Usage: python3 -I par2_repair_time.py <scratch directory> [runs]

The scratch directory must be empty or new; it holds about 1.1 GiB while the script runs. The
input bytes are random (the repair cost does not depend on them). Each run restores the damaged
files first and times only `par2 repair`, once with its defaults (it keeps a backup copy of each
damaged file) and once with --in-place, which is closest to what the crate does.
"""
import os
import shutil
import statistics
import subprocess
import sys
import time

PAR2 = os.environ.get("PAR2", "par2")
MIB = 1024 * 1024
FILES, FILE_SIZE, DAMAGED = 8, 32 * MIB, 13
SLICES = FILES * FILE_SIZE // MIB


def main():
    scratch = os.path.realpath(sys.argv[1])
    runs = int(sys.argv[2]) if len(sys.argv) > 2 else 5
    os.makedirs(scratch, exist_ok=True)
    assert not os.listdir(scratch), "scratch directory must be empty"
    names = [f"part{i}.bin" for i in range(FILES)]
    for name in names:
        with open(os.path.join(scratch, name), "wb") as f:
            f.write(os.urandom(FILE_SIZE))
    started = time.perf_counter()
    subprocess.run(
        [PAR2, "c", "-s1048576", "-c16", "-n4", "-B", scratch, "-q", "set.par2", *names],
        cwd=scratch, check=True, capture_output=True,
    )
    print(f"par2 create: {time.perf_counter() - started:.2f} s")

    pristine = {n: open(os.path.join(scratch, n), "rb").read() for n in names}
    per_file = FILE_SIZE // MIB
    damaged = [i * (SLICES // DAMAGED) + 3 for i in range(DAMAGED)]

    def damage():
        for name in names:
            open(os.path.join(scratch, name), "wb").write(pristine[name])
        for g in damaged:
            with open(os.path.join(scratch, names[g // per_file]), "r+b") as f:
                f.seek((g % per_file) * MIB)
                f.write(bytes(MIB))
        for stale in os.listdir(scratch):
            if stale.endswith(".1"):
                os.remove(os.path.join(scratch, stale))

    for label, extra in (("defaults", []), ("--in-place", ["-i"])):
        times = []
        for _ in range(runs):
            damage()
            started = time.perf_counter()
            proc = subprocess.run(
                [PAR2, "r", *extra, "-B", scratch, "-q", "set.par2"],
                cwd=scratch, capture_output=True,
            )
            times.append(time.perf_counter() - started)
            assert proc.returncode == 0, proc.stdout.decode()
            for name in names:
                assert open(os.path.join(scratch, name), "rb").read() == pristine[name]
        mb = FILES * FILE_SIZE / 1e6
        print(
            f"par2 repair {label}: median {statistics.median(times):.2f} s "
            f"(min {min(times):.2f}, max {max(times):.2f}, {runs} runs), "
            f"{mb / statistics.median(times):.0f} MB/s of input"
        )
    shutil.rmtree(scratch)


if __name__ == "__main__":
    main()
