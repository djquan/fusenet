#!/usr/bin/env python3
"""Regenerates fixtures/rar/<case>/ with the real rar and unrar binaries.

Usage: python3 -I make-fixtures.py <repo-root> [--rows | --only case ...]

Needs RAR 7.23 (`rar7`, `unrar7`) for RAR5 and RAR 6.24 (`rar6`, `-ma4`) for RAR4; override the
paths with RAR7, UNRAR7 and RAR6. The archive bytes are not reproducible (rar stamps times and
random salts), so the outputs are checked in. The content they hold is deterministic.

Content files are written to a scratch directory and archived from there:
  alpha.bin   3000 bytes, SHA-256 counter stream labelled "alpha"
  big.bin     100000 bytes, same, labelled "big"
  beta.txt    700 bytes of repeated text
  empty.dat   0 bytes
  text.txt    20000 bytes of repeated text (compressible)
  tree/       directories, an empty directory, nested files
  link        symlink to alpha.bin

Each non-error case also gets expected.sha256, written from `unrar x` output: the oracle, not
this crate. With --rows the script prints the fixtures/README.md table rows and runs nothing.
"""
import glob
import hashlib
import os
import shutil
import struct
import subprocess
import sys
import tempfile
import zlib

HOME = os.path.expanduser("~")
RAR7 = os.environ.get("RAR7", f"{HOME}/.local/opt/rar-7.23/rar")
UNRAR7 = os.environ.get("UNRAR7", f"{HOME}/.local/opt/rar-7.23/unrar")
RAR6 = os.environ.get("RAR6", f"{HOME}/.local/opt/rar-6.24/rar")
PASSWORD = "secret"
UNICODE_PASSWORD = "pässwörd☃"
LONG_PASSWORD = "0123456789" * 13


def stream(label: str, n: int) -> bytes:
    out = bytearray()
    counter = 0
    while len(out) < n:
        out += hashlib.sha256(f"{label}:{counter}".encode()).digest()
        counter += 1
    return bytes(out[:n])


