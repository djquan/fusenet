#!/usr/bin/env python3
"""Makes and checks the expected answers of the configobj reader in crates/fusenet-import.

fusenet reads sabnzbd.ini by hand, and SABnzbd reads it with Python's configobj, so a line must
mean the same to both. This script runs the real configobj (5.0.9, the Debian and Ubuntu package
that SABnzbd 4.5.4 uses) over every input and writes or checks what it says:

  python3 -I scripts/import-fixtures/configobj-oracle.py check
  python3 -I scripts/import-fixtures/configobj-oracle.py write

Inputs, in fixtures/import/configobj/:
  cases/NAME.ini        a hand-written file; cases/NAME.json is what configobj reads from it, or
                        {"__error__": true} when it refuses the file.
  random.jsonl          one {"ini": "...", "expected": ...} per line: lines made from the pieces
                        below by a fixed seed, to reach the corners of the expressions. `write`
                        makes the file again from the seed, so it never changes by itself.

A section is an object, a key is a string or a list of strings.
"""

import json
import os
import random
import sys
import tempfile

import configobj

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "fixtures", "import", "configobj")
SEED = 20261206
COUNT = 3200

PIECES = ["a", "b", "x1", "http://h/p?k=v&r=1", " ", "  ", "\t", ",", ",", "#", "'", '"', "'''", '"""',
          "=", "[", "]", "é", "\r", "%", "\\", "!!!encoded!!!61", "*", "-100"]


def to_json(node):
    if isinstance(node, configobj.Section):
        return {key: to_json(node[key]) for key in node}
    if isinstance(node, list):
        return list(node)
    return node


def read_bytes(data):
    """What configobj makes of a file, opened the way SABnzbd opens sabnzbd.ini."""
    with tempfile.TemporaryDirectory() as directory:
        path = os.path.join(directory, "sabnzbd.ini")
        with open(path, "wb") as f:
            f.write(data)
        try:
            return to_json(configobj.ConfigObj(infile=path, default_encoding="utf-8", encoding="utf-8", interpolation=False))
        except Exception:
            return {"__error__": True}


def read(text):
    return read_bytes(text.encode("utf-8"))


def piece_line(rng):
    return "".join(rng.choice(PIECES) for _ in range(rng.randint(1, 9)))


def random_ini(rng):
    kind = rng.random()
    if kind < 0.45:
        return "[s]\nk = " + piece_line(rng) + "\n"
    if kind < 0.65:
        return piece_line(rng) + "\n"
    if kind < 0.8:
        return "[" * rng.randint(1, 3) + piece_line(rng) + "]" * rng.randint(1, 3) + "\n"
    if kind < 0.9:
        return "[s]\nk = " + rng.choice(["'''", '"""']) + piece_line(rng) + "\n" + piece_line(rng) + "\n" + piece_line(rng) + "\n"
    return "[a]\n[[b]]\nk = " + piece_line(rng) + "\n[c]\n" + piece_line(rng) + "\n"


def make_random():
    rng = random.Random(SEED)
    seen = set()
    out = []
    while len(out) < COUNT:
        text = random_ini(rng)
        if text in seen:
            continue
        seen.add(text)
        out.append({"ini": text, "expected": read(text)})
    return out


def main():
    mode = sys.argv[1] if len(sys.argv) > 1 else "check"
    if mode not in ("check", "write"):
        sys.exit("usage: configobj-oracle.py check|write")
    bad = 0
    cases = os.path.join(ROOT, "cases")
    for name in sorted(os.listdir(cases)):
        if not name.endswith(".ini"):
            continue
        with open(os.path.join(cases, name), "rb") as f:
            expected = read_bytes(f.read())
        path = os.path.join(cases, name[:-4] + ".json")
        text = json.dumps(expected, indent=1, sort_keys=True, ensure_ascii=False) + "\n"
        if mode == "write":
            with open(path, "w", encoding="utf-8") as f:
                f.write(text)
        elif not os.path.exists(path) or open(path, encoding="utf-8").read() != text:
            print("differs:", name)
            bad += 1
    corpus = make_random()
    lines = "".join(json.dumps(item, ensure_ascii=False, sort_keys=True) + "\n" for item in corpus)
    path = os.path.join(ROOT, "random.jsonl")
    if mode == "write":
        with open(path, "w", encoding="utf-8") as f:
            f.write(lines)
    elif not os.path.exists(path) or open(path, encoding="utf-8").read() != lines:
        print("differs: random.jsonl")
        bad += 1
    errors = sum(1 for item in corpus if "__error__" in item["expected"])
    print("%d random inputs, %d refused by configobj" % (len(corpus), errors))
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
