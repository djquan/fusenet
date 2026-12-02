#!/usr/bin/env python3
"""Builds fixtures/rar/blake2sp-vectors/vectors.txt.

Usage: make-blake2sp-vectors.py <blake2-kat.json> <output>

The first block of vectors is the unkeyed "blake2sp" subset of the official BLAKE2 known-answer
file (BLAKE2/BLAKE2 repo, testvectors/blake2-kat.json): input is the bytes 0, 1, ..., len-1.
The second block comes from Python's hashlib BLAKE2s driven with the BLAKE2sp tree parameters
(8 leaves, depth 2, 32-byte inner and outer digests), which is an independent implementation
and covers inputs long enough to give every leaf several blocks.
"""
import hashlib
import json
import sys


def blake2sp(data: bytes) -> bytes:
    def node(offset, depth, last):
        return hashlib.blake2s(node_offset=offset, node_depth=depth, last_node=last,
                               depth=2, inner_size=32, fanout=8)
    leaves = [node(i, 0, i == 7) for i in range(8)]
    for n, start in enumerate(range(0, len(data), 64)):
        leaves[n % 8].update(data[start:start + 64])
    root = node(0, 1, True)
    for leaf in leaves:
        root.update(leaf.digest())
    return root.digest()


def pattern(length: int) -> bytes:
    return bytes((i * 7 + 3) % 251 for i in range(length))


def main(kat_path: str, out_path: str) -> None:
    kat = json.load(open(kat_path))
    official = [e for e in kat if e["hash"] == "blake2sp" and e["key"] == ""]
    assert len(official) == 256
    with open(out_path, "w") as out:
        out.write("# BLAKE2sp unkeyed test vectors. One per line: kind length digest.\n")
        out.write("# kind `seq`: input is the bytes 0, 1, ..., length-1.\n")
        out.write("# kind `pat`: input is byte i = (i * 7 + 3) % 251 for i in 0..length.\n")
        for i, e in enumerate(official):
            assert e["in"] == bytes(range(i)).hex()
            out.write(f"seq {i} {e['out']}\n")
        for length in (511, 512, 513, 1000, 4103, 100000):
            out.write(f"pat {length} {blake2sp(pattern(length)).hex()}\n")


main(sys.argv[1], sys.argv[2])