def text(n: int) -> bytes:
    line = b"The quick brown fox jumps over the lazy dog. 0123456789\n"
    return (line * (n // len(line) + 1))[:n]


def write_content(root: str) -> None:
    def put(name: str, data: bytes) -> None:
        path = os.path.join(root, name)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "wb") as f:
            f.write(data)
        os.utime(path, (1_700_000_000, 1_700_000_000))

    put("alpha.bin", stream("alpha", 3000))
    put("big.bin", stream("big", 100_000))
    put("beta.txt", text(700))
    put("empty.dat", b"")
    put("text.txt", text(20_000))
    put("unicode-üñï 日本.txt", text(300))
    put("tree/top.txt", text(120))
    put("tree/dir-a/file1.txt", text(500))
    put("tree/dir-a/sub/file2.bin", stream("file2", 1500))
    os.makedirs(os.path.join(root, "tree/empty-dir"), exist_ok=True)
    os.symlink("alpha.bin", os.path.join(root, "link"))
    # rar stores directory and link times too, so pin them for stable archive bytes.
    for base, dirs, _ in os.walk(root):
        for name in dirs:
            os.utime(os.path.join(base, name), (1_700_000_000, 1_700_000_000))
    os.utime(root, (1_700_000_000, 1_700_000_000))
    os.utime(os.path.join(root, "link"), (1_700_000_000, 1_700_000_000), follow_symlinks=False)


# ---- archives made with rar ------------------------------------------------------------------
# (name, tool, arguments, what it exercises). Arguments run inside the content directory; OUT is
# the case directory.
BUILT = [
    ("rar5-stored", "rar7", "a -m0 -ep OUT/archive.rar alpha.bin beta.txt",
     "Single-volume stored RAR5 with CRC32 checksums"),
    ("rar5-stored-multivolume", "rar7", "a -m0 -ep -v1k OUT/archive.rar alpha.bin beta.txt",
     "Five `.partN.rar` volumes; `alpha.bin` spans volumes 1 to 4, `beta.txt` volumes 4 and 5"),
    ("rar5-split-file", "rar7", "a -m0 -ep -v2k OUT/archive.rar big.bin",
     "One 100000-byte file split across 53 volumes of 2 KiB; part numbers pass 10"),
    ("rar5-blake2sp", "rar7", "a -m0 -ep -htb OUT/archive.rar big.bin beta.txt",
     "BLAKE2sp file hashes (`-htb`) over inputs of many blocks, with no CRC32"),
    ("rar5-blake2sp-multivolume", "rar7", "a -m0 -ep -htb -v16k OUT/archive.rar big.bin",
     "BLAKE2sp over a file split across volumes; only the last part holds the whole-file hash"),
    ("rar5-directories", "rar7", "a -m0 -r OUT/archive.rar tree",
     "Directory entries, an empty directory and nested files"),
    ("rar5-empty-file", "rar7", "a -m0 -ep OUT/archive.rar empty.dat beta.txt",
     "A zero-byte file, which has no data area"),
    ("rar5-unicode-name", "rar7", "a -m0 -ep OUT/archive.rar unicode-*.txt",
     "A UTF-8 file name with accents, a space and CJK characters"),
    ("rar5-service-headers", "rar7", "a -m0 -ep -rr3 -zOUT/comment.txt OUT/archive.rar alpha.bin",
     "Archive comment and recovery record service headers, which must be skipped"),
    ("rar5-compressed", "rar7", "a -m3 -ep OUT/archive.rar text.txt alpha.bin",
     "Compressed RAR5 entries: listed, but extraction reports `Compressed` until M8b"),
    ("rar5-symlink", "rar7", "a -m0 -ol -ep OUT/archive.rar alpha.bin link",
     "A symlink entry (`-ol`), rejected as unsupported"),
    ("rar5-encrypted-data", "rar7", f"a -m0 -ep -p{PASSWORD} OUT/archive.rar alpha.bin beta.txt",
     f"Encrypted data, plain headers; password `{PASSWORD}`; CRC32 values are HMAC-converted"),
    ("rar5-encrypted-blake2sp", "rar7", f"a -m0 -ep -htb -p{PASSWORD} OUT/archive.rar big.bin",
     f"Encrypted data with BLAKE2sp hashes, which are HMAC-converted; password `{PASSWORD}`"),
    ("rar5-encrypted-multivolume", "rar7", f"a -m0 -ep -v1k -p{PASSWORD} OUT/archive.rar alpha.bin beta.txt",
     f"Encrypted file whose AES blocks straddle volume boundaries; password `{PASSWORD}`"),
    ("rar5-encrypted-unicode-password", "rar7", f"a -m0 -ep -p{UNICODE_PASSWORD} OUT/archive.rar beta.txt",
     "Password with non-ASCII characters (`pässwörd☃`), hashed as UTF-8"),
    ("rar5-encrypted-long-password", "rar7", f"a -m0 -ep -p{LONG_PASSWORD} OUT/archive.rar beta.txt",
     "130-character password; RAR keeps only the first 127 UTF-16 units"),
    ("rar5-encrypted-headers", "rar7", f"a -m0 -ep -hp{PASSWORD} OUT/archive.rar alpha.bin beta.txt",
     f"Encrypted headers and data (`-hp`); password `{PASSWORD}`"),
    ("rar5-encrypted-headers-multivolume", "rar7", f"a -m0 -ep -hp{PASSWORD} -v1k OUT/archive.rar alpha.bin beta.txt",
     f"Encrypted headers across five volumes, each with its own encryption header; password `{PASSWORD}`"),
    ("rar5-encrypted-headers-blake2sp", "rar7", f"a -m0 -ep -htb -hp{PASSWORD} OUT/archive.rar big.bin",
     f"Encrypted headers with BLAKE2sp hashes; password `{PASSWORD}`"),
    ("rar4-stored", "rar6", "a -ma4 -m0 -ep OUT/archive.rar alpha.bin beta.txt",
     "Single-volume stored RAR4"),
    ("rar4-stored-multivolume-old-naming", "rar6", "a -ma4 -m0 -ep -vn -v1k OUT/archive.rar alpha.bin beta.txt",
     "RAR4 with `.rar`, `.r00`, `.r01`, `.r02`; volume numbers come from the end-of-archive headers"),
    ("rar4-stored-multivolume-part-naming", "rar6", "a -ma4 -m0 -ep -v1k OUT/archive.rar alpha.bin beta.txt",
     "RAR4 with `.partN.rar` names"),
    ("rar4-split-file", "rar6", "a -ma4 -m0 -ep -vn -v2k OUT/archive.rar big.bin",
     "One 100000-byte RAR4 file across 51 volumes; `.r00` to `.r49`"),
    ("rar4-directories", "rar6", "a -ma4 -m0 -r OUT/archive.rar tree",
     "RAR4 directory entries, an empty directory and nested files"),
    ("rar4-empty-file", "rar6", "a -ma4 -m0 -ep OUT/archive.rar empty.dat beta.txt",
     "A zero-byte RAR4 file"),
    ("rar4-unicode-name", "rar6", "a -ma4 -m0 -ep OUT/archive.rar unicode-*.txt",
     "RAR4 name with the zero-separated, compressed UTF-16 form"),
    ("rar4-service-headers", "rar6", "a -ma4 -m0 -ep -rr3 -zOUT/comment.txt OUT/archive.rar alpha.bin",
     "RAR4 comment and recovery record blocks, which must be skipped"),
    ("rar4-compressed", "rar6", "a -ma4 -m3 -ep OUT/archive.rar text.txt alpha.bin",
     "Compressed RAR4 entries: listed, but extraction reports `Compressed` until M8c"),
    ("rar4-symlink", "rar6", "a -ma4 -m0 -ol -ep OUT/archive.rar alpha.bin link",
     "A RAR4 symlink entry, rejected as unsupported"),
    ("rar4-encrypted-data", "rar6", f"a -ma4 -m0 -ep -p{PASSWORD} OUT/archive.rar alpha.bin beta.txt",
     f"RAR4 encrypted data with visible names; listed, extraction reports RAR 4 encryption; password `{PASSWORD}`"),
    ("rar4-encrypted-headers", "rar6", f"a -ma4 -m0 -ep -hp{PASSWORD} OUT/archive.rar alpha.bin beta.txt",
     f"RAR4 encrypted headers; opening reports RAR 4 encryption; password `{PASSWORD}`"),
]

PASSWORDS = {name: (UNICODE_PASSWORD if "unicode-password" in name
                    else LONG_PASSWORD if "long-password" in name else PASSWORD)
             for name, _, args, _ in BUILT if "-p" + PASSWORD in args or "-hp" + PASSWORD in args
             or UNICODE_PASSWORD in args or LONG_PASSWORD in args}

TOOLS = {"rar7": RAR7, "rar6": RAR6}
TOOL_LABEL = {"rar7": "RAR 7.23", "rar6": "RAR 6.24 (`-ma4`)"}


def first_volume(case_dir: str) -> str:
    names = os.listdir(case_dir)
    for candidate in ("archive.rar", "archive.part1.rar", "archive.part01.rar"):
        if candidate in names:
            return os.path.join(case_dir, candidate)
    raise SystemExit(f"no first volume in {case_dir}: {sorted(names)}")


def record_expected(case_dir: str, password) -> None:
    with tempfile.TemporaryDirectory() as out:
        cmd = [UNRAR7, "x", "-idq", "-y", f"-p{password}" if password else "-p-",
               first_volume(case_dir), out + "/"]
        subprocess.run(cmd, check=True)
        lines = []
        for base, _, files in os.walk(out):
            for name in files:
                path = os.path.join(base, name)
                if os.path.islink(path):
                    continue
                with open(path, "rb") as f:
                    digest = hashlib.sha256(f.read()).hexdigest()
                lines.append((os.path.relpath(path, out), f"{digest}  {os.path.relpath(path, out)}\n"))
        with open(os.path.join(case_dir, "expected.sha256"), "w") as f:
            f.writelines(line for _, line in sorted(lines))


def build(name, tool, args, content, out_root):
    case_dir = os.path.join(out_root, name)
    shutil.rmtree(case_dir, ignore_errors=True)
    os.makedirs(case_dir)
    argv = [TOOLS[tool]]
    for arg in args.replace("OUT", case_dir).split():
        if "*" in arg:
            argv += sorted(os.path.basename(p) for p in glob.glob(os.path.join(content, arg)))
        else:
            argv.append(arg)
    comment = os.path.join(case_dir, "comment.txt")
    if "-z" + comment in argv:
        with open(comment, "w") as f:
            f.write("fixture comment\n")
    subprocess.run(argv, cwd=content, check=True, stdout=subprocess.DEVNULL)
    if os.path.exists(comment):
        os.remove(comment)
    record_expected(case_dir, PASSWORDS.get(name))


# ---- derived fixtures: patched names and damaged copies ---------------------------------------

def vint(buf, pos):
    value = shift = 0
    while True:
        byte = buf[pos]
        pos += 1
        value |= (byte & 0x7F) << shift
        shift += 7
        if not byte & 0x80:
            return value, pos


def patch_rar5_name(data: bytes, old: bytes, new: bytes) -> bytes:
    """Replaces a file name with one of the same length and fixes the header CRC32."""
    assert len(old) == len(new)
    out = bytearray(data)
    pos = 8
    while pos < len(out):
        size, body = vint(out, pos + 4)
        end = body + size
        kind, p = vint(out, body)
        flags, p = vint(out, p)
        data_size = 0
        if flags & 1:
            _, p = vint(out, p)
        if flags & 2:
            data_size, p = vint(out, p)
        if kind == 2:
            at = bytes(out[body:end]).find(old)
            if at >= 0:
                out[body + at:body + at + len(new)] = new
                struct.pack_into("<I", out, pos, zlib.crc32(bytes(out[pos + 4:end])))
                return bytes(out)
        pos = end + data_size
    raise SystemExit(f"{old!r} not found")


def patch_rar4_name(data: bytes, old: bytes, new: bytes) -> bytes:
    """Replaces a file name with one of the same length and fixes the header CRC16."""
    assert len(old) == len(new)
    out = bytearray(data)
    pos = 7
    while pos < len(out):
        _, kind, flags, size = struct.unpack_from("<HBHH", out, pos)
        add = 0
        if kind == 0x74:
            add = struct.unpack_from("<I", out, pos + 7)[0]
            at = bytes(out[pos:pos + size]).find(old)
            if at >= 0:
                out[pos + at:pos + at + len(new)] = new
                struct.pack_into("<H", out, pos, zlib.crc32(bytes(out[pos + 2:pos + size])) & 0xFFFF)
                return bytes(out)
        pos += size + add
    raise SystemExit(f"{old!r} not found")


class Op:
    """A change to one volume: `apply` maps its bytes to new bytes, or is None to drop it."""

    def __init__(self, apply, how):
        self.apply = apply
        self.how = how


def flip(offset: int) -> Op:
    def apply(data: bytes) -> bytes:
        out = bytearray(data)
        out[offset] ^= 0x01
        return bytes(out)
    return Op(apply, f"bit 0 of byte {offset} flipped")


def cut(length: int) -> Op:
    return Op(lambda data: data[:length], f"cut to {length} bytes")


DROP = Op(None, "left out")


def flip_first_encrypted_iv() -> Op:
    """Flips a bit in the first byte of the IV that precedes the first encrypted header, which
    the CBC decryption turns into a flipped bit in that header's CRC32."""
    def apply(data: bytes) -> bytes:
        size, body = vint(data, 8 + 4)
        return flip(body + size).apply(data)
    return Op(apply, "bit 0 of the first IV byte after the encryption header flipped")


# Names patched in place. Both source archives hold `tree/top.txt` (12 bytes; RAR4 writes the
# separator as a backslash), so every replacement is 12 bytes too. `rar` refuses to create any
# of these itself.
OLD_NAMES = {"rar5": b"tree/top.txt", "rar4": b"tree\\top.txt"}
PATCHES = [
    ("parent", b"../toppp.txt"),
    ("nested-parent", b"../../ab.txt"),
    ("embedded-parent", b"a/../b/c.txt"),
    ("absolute", b"/tmp/evil.sh"),
    ("backslash-parent", b"..\\evil2.txt"),
    ("drive", b"C:\\tempp.txt"),
]


def rename(patcher, fmt, new: bytes) -> Op:
    old = OLD_NAMES[fmt]
    shown = new.decode("latin-1").replace("\0", "\\0")
    return Op(lambda d: patcher(d, old, new),
              f"name `{old.decode()}` replaced by `{shown}` (same length), header CRC recomputed")


def derived_specs():
    """(name, source case, {volume: Op}, what it exercises)."""
    specs = []
    for fmt, patcher in (("rar5", patch_rar5_name), ("rar4", patch_rar4_name)):
        for key, new in PATCHES:
            specs.append((f"{fmt}-traversal-{key}", f"{fmt}-directories",
                          {"archive.rar": rename(patcher, fmt, new)},
                          f"Entry name `{new.decode()}`; must be rejected"))
    specs.append(("rar5-traversal-nul", "rar5-directories",
                  {"archive.rar": rename(patch_rar5_name, "rar5", b"tree/to\0p.tx")},
                  "Entry name with a NUL byte; must be rejected"))
    multi5 = "rar5-stored-multivolume"
    multi4 = "rar4-stored-multivolume-old-naming"
    specs += [
        ("rar5-damaged-truncated-volume", multi5, {"archive.part3.rar": cut(600)},
         "Volume 3 of 5 cut inside the file data"),
        ("rar5-damaged-flipped-data", multi5, {"archive.part2.rar": flip(700)},
         "One bit flipped in the data of volume 2; headers stay valid, so only the final checksum fails"),
        ("rar5-damaged-flipped-header", multi5, {"archive.part2.rar": flip(40)},
         "One bit flipped in the file header of volume 2, whose CRC32 no longer matches"),
        ("rar5-damaged-missing-first-volume", multi5, {"archive.part1.rar": DROP},
         "Volume 1 absent"),
        ("rar5-damaged-missing-middle-volume", multi5, {"archive.part3.rar": DROP},
         "Volume 3 absent"),
        ("rar5-damaged-missing-last-volume", multi5, {"archive.part5.rar": DROP},
         "Volume 5 absent; volume 4 says another volume follows"),
        ("rar5-damaged-encrypted-flipped-data", "rar5-encrypted-data", {"archive.rar": flip(300)},
         "One bit flipped in encrypted data; the HMAC-converted CRC32 no longer matches"),
        ("rar5-damaged-encrypted-flipped-header", "rar5-encrypted-headers",
         {"archive.rar": flip_first_encrypted_iv()},
         "A bit flipped in the IV of the first encrypted header, which corrupts its CRC32 after decryption"),
        ("rar4-damaged-truncated-volume", multi4, {"archive.r01": cut(600)},
         "`.r01` cut inside the file data"),
        ("rar4-damaged-flipped-data", multi4, {"archive.r00": flip(700)},
         "One bit flipped in the data of `.r00`; headers stay valid, so only the final checksum fails"),
        ("rar4-damaged-flipped-header", multi4, {"archive.r00": flip(30)},
         "One bit flipped in the file header of `.r00`, whose CRC16 no longer matches"),
        ("rar4-damaged-missing-first-volume", multi4, {"archive.rar": DROP}, "`.rar` absent"),
        ("rar4-damaged-missing-middle-volume", multi4, {"archive.r00": DROP}, "`.r00` absent"),
        ("rar4-damaged-missing-last-volume", multi4, {"archive.r02": DROP},
         "`.r02` absent; `.r01` says another volume follows"),
    ]
    return specs


def build_derived(out_root, spec):
    name, src, ops, _ = spec
    src_dir = os.path.join(out_root, src)
    dst = os.path.join(out_root, name)
    shutil.rmtree(dst, ignore_errors=True)
    os.makedirs(dst)
    for volume in sorted(os.listdir(src_dir)):
        if volume == "expected.sha256":
            continue
        op = ops.get(volume)
        if op is not None and op.apply is None:
            continue
        with open(os.path.join(src_dir, volume), "rb") as f:
            data = f.read()
        with open(os.path.join(dst, volume), "wb") as f:
            f.write(op.apply(data) if op else data)


# ---- README rows -----------------------------------------------------------------------------

def rows() -> None:
    lines = []
    for name, tool, args, text in BUILT:
        command = f"`{tool} {args}`".replace("OUT/", "<case>/")
        lines.append((f"fixtures/rar/{name}/",
                      f"| `fixtures/rar/{name}/` | {text} | {command}, run in the content directory; "
                      f"`expected.sha256` from `unrar7 x -p<password> archive.rar out/` | {TOOL_LABEL[tool]} |"))
    for name, src, ops, text in derived_specs():
        how = "; ".join(f"`{vol}` {op.how}" for vol, op in sorted(ops.items()))
        lines.append((f"fixtures/rar/{name}/",
                      f"| `fixtures/rar/{name}/` | {text} | copy of `fixtures/rar/{src}/`, {how}, made by "
                      f"`make-fixtures.py` | patched copy; no `rar` run |"))
    for _, line in sorted(lines):
        print(line)


def main() -> None:
    args = sys.argv[1:]
    if "--rows" in args:
        rows()
        return
    repo = os.path.abspath(args[0])
    only = set(args[args.index("--only") + 1:]) if "--only" in args else None
    out_root = os.path.join(repo, "fixtures", "rar")
    with tempfile.TemporaryDirectory() as content:
        write_content(content)
        for name, tool, argv, _ in BUILT:
            if only is None or name in only:
                build(name, tool, argv, content, out_root)
    for spec in derived_specs():
        if only is None or spec[0] in only:
            build_derived(out_root, spec)


main()
