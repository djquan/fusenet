#!/usr/bin/env python3
"""Regenerates fixtures/par2/<case>/ with the real par2 binary.

Usage: python3 -I make-fixtures.py <repo-root> [--rows | --only case ...]

Needs par2cmdline 2.0.0 (override the path with PAR2). The PAR2 packets are deterministic for
fixed inputs, so a rerun reproduces the checked-in bytes. The content they protect is
deterministic too: SHA-256 counter streams, 4096-byte slices unless a case says otherwise.

Inputs, written to a scratch directory and protected from there:
  alpha.bin       12000 bytes (3 slices, the last one short)
  beta.txt        1500 bytes of text (shorter than one slice)
  gamma.dat       8192 bytes (exactly 2 slices)
  docs/delta.bin  17000 bytes (5 slices, the last one short; longer than 16 KiB)

Damaged cases are patched copies of those inputs next to the original PAR2 files. Each damaged
case also gets par2-verify.txt: the verdict of `par2 verify`, which is the oracle the tests
compare the crate's damage map against. Packet-level cases (corrupt-packet-middle,
duplicate-packets, unknown-packet-type) patch the PAR2 files with the helpers below.

Damaged cases that exist to be repaired (the repairable damaged-* cases and every repair-* case)
also get par2-repair.txt, the normalised output of `par2 repair` run on a copy, and, when par2
repaired everything, expected.sha256: the SHA-256 of every input file after `par2 repair`, in
`sha256sum` format. The repaired bytes themselves are not stored. The tests repair a copy with
the crate and compare its bytes with those hashes, so the oracle is par2's output.

With --rows the script prints the fixtures/README.md table rows and runs nothing.
"""
import hashlib
import os
import re
import shutil
import struct
import subprocess
import sys
import tempfile

PAR2 = os.environ.get("PAR2", "par2")
MAGIC = b"PAR2\0PKT"
SLICE = 4096

CONTENT = [
    ("alpha.bin", "alpha", 12000),
    ("beta.txt", None, 1500),
    ("gamma.dat", "gamma", 8192),
    ("docs/delta.bin", "delta", 17000),
]
BASE_ARGS = ["-s4096", "-c8", "-n3"]
BASE_COMMAND = (
    "par2 c -s4096 -c8 -n3 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin"
)
VERIFY_COMMAND = "par2 v -B <scratch> multi.par2"
REPAIR_COMMAND = "par2 r -B <scratch> -q multi.par2 (on a copy)"


def stream(label, n):
    out = bytearray()
    counter = 0
    while len(out) < n:
        out += hashlib.sha256(f"{label}:{counter}".encode()).digest()
        counter += 1
    return bytes(out[:n])


