#!/usr/bin/env python3
"""Writes seed inputs for the rar5_unpack fuzz target from the RAR fixtures.

Usage: python3 -I fuzz/seed_rar5_unpack.py fixtures/rar fuzz/corpus/rar5_unpack

Each plain RAR 5.0 volume with a compressed first entry of at most 16 MiB becomes one seed: the
six parameter bytes the target reads, then that entry's packed bytes.
"""
import os
import struct
import sys


def vint(b, p):
    v = s = 0
    while True:
        c = b[p]
        p += 1
        v |= (c & 0x7F) << s
        s += 7
        if not c & 0x80:
            return v, p


def first_entry(data):
    pos = 8
    while pos < len(data):
        size, body = vint(data, pos + 4)
        kind, p = vint(data, body)
        flags, p = vint(data, p)
        if flags & 1:
            _, p = vint(data, p)
        data_size = 0
        if flags & 2:
            data_size, p = vint(data, p)
        if kind == 2:
            file_flags, p = vint(data, p)
            unpacked, p = vint(data, p)
            _, p = vint(data, p)
            if file_flags & 2:
                p += 4
            if file_flags & 4:
                p += 4
            info, p = vint(data, p)
            start = body + size
            return unpacked, info, data[start:start + data_size]
        pos = body + size + data_size
    return None


def main():
    src, dst = sys.argv[1:3]
    os.makedirs(dst, exist_ok=True)
    count = 0
    for case in sorted(os.listdir(src)):
        case_dir = os.path.join(src, case)
        if not os.path.isdir(case_dir) or case == "blake2sp-vectors":
            continue
        for name in sorted(os.listdir(case_dir)):
            if name == "expected.sha256":
                continue
            with open(os.path.join(case_dir, name), "rb") as f:
                data = f.read()
            if not data.startswith(b"Rar!\x1a\x07\x01\x00"):
                continue
            try:
                entry = first_entry(data)
            except IndexError:
                continue
            if entry is None:
                continue
            unpacked, info, packed = entry
            method = (info >> 7) & 7
            if method == 0 or unpacked > 16 << 20 or not packed:
                continue
            version = info & 0x3F
            shift = min((info >> 10) & 0x1F, 3)
            params0 = shift | ((version & 1) << 2) | (((method - 1) % 5) << 4)
            params = bytes([params0]) + struct.pack("<I", unpacked)[:3] + bytes([0, 0])
            with open(os.path.join(dst, f"{case}--{name}"), "wb") as f:
                f.write(params + packed)
            count += 1
    print(f"{count} seeds in {dst}")


main()
