#!/usr/bin/env python3
"""Writes seed inputs for the rar4_unpack fuzz target from the RAR 4 fixtures.

Usage: python3 -I make-fuzz-seeds.py <repo-root> <corpus-dir>

Each compressed, unencrypted entry becomes one seed in the target's input format (see
fuzz/fuzz_targets/rar4_unpack.rs): a parameter byte, the unpacked size, the packed bytes. Solid
runs become two-entry seeds, the second entry solid, with both halves padded to one length because
the target splits its input in the middle.
"""
import os
import struct
import sys

SIGNATURE = b"Rar!\x1a\x07\x00"
MAX_SIZE = (1 << 22) - 1


def volumes_of(case_dir):
    volumes = []
    for name in sorted(os.listdir(case_dir)):
        if name == "expected.sha256":
            continue
        with open(os.path.join(case_dir, name), "rb") as f:
            data = f.read()
        if not data.startswith(SIGNATURE):
            return None
        volumes.append(data)
    return volumes


def entries_of(volumes):
    """(unpacked size, method, dictionary step, solid, packed bytes) per entry, parts joined."""
    parsed = []
    for data in volumes:
        pos, number, files = 7, 0, []
        while pos < len(data):
            _, kind, flags, size = struct.unpack_from("<HBHH", data, pos)
            add = 0
            if kind == 0x74:
                pack, unpacked, _, _, _, _, method = struct.unpack_from("<IIBIIBB", data, pos + 7)
                if flags & 0x04:
                    return None
                start = pos + size
                files.append((unpacked, method, (flags >> 5) & 7, bool(flags & 0x10),
                              bool(flags & 0x01), data[start:start + pack]))
                add = pack
            elif kind == 0x7B and flags & 0x08:
                number = struct.unpack_from("<H", data, pos + 7 + (4 if flags & 0x02 else 0))[0]
            pos += size + add
        parsed.append((number, files))
    entries = []
    for _, files in sorted(parsed, key=lambda p: p[0]):
        for unpacked, method, step, solid, split_before, packed in files:
            if split_before:
                if not entries:
                    return None
                last = entries[-1]
                entries[-1] = (*last[:4], last[4] + packed)
            else:
                entries.append((unpacked, method, step, solid, packed))
    return entries


def main():
    repo, out = sys.argv[1], sys.argv[2]
    os.makedirs(out, exist_ok=True)
    root = os.path.join(repo, "fixtures", "rar")
    written = 0
    for case in sorted(os.listdir(root)):
        if not case.startswith("rar4-") or not os.path.isdir(os.path.join(root, case)):
            continue
        volumes = volumes_of(os.path.join(root, case))
        entries = entries_of(volumes) if volumes else None
        if not entries:
            continue
        compressed = [e for e in entries if e[1] != 0x30 and 0 < e[0] <= MAX_SIZE]
        for i, (size, _, step, solid, packed) in enumerate(compressed):
            seed = bytes([step | (0x10 if solid else 0)]) + struct.pack("<I", size) + packed
            with open(os.path.join(out, f"{case}--{i}"), "wb") as f:
                f.write(seed)
            written += 1
        for i in range(len(compressed) - 1):
            (size_a, _, step, _, pack_a), (size_b, _, _, solid_b, pack_b) = compressed[i:i + 2]
            if not solid_b:
                continue
            second = struct.pack("<I", size_b)[:3] + pack_b
            half = max(len(pack_a), len(second))
            seed = (bytes([step | 8]) + struct.pack("<I", size_a)
                    + pack_a.ljust(half, b"\0") + second.ljust(half, b"\0"))
            with open(os.path.join(out, f"{case}--pair{i}"), "wb") as f:
                f.write(seed)
            written += 1
    print(f"{written} seeds in {out}")


main()