def text(n):
    line = b"The quick brown fox jumps over the lazy dog. 0123456789\n"
    return (line * (n // len(line) + 1))[:n]


def content():
    return {
        name: (text(size) if label is None else stream(label, size))
        for name, label, size in CONTENT
    }


def obfuscated(name):
    """24 hex digits; PAR2 files keep a .par2 extension, which par2 insists on."""
    stem = hashlib.sha256(name.encode()).hexdigest()[:24]
    return stem + ".par2" if name.endswith(".par2") else stem


def flip(data, offset):
    out = bytearray(data)
    out[offset] ^= 0x01
    return bytes(out)


def zero(data, start, end):
    out = bytearray(data)
    out[start:end] = bytes(end - start)
    return bytes(out)


# Packets ------------------------------------------------------------------------------------


def packets(data):
    """(offset, length, type, set_id) of every packet of an intact PAR2 file."""
    out = []
    pos = 0
    while pos < len(data):
        assert data[pos : pos + 8] == MAGIC, f"no magic at {pos}"
        (length,) = struct.unpack_from("<Q", data, pos + 8)
        out.append((pos, length, data[pos + 48 : pos + 64], data[pos + 32 : pos + 48]))
        pos += length
    return out


def make_packet(set_id, ptype, body):
    assert len(ptype) == 16 and len(body) % 4 == 0
    hashed = set_id + ptype + body
    return MAGIC + struct.pack("<Q", 64 + len(body)) + hashlib.md5(hashed).digest() + hashed


def file_desc_name(data, offset, length):
    name = data[offset + 64 + 56 : offset + length]
    return name.rstrip(b"\0").decode()


def packet_of(data, ptype, name):
    """The File Description packet (or the IFSC packet of the same file) for `name`."""
    desc_id = None
    for offset, length, kind, _ in packets(data):
        if kind == b"PAR 2.0\0FileDesc" and file_desc_name(data, offset, length) == name:
            desc_id = data[offset + 64 : offset + 80]
    assert desc_id is not None, name
    for offset, length, kind, _ in packets(data):
        if kind == ptype and data[offset + 64 : offset + 80] == desc_id:
            return offset, length
    raise AssertionError(name)


# par2 ---------------------------------------------------------------------------------------


def par2_create(scratch, index, args, files):
    subprocess.run(
        [PAR2, "c", *args, "-B", scratch, "-q", index, *files],
        cwd=scratch,
        check=True,
        capture_output=True,
    )


def par2_verify(scratch, index, extra=()):
    """Normalised `par2 verify` output plus its exit status."""
    proc = subprocess.run(
        [PAR2, "v", "-B", scratch, index, *extra], cwd=scratch, capture_output=True
    )
    raw = proc.stdout.decode()
    lines = [line.split("\r")[-1] for line in raw.split("\n")]
    # Progress text and the next message can share a line: keep from the message on.
    lines = [re.sub(r"^.*?%(?=(Target|File):)", "", l) for l in lines]
    targets = sorted(l for l in lines if l.startswith(("Target:", "File:")))
    loaded = [l for l in lines if l.startswith("Loaded ")]
    summary = [
        l
        for l in lines
        if re.match(
            r"(Repair is|You have|All files|\d+ file\(s\)|There are a total|The block size)", l
        )
    ]
    return "\n".join(loaded + targets + summary + [f"exit status: {proc.returncode}"]) + "\n"


def scratch_files(root):
    out = {}
    for dirpath, _, names in os.walk(root):
        for n in names:
            full = os.path.join(dirpath, n)
            out[os.path.relpath(full, root)] = open(full, "rb").read()
    return out


def par2_repair(scratch, index, extra=()):
    """Normalised `par2 repair` output plus its exit status (0 repaired or nothing to do)."""
    proc = subprocess.run(
        [PAR2, "r", "-B", scratch, "-q", index, *extra], cwd=scratch, capture_output=True
    )
    lines = [line.split("\r")[-1] for line in proc.stdout.decode().split("\n")]
    targets = sorted(l for l in lines if l.startswith(("Target:", "File:")))
    summary = [
        l
        for l in lines
        if re.match(
            r"(Repair is|Repair complete|You need|You have|There are a total|The block size)", l
        )
    ]
    return "\n".join(targets + summary + [f"exit status: {proc.returncode}"]) + "\n", proc.returncode


def sha256_lines(root, names):
    """`sha256sum`-style lines for the files of `names` that exist under `root`."""
    out = []
    for name in sorted(names):
        path = os.path.join(root, name)
        if os.path.isfile(path):
            out.append(f"{hashlib.sha256(open(path, 'rb').read()).hexdigest()}  {name}")
    return "\n".join(out) + "\n"


def repair_outputs(par2, inputs, index, names):
    """What `par2 repair` does to `inputs` next to `par2` files: the files par2-repair.txt and,
    if par2 repaired the set, expected.sha256 (over the files in `names`)."""
    d = os.path.realpath(tempfile.mkdtemp(prefix="fusenet-par2-r-"))
    try:
        for name, data in {**par2, **inputs}.items():
            path = os.path.join(d, name)
            os.makedirs(os.path.dirname(path), exist_ok=True)
            open(path, "wb").write(data)
        text, status = par2_repair(d, index)
        out = {"par2-repair.txt": text.encode()}
        if status == 0:
            out["expected.sha256"] = sha256_lines(d, names).encode()
        return out
    finally:
        shutil.rmtree(d)


def verdict_of(par2, inputs, index, extra=()):
    """Runs `par2 verify` in a fresh directory holding `inputs` and the PAR2 files."""
    d = os.path.realpath(tempfile.mkdtemp(prefix="fusenet-par2-v-"))
    try:
        for name, data in {**par2, **inputs}.items():
            path = os.path.join(d, name)
            os.makedirs(os.path.dirname(path), exist_ok=True)
            open(path, "wb").write(data)
        return par2_verify(d, index, extra)
    finally:
        shutil.rmtree(d)


def custom_set(inputs, args, index):
    """The PAR2 files (name -> bytes) that `par2 create <args>` writes for `inputs`."""
    d = os.path.realpath(tempfile.mkdtemp(prefix="fusenet-par2-c-"))
    try:
        for name, data in inputs.items():
            path = os.path.join(d, name)
            os.makedirs(os.path.dirname(path), exist_ok=True)
            open(path, "wb").write(data)
        par2_create(d, index, args, list(inputs))
        return {n: x for n, x in scratch_files(d).items() if n.endswith(".par2")}
    finally:
        shutil.rmtree(d)


class Workspace:
    """A scratch directory holding the base inputs and the PAR2 set made from them."""

    def __init__(self):
        self.root = os.path.realpath(tempfile.mkdtemp(prefix="fusenet-par2-"))
        self.data = content()
        for name, data in self.data.items():
            path = os.path.join(self.root, name)
            os.makedirs(os.path.dirname(path), exist_ok=True)
            open(path, "wb").write(data)
        par2_create(self.root, "multi.par2", BASE_ARGS, list(self.data))
        self.par2 = {
            n: d for n, d in scratch_files(self.root).items() if n.endswith(".par2")
        }

    def close(self):
        shutil.rmtree(self.root)

    def verdict(self, inputs, index="multi.par2", par2=None, extra=()):
        """Runs `par2 verify` in a fresh directory holding `inputs` and the PAR2 files."""
        return verdict_of(par2 or self.par2, inputs, index, extra)


# Cases --------------------------------------------------------------------------------------
# Each case function returns (files, verdict_text_or_None). `files` maps a path inside the case
# directory to its bytes.

CASES = {}


def case(name, exercises, commands):
    def register(fn):
        CASES[name] = (fn, exercises, commands)
        return fn

    return register


def with_par2(ws, inputs, verify=True):
    files = {**ws.par2, **inputs}
    return files, (ws.verdict(inputs) if verify else None)


def repairable(ws, inputs, par2=None):
    """A damaged set with par2's verdict and the output of `par2 repair` next to it."""
    par2 = par2 or ws.par2
    files = {**par2, **inputs}
    files.update(repair_outputs(par2, inputs, "multi.par2", ws.data))
    return files, ws.verdict(inputs, par2=par2)


@case(
    "single-file",
    "One 33000-byte file with 16384-byte slices (three, the last one short), an index and one recovery volume of two blocks; every file verifies",
    "par2 c -s16384 -c2 -n1 -B <scratch> -q data.bin.par2 data.bin",
)
def single_file(ws):
    data = stream("single", 33000)
    d = os.path.realpath(tempfile.mkdtemp(prefix="fusenet-par2-s-"))
    try:
        open(os.path.join(d, "data.bin"), "wb").write(data)
        par2_create(d, "data.bin.par2", ["-s16384", "-c2", "-n1"], ["data.bin"])
        files = {n: x for n, x in scratch_files(d).items()}
        verdict = par2_verify(d, "data.bin.par2")
    finally:
        shutil.rmtree(d)
    return files, verdict


@case(
    "multi-file",
    "Four files: one shorter than a slice, one 8192 bytes (a whole number of slices), two that end mid-slice, one in a subdirectory; index plus three recovery volumes (8 blocks, 21 slices); every file verifies",
    BASE_COMMAND,
)
def multi_file(ws):
    return with_par2(ws, ws.data)


def damaged(inputs_fn):
    def make(ws):
        inputs = inputs_fn(dict(ws.data))
        return with_par2(ws, inputs)

    return make


@case(
    "damaged-one-slice",
    "One flipped bit at byte 5000 of alpha.bin (slice 1); par2 reports 1 block missing",
    BASE_COMMAND + "; flip bit 0 of alpha.bin[5000]; " + VERIFY_COMMAND + "; " + REPAIR_COMMAND,
)
def damaged_one_slice(ws):
    d = dict(ws.data)
    d["alpha.bin"] = flip(d["alpha.bin"], 5000)
    return repairable(ws, d)


@case(
    "damaged-several-slices",
    "Flipped bits in alpha.bin slices 0 and 2, gamma.dat slice 1 and the short last slice of docs/delta.bin; par2 reports 4 blocks missing",
    BASE_COMMAND
    + "; flip bit 0 of alpha.bin[100], alpha.bin[9000], gamma.dat[4096], docs/delta.bin[16999]; "
    + VERIFY_COMMAND + "; " + REPAIR_COMMAND,
)
def damaged_several(ws):
    d = dict(ws.data)
    d["alpha.bin"] = flip(flip(d["alpha.bin"], 100), 9000)
    d["gamma.dat"] = flip(d["gamma.dat"], 4096)
    d["docs/delta.bin"] = flip(d["docs/delta.bin"], 16999)
    return repairable(ws, d)


@case(
    "damaged-truncated",
    "docs/delta.bin cut to 9000 bytes: slices 0 and 1 survive, slice 2 is cut, 3 and 4 are gone",
    BASE_COMMAND + "; truncate docs/delta.bin to 9000 bytes; " + VERIFY_COMMAND + "; " + REPAIR_COMMAND,
)
def damaged_truncated(ws):
    d = dict(ws.data)
    d["docs/delta.bin"] = d["docs/delta.bin"][:9000]
    return repairable(ws, d)


@case(
    "damaged-missing-file",
    "gamma.dat (two slices) is absent",
    BASE_COMMAND + "; delete gamma.dat; " + VERIFY_COMMAND + "; " + REPAIR_COMMAND,
)
def damaged_missing(ws):
    d = dict(ws.data)
    del d["gamma.dat"]
    return repairable(ws, d)


@case(
    "damaged-zeroed-range",
    "alpha.bin[3000..9000] set to zero, as the assembler leaves lost segments: slices 0, 1 and 2 are bad",
    BASE_COMMAND + "; zero alpha.bin[3000..9000]; " + VERIFY_COMMAND + "; " + REPAIR_COMMAND,
)
def damaged_zeroed(ws):
    d = dict(ws.data)
    d["alpha.bin"] = zero(d["alpha.bin"], 3000, 9000)
    return repairable(ws, d)


@case(
    "damaged-too-many",
    "alpha.bin and docs/delta.bin absent and beta.txt damaged: 9 blocks needed, 8 recovery blocks exist, so par2 says repair is not possible",
    BASE_COMMAND
    + "; delete alpha.bin and docs/delta.bin; flip bit 0 of beta.txt[10]; "
    + VERIFY_COMMAND + "; " + REPAIR_COMMAND,
)
def damaged_too_many(ws):
    d = dict(ws.data)
    del d["alpha.bin"]
    del d["docs/delta.bin"]
    d["beta.txt"] = flip(d["beta.txt"], 10)
    return repairable(ws, d)


@case(
    "damaged-oversize",
    "gamma.dat with 100 bytes appended: every slice still matches, the length does not",
    BASE_COMMAND + "; append 100 bytes to gamma.dat; " + VERIFY_COMMAND + "; " + REPAIR_COMMAND,
)
def damaged_oversize(ws):
    d = dict(ws.data)
    d["gamma.dat"] = d["gamma.dat"] + stream("junk", 100)
    return repairable(ws, d)


def obfuscate(ws, inputs):
    """Files and PAR2 files under random names, plus mapping.txt."""
    files = {}
    mapping = []
    for name, data in {**inputs, **ws.par2}.items():
        new = obfuscated(name)
        files[new] = data
        mapping.append(f"{new} {name}")
    files["mapping.txt"] = ("\n".join(sorted(mapping)) + "\n").encode()
    return files


def obfuscated_verdict(ws, inputs):
    """`par2 verify` over the obfuscated files, which it can only match by content."""
    d = os.path.realpath(tempfile.mkdtemp(prefix="fusenet-par2-o-"))
    try:
        mapping = {}
        for name, data in {**ws.par2, **inputs}.items():
            mapping[name] = obfuscated(name)
            open(os.path.join(d, mapping[name]), "wb").write(data)
        index = mapping["multi.par2"]
        volumes = [v for k, v in mapping.items() if k.endswith(".par2") and k != "multi.par2"]
        data_files = [v for k, v in mapping.items() if not k.endswith(".par2")]
        return par2_verify(d, index, [*volumes, *data_files])
    finally:
        shutil.rmtree(d)


@case(
    "obfuscated",
    "Every input renamed to a random 24-hex name with no extension and every PAR2 file to a random 24-hex name ending in .par2 (mapping.txt lists them); par2 matches them by content",
    BASE_COMMAND + "; rename every file to the first 24 hex digits of SHA-256 of its name (PAR2 files keep `.par2`); par2 v -B <scratch> <index> <every other file>",
)
def obfuscated_case(ws):
    return obfuscate(ws, ws.data), obfuscated_verdict(ws, ws.data)


@case(
    "obfuscated-damaged-head",
    "As obfuscated, but one bit flipped in docs/delta.bin[100] (inside its first 16 KiB) and one in gamma.dat[4096] (a file under 16 KiB is hashed whole): rename-by-hash cannot match either, par2 matches them by block",
    BASE_COMMAND
    + "; flip bit 0 of docs/delta.bin[100] and gamma.dat[4096]; rename as in obfuscated; par2 v as in obfuscated",
)
def obfuscated_head(ws):
    d = dict(ws.data)
    d["docs/delta.bin"] = flip(d["docs/delta.bin"], 100)
    d["gamma.dat"] = flip(d["gamma.dat"], 4096)
    return obfuscate(ws, d), obfuscated_verdict(ws, d)


@case(
    "obfuscated-damaged-tail",
    "As obfuscated, but one bit flipped in docs/delta.bin[16500], past its first 16 KiB: rename-by-hash still matches it, and verification then finds its bad slice 4",
    BASE_COMMAND
    + "; flip bit 0 of docs/delta.bin[16500]; rename as in obfuscated; par2 v as in obfuscated",
)
def obfuscated_tail(ws):
    d = dict(ws.data)
    d["docs/delta.bin"] = flip(d["docs/delta.bin"], 16500)
    return obfuscate(ws, d), obfuscated_verdict(ws, d)


@case(
    "obfuscated-identical-files",
    "Two byte-identical 6000-byte files (copy-a.bin, copy-b.bin) and a third file, all under random names: the 16 KiB hash cannot tell the copies apart",
    "par2 c -s4096 -c4 -n2 -B <scratch> -q twins.par2 copy-a.bin copy-b.bin other.bin; rename as in obfuscated (mapping.txt)",
)
def obfuscated_twins(ws):
    d = os.path.realpath(tempfile.mkdtemp(prefix="fusenet-par2-t-"))
    try:
        twin = stream("twin", 6000)
        inputs = {"copy-a.bin": twin, "copy-b.bin": twin, "other.bin": stream("other", 5000)}
        for n, x in inputs.items():
            open(os.path.join(d, n), "wb").write(x)
        par2_create(d, "twins.par2", ["-s4096", "-c4", "-n2"], list(inputs))
        made = scratch_files(d)
    finally:
        shutil.rmtree(d)
    files = {}
    mapping = []
    for name, data in made.items():
        files[obfuscated(name)] = data
        mapping.append(f"{obfuscated(name)} {name}")
    files["mapping.txt"] = ("\n".join(sorted(mapping)) + "\n").encode()
    return files, None


@case(
    "corrupt-packet-middle",
    "Three patched copies of the index, next to the intact recovery volumes: a File Description body bit flipped (beta.txt), the length field of the IFSC packet of gamma.dat enlarged, and junk bytes between packets",
    BASE_COMMAND
    + "; patched copies made by make-fixtures.py: index-flipped-body.par2, index-bad-length.par2, index-junk-between.par2",
)
def corrupt_middle(ws):
    index = ws.par2["multi.par2"]
    off, length = packet_of(index, b"PAR 2.0\0FileDesc", "beta.txt")
    flipped = flip(index, off + length - 1)

    off, length = packet_of(index, b"PAR 2.0\0IFSC\0\0\0\0", "gamma.dat")
    bad_length = bytearray(index)
    bad_length[off + 8 : off + 16] = struct.pack("<Q", length + 4 * 40)

    main_off, main_len, _, _ = packets(index)[0]
    cut = main_off + main_len
    junk = stream("junk-between", 37)
    junk_between = index[:cut] + junk + index[cut:] 
    last_off = packets(index)[-1][0]
    junk_between = junk_between[: last_off + len(junk)] + stream("junk-2", 100) + junk_between[last_off + len(junk) :]

    files = {n: d for n, d in ws.par2.items() if n != "multi.par2"}
    files["index-flipped-body.par2"] = flipped
    files["index-bad-length.par2"] = bytes(bad_length)
    files["index-junk-between.par2"] = junk_between
    files["index-intact.par2"] = index
    return files, None


@case(
    "duplicate-packets",
    "The same packets in many files: a byte-identical copy of the index, one file holding the index, volume 0, the index again and volume 1 back to back, and the original volumes (which repeat the index packets themselves)",
    BASE_COMMAND + "; copy-of-index.par2 is a copy of multi.par2; concatenated.par2 is multi.par2 + vol00 + multi.par2 + vol04",
)
def duplicates(ws):
    index = ws.par2["multi.par2"]
    vols = sorted(n for n in ws.par2 if ".vol" in n)
    files = dict(ws.par2)
    files["copy-of-index.par2"] = index
    files["concatenated.par2"] = index + ws.par2[vols[0]] + index + ws.par2[vols[1]]
    return files, None


@case(
    "unknown-packet-type",
    "The index with three valid packets of types the crate does not interpret inserted: an application-specific type, the optional ASCII comment type, and a Unicode filename type",
    BASE_COMMAND + "; patched index made by make-fixtures.py (valid MD5, the set's recovery set id)",
)
def unknown_types(ws):
    index = ws.par2["multi.par2"]
    set_id = packets(index)[0][3]
    extra = [
        make_packet(set_id, b"NewsPostUsenet\0\0", stream("app", 64)),
        make_packet(set_id, b"PAR 2.0\0CommASCI", b"a comment, as the spec allows\0\0\0"),
        make_packet(set_id, b"PAR 2.0\0UniFileN", stream("uni", 36)),
    ]
    main_off, main_len, _, _ = packets(index)[0]
    cut = main_off + main_len
    patched = index[:cut] + extra[0] + index[cut:] + extra[1] + extra[2]
    files = dict(ws.par2)
    files["multi.par2"] = patched
    return files, None


@case(
    "recovery-volume-damaged",
    "Intact inputs; one recovery slice of multi.vol04+4.par2 has a bit flipped in its data, so that packet fails its MD5 and 7 of the 8 recovery blocks are usable",
    BASE_COMMAND + "; flip a bit in the data of the second recovery packet of the second volume; " + VERIFY_COMMAND,
)
def recovery_damaged(ws):
    name = sorted(n for n in ws.par2 if ".vol" in n)[1]
    vol = ws.par2[name]
    recv = [p for p in packets(vol) if p[2] == b"PAR 2.0\0RecvSlic"]
    off, length, _, _ = recv[1]
    par2 = dict(ws.par2)
    par2[name] = flip(vol, off + length - 100)
    files = {**par2, **ws.data}
    return files, ws.verdict(ws.data, par2=par2)


@case(
    "recovery-volume-truncated",
    "Intact inputs; multi.vol3+3.par2 is cut in the middle of its last recovery packet, as an interrupted download leaves it",
    BASE_COMMAND + "; cut multi.vol3+3.par2 in the middle of its last recovery packet; " + VERIFY_COMMAND,
)
def recovery_truncated(ws):
    name = sorted(n for n in ws.par2 if ".vol" in n)[1]
    last = [p for p in packets(ws.par2[name]) if p[2] == b"PAR 2.0\0RecvSlic"][-1]
    par2 = dict(ws.par2)
    par2[name] = ws.par2[name][: last[0] + last[1] // 2]
    files = {**par2, **ws.data}
    return files, ws.verdict(ws.data, par2=par2)


@case(
    "repair-at-limit",
    "Eight slices damaged, exactly as many as there are recovery blocks: alpha.bin slices 0, 1 and 2, gamma.dat slices 0 and 1, docs/delta.bin slices 0, 2 and the short last slice 4; repair needs every block of all three volumes",
    BASE_COMMAND
    + "; flip bit 0 of alpha.bin[10], [5000], [9000], gamma.dat[100], [5000], docs/delta.bin[20], [9000], [16999]; "
    + VERIFY_COMMAND
    + "; "
    + REPAIR_COMMAND,
)
def repair_at_limit(ws):
    d = dict(ws.data)
    for at in (10, 5000, 9000):
        d["alpha.bin"] = flip(d["alpha.bin"], at)
    for at in (100, 5000):
        d["gamma.dat"] = flip(d["gamma.dat"], at)
    for at in (20, 9000, 16999):
        d["docs/delta.bin"] = flip(d["docs/delta.bin"], at)
    return repairable(ws, d)


@case(
    "repair-short-last-slice",
    "The whole short last slice zeroed in two files: docs/delta.bin[16384..17000] (616 bytes) and alpha.bin[8192..12000] (3808 bytes); par2 reports 2 blocks missing",
    BASE_COMMAND
    + "; zero docs/delta.bin[16384..17000] and alpha.bin[8192..12000]; "
    + VERIFY_COMMAND
    + "; "
    + REPAIR_COMMAND,
)
def repair_short_last_slice(ws):
    d = dict(ws.data)
    d["docs/delta.bin"] = zero(d["docs/delta.bin"], 16384, 17000)
    d["alpha.bin"] = zero(d["alpha.bin"], 8192, 12000)
    return repairable(ws, d)


@case(
    "repair-first-volume-missing",
    "multi.vol0+3.par2 was never downloaded, so only exponents 3 to 7 exist; alpha.bin[100], gamma.dat[4096] and docs/delta.bin[9000] are damaged and repair uses blocks 3, 4 and 5 from multi.vol3+3.par2",
    BASE_COMMAND
    + "; delete multi.vol0+3.par2; flip bit 0 of alpha.bin[100], gamma.dat[4096], docs/delta.bin[9000]; "
    + VERIFY_COMMAND
    + "; "
    + REPAIR_COMMAND,
)
def repair_first_volume_missing(ws):
    d = dict(ws.data)
    d["alpha.bin"] = flip(d["alpha.bin"], 100)
    d["gamma.dat"] = flip(d["gamma.dat"], 4096)
    d["docs/delta.bin"] = flip(d["docs/delta.bin"], 9000)
    par2 = {n: x for n, x in ws.par2.items() if not n.startswith("multi.vol0+")}
    assert len(par2) == len(ws.par2) - 1
    return repairable(ws, d, par2=par2)


@case(
    "repair-high-exponents",
    "The base inputs protected with recovery blocks 100 to 107 (par2 -f100) in three volumes; alpha.bin slices 0 and 2, gamma.dat slice 1 and docs/delta.bin slices 1 and 4 are damaged",
    "par2 c -s4096 -f100 -c8 -n3 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin; flip bit 0 of alpha.bin[100], [9000], gamma.dat[4096], docs/delta.bin[5000], [16999]; "
    + VERIFY_COMMAND
    + "; "
    + REPAIR_COMMAND,
)
def repair_high_exponents(ws):
    par2 = custom_set(ws.data, ["-s4096", "-f100", "-c8", "-n3"], "multi.par2")
    d = dict(ws.data)
    for at in (100, 9000):
        d["alpha.bin"] = flip(d["alpha.bin"], at)
    d["gamma.dat"] = flip(d["gamma.dat"], 4096)
    for at in (5000, 16999):
        d["docs/delta.bin"] = flip(d["docs/delta.bin"], at)
    return repairable(ws, d, par2=par2)


@case(
    "repair-small-slices",
    "The base inputs with 100-byte slices (387 of them, so slices that do not divide the file lengths and a 92-byte short last slice in gamma.dat) and 12 recovery blocks; eight slices are damaged, three of them by one zeroed range",
    "par2 c -s100 -c12 -n2 -B <scratch> -q multi.par2 alpha.bin beta.txt gamma.dat docs/delta.bin; flip bit 0 of alpha.bin[0], [5000], gamma.dat[8191], docs/delta.bin[8000], [16999]; zero gamma.dat[300..600]; "
    + VERIFY_COMMAND
    + "; "
    + REPAIR_COMMAND,
)
def repair_small_slices(ws):
    par2 = custom_set(ws.data, ["-s100", "-c12", "-n2"], "multi.par2")
    d = dict(ws.data)
    for at in (0, 5000):
        d["alpha.bin"] = flip(d["alpha.bin"], at)
    d["gamma.dat"] = zero(flip(d["gamma.dat"], 8191), 300, 600)
    for at in (8000, 16999):
        d["docs/delta.bin"] = flip(d["docs/delta.bin"], at)
    return repairable(ws, d, par2=par2)


@case(
    "repair-at-limit-damaged-recovery",
    "One recovery slice of multi.vol3+3.par2 (exponent 4) has a bit flipped in its data, so 7 of the 8 blocks are usable, and exactly 7 slices are damaged: alpha.bin slices 0, 1, 2, gamma.dat slices 0, 1 and docs/delta.bin slices 0 and 2",
    BASE_COMMAND
    + "; flip a bit in the data of the second recovery packet of the second volume; flip bit 0 of alpha.bin[100], [5000], [9000], gamma.dat[100], [5000], docs/delta.bin[100], [9000]; "
    + VERIFY_COMMAND
    + "; "
    + REPAIR_COMMAND,
)
def repair_at_limit_damaged_recovery(ws):
    name = sorted(n for n in ws.par2 if ".vol" in n)[1]
    vol = ws.par2[name]
    recv = [p for p in packets(vol) if p[2] == b"PAR 2.0\0RecvSlic"]
    off, length, _, _ = recv[1]
    par2 = dict(ws.par2)
    par2[name] = flip(vol, off + length - 100)
    d = dict(ws.data)
    for at in (100, 5000, 9000):
        d["alpha.bin"] = flip(d["alpha.bin"], at)
    for at in (100, 5000):
        d["gamma.dat"] = flip(d["gamma.dat"], at)
    for at in (100, 9000):
        d["docs/delta.bin"] = flip(d["docs/delta.bin"], at)
    return repairable(ws, d, par2=par2)


@case(
    "repair-large-slices",
    "Two files (100000 and 40000 bytes) with 32768-byte slices, three recovery blocks in one volume; big.bin slices 1 and 3 (the short 1696-byte last slice) and small.bin slice 0 are damaged, which is exactly the recovery limit",
    "par2 c -s32768 -c3 -n1 -B <scratch> -q big.par2 big.bin small.bin; flip bit 0 of big.bin[40000], [99999], small.bin[0]; par2 v -B <scratch> big.par2; par2 r -B <scratch> -q big.par2 (on a copy)",
)
def repair_large_slices(ws):
    original = {"big.bin": stream("big", 100000), "small.bin": stream("small", 40000)}
    par2 = custom_set(original, ["-s32768", "-c3", "-n1"], "big.par2")
    d = dict(original)
    d["big.bin"] = flip(flip(d["big.bin"], 40000), 99999)
    d["small.bin"] = flip(d["small.bin"], 0)
    files = {**par2, **d}
    files.update(repair_outputs(par2, d, "big.par2", original))
    return files, verdict_of(par2, d, "big.par2")


def write_case(root, name, files, verdict):
    out = os.path.join(root, "fixtures", "par2", name)
    shutil.rmtree(out, ignore_errors=True)
    for rel, data in files.items():
        path = os.path.join(out, rel)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        open(path, "wb").write(data)
    if verdict is not None:
        open(os.path.join(out, "par2-verify.txt"), "w").write(verdict)


def rows():
    version = "par2cmdline 2.0.0 (Homebrew)"
    for name in sorted(CASES):
        _, exercises, commands = CASES[name]
        print(f"| `fixtures/par2/{name}/` | {exercises} | `{commands}` | {version} |")


def main():
    args = sys.argv[1:]
    if not args:
        sys.exit(__doc__)
    root = args.pop(0)
    if args[:1] == ["--rows"]:
        rows()
        return
    only = args[1:] if args[:1] == ["--only"] else None
    ws = Workspace()
    try:
        for name in sorted(CASES):
            if only and name not in only:
                continue
            fn = CASES[name][0]
            files, verdict = fn(ws)
            write_case(root, name, files, verdict)
            print(f"wrote fixtures/par2/{name} ({len(files)} files)")
    finally:
        ws.close()


if __name__ == "__main__":
    main()
