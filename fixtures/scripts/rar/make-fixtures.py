#!/usr/bin/env python3
"""Regenerates fixtures/rar/<case>/ with the real rar and unrar binaries.

Usage: python3 -I make-fixtures.py <repo-root> [--rows | --readme | --only case ...]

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
  prose.txt, prose-2.txt   word-salad text from one lexicon, for LZ and PPMd (and solid) runs
  code.x86    x86-like code with E8/E9 calls to scattered targets, for the E8 filter
  calls.x86   the same with calls to 48 shared targets, which rar codes with the E8E9 filter
  wave.pcm    16-bit stereo audio-like samples, for the audio filter
  image.rgb   24-bit bitmap-like rows, for the RGB filter
  table.dat   32-bit records with slowly rising fields, for the delta filter
  records.dat 16-byte records, whose matches repeat their low distance bits
  mixed.bin   text, binary and random segments in turn, for LZ and PPMd blocks in one file
  far.bin     random bytes, 3 MiB of zeros, the same random bytes again: a match at 4 MiB
  wrap.bin    a random block, 3.9 MB of zeros, the block, 1 MB of zeros, the block: 5.2 MB, so the 4 MiB window wraps
  zeros.bin, random.bin, one.txt, two.txt   edge inputs
  words.txt, words2.txt, x86.bin, audio16.bin, audio24.bin, audio8.bin, bitmap.bin,
  zeros-3m.bin, pattern.bin, random-100k.bin, small.bin, tiny-*       inputs for the RAR 5.0
              compressed corpus, from corpus.py
  far-256m.bin  (only when a case needs it) 130 MiB of zeros between two copies of a marker
  pages.bin   (only when a case needs it) 64 MiB: 16384 pages of 4 KiB drawn from 256
  huge.bin    (only when a case needs it) 4.4 GiB of zeros between two markers; the case that uses
              it needs that much temporary disk space and a few minutes

Each non-error case also gets expected.sha256, written from `unrar x` output: the oracle, not
this crate. Hand-written streams (`craft5.py`, `corpus.py`) are checked the same way: whatever
unrar extracts from them is the expectation. With --rows the script prints the
fixtures/README.md table rows and runs nothing.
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

sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import corpus  # noqa: E402
import craft5  # noqa: E402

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


class Prng:
    """Deterministic 32-bit values from a SHA-256 counter stream, the same on every platform."""

    def __init__(self, label: str):
        self.label = label
        self.counter = 0
        self.pool: list = []

    def u32(self) -> int:
        if not self.pool:
            digest = hashlib.sha256(f"{self.label}:{self.counter}".encode()).digest()
            self.counter += 1
            self.pool = list(struct.unpack("<8I", digest))[::-1]
        return self.pool.pop()


SYLLABLES = ["ka", "to", "ri", "men", "sta", "lo", "ve", "an", "dor", "quil", "pa", "ne", "su",
             "bro", "ti", "gal", "fen", "ur", "mi", "zo"]


def prose(words: int, text_label: str, lexicon_label: str = "lexicon") -> bytes:
    """Word salad with a skewed word frequency, drawn from a 1500-word invented lexicon."""
    lex_rng = Prng(lexicon_label)
    lexicon = ["".join(SYLLABLES[lex_rng.u32() % len(SYLLABLES)] for _ in range(1 + lex_rng.u32() % 4))
               for _ in range(1500)]
    rng = Prng(text_label)
    out, line = [], 0
    for _ in range(words):
        x = rng.u32() >> 8
        index = (x * x // (1 << 24)) * x // (1 << 24) * 1500 // (1 << 24)
        word = lexicon[min(index, 1499)]
        if rng.u32() % 17 == 0:
            word = word.capitalize()
        if rng.u32() % 12 == 0:
            word += "."
        out.append(word)
        line += len(word) + 1
        if line > 70:
            out.append("\n")
            line = 0
    return " ".join(out).replace(" \n ", "\n").encode()


def x86_code(n: int, label: str, shared_targets: int = 0) -> bytes:
    """Instruction-like bytes with call and jump instructions whose operands are relative.

    With `shared_targets`, calls and jumps go to that many fixed addresses, which is what makes
    the converted (absolute) operands repeat and the E8E9 filter pay off."""
    rng = Prng(label)
    out = bytearray()
    targets = [rng.u32() % 0x20000 for _ in range(shared_targets)]

    def pick() -> int:
        return targets[rng.u32() % shared_targets] if shared_targets else rng.u32() % 0x20000

    while len(out) < n:
        kind = rng.u32() % 10
        if kind < 3:
            out += b"\xE8" + struct.pack("<i", pick() - len(out) - 5)
        elif kind == 3:
            out += b"\xE9" + struct.pack("<i", pick() - len(out) - 5)
        elif kind < 7:
            out += bytes([0x8B, 0x45, rng.u32() % 256, 0x89, 0x5D, rng.u32() % 256])
        else:
            out += bytes([0x55, 0x8B, 0xEC, 0x83, 0xEC, rng.u32() % 64, 0x90])
    return bytes(out[:n])


def pcm16(n: int, label: str) -> bytes:
    """Stereo 16-bit samples: two integer triangle waves plus noise, a different phase per channel."""
    rng = Prng(label)
    out = bytearray()
    t = 0
    while len(out) < n:
        for channel in range(2):
            phase = (t * (5 + channel * 3)) % 400
            wave = abs(phase - 200) * 90 - 9000
            phase2 = (t * 23) % 97
            wave += (phase2 - 48) * 40
            wave += rng.u32() % 160 - 80
            out += struct.pack("<h", wave)
        t += 1
    return bytes(out[:n])


def rgb_bitmap(width: int, height: int, label: str) -> bytes:
    rng = Prng(label)
    out = bytearray()
    for y in range(height):
        for x in range(width):
            out += bytes([(x * 3 + y) & 255, (x * 2 + y * 2) & 255, ((x + y) // 2 + rng.u32() % 8) & 255])
    return bytes(out)


def records32(rows: int, label: str) -> bytes:
    rng = Prng(label)
    out = bytearray()
    base = 1000
    for i in range(rows):
        base += rng.u32() % 7
        out += struct.pack("<IIII", base, base * 3 + rng.u32() % 5, i, 0xDEADBEEF)
    return bytes(out)


def records16(rows: int, label: str) -> bytes:
    rng = Prng(label)
    out = bytearray()
    for i in range(rows):
        out += struct.pack("<IHHII", i * 4, rng.u32() % 4, 7, 0x01020304, rng.u32() % 3)
    return bytes(out)


def mixed(label: str) -> bytes:
    parts = [prose(5000, label + "a"), stream(label + "r1", 12000), prose(4000, label + "b"),
             x86_code(20000, label + "x"), prose(6000, label + "c"), stream(label + "r2", 9000),
             records32(2000, label + "t"), prose(3000, label + "d")]
    return b"".join(parts)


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
    put("prose.txt", prose(30_000, "prose"))
    put("prose-2.txt", prose(12_000, "prose-2"))
    put("code.x86", x86_code(150_000, "x86"))
    put("calls.x86", x86_code(150_000, "calls", shared_targets=48))
    put("wave.pcm", pcm16(160_000, "pcm"))
    put("image.rgb", rgb_bitmap(256, 180, "rgb"))
    put("table.dat", records32(10_000, "table"))
    put("records.dat", records16(40_000, "records"))
    put("mixed.bin", mixed("mixed"))
    put("far.bin", stream("far", 100_000) + bytes(3 * 1024 * 1024) + stream("far", 100_000))
    block = stream("wrap", 100_000)
    put("wrap.bin", block + bytes(3_900_000) + block + bytes(1_000_000) + block)
    put("zeros.bin", bytes(2_000_000))
    put("random.bin", stream("random", 60_000))
    put("one.txt", b"x")
    put("two.txt", b"ab")
    put("tree/top.txt", text(120))
    put("tree/dir-a/file1.txt", text(500))
    put("tree/dir-a/sub/file2.bin", stream("file2", 1500))
    os.makedirs(os.path.join(root, "tree/empty-dir"), exist_ok=True)
    os.symlink("alpha.bin", os.path.join(root, "link"))
    put("words.txt", corpus.words_text("words", 300_000))
    put("words2.txt", corpus.words_text("words2", 120_000))
    put("x86.bin", corpus.x86_code("x86", 200_000))
    put("audio16.bin", corpus.audio("audio16", 150_000, 2, 16))
    put("audio24.bin", corpus.audio("audio24", 100_000, 2, 24))
    put("audio8.bin", corpus.audio("audio8", 80_000, 1, 8))
    put("bitmap.bin", corpus.bitmap("bitmap", 150_000))
    put("zeros-3m.bin", bytes(3_000_000))
    put("pattern.bin", (b"abcdefghij" * 200_000))
    put("random-100k.bin", corpus.noise("random", 100_000))
    put("small.bin", corpus.bitmap("small", 4000))
    put("tiny-1.bin", b"Z")
    put("tiny-100.txt", text(100))
    put("tiny-2k.txt", text(2000))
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
    # ---- compressed RAR 5.0 corpus ----
    ('rar5-method-1', "rar7", 'a -m1 -ep OUT/archive.rar words.txt',
     'Method 1 (fastest) on 300 KB of text'),
    ('rar5-method-2', "rar7", 'a -m2 -ep OUT/archive.rar words.txt',
     'Method 2 (fast) on 300 KB of text'),
    ('rar5-method-3', "rar7", 'a -m3 -ep OUT/archive.rar words.txt',
     'Method 3 (normal) on 300 KB of text'),
    ('rar5-method-4', "rar7", 'a -m4 -ep OUT/archive.rar words.txt',
     'Method 4 (good) on 300 KB of text'),
    ('rar5-method-5', "rar7", 'a -m5 -ep OUT/archive.rar words.txt',
     'Method 5 (best) on 300 KB of text'),
    ('rar5-dict-128k', "rar7", 'a -m3 -md128k -ep OUT/archive.rar words.txt x86.bin',
     '128 KiB dictionary over 600 KB of data, so the window wraps; decoders use at least 256 KiB'),
    ('rar5-dict-4m', "rar7", 'a -m3 -md4m -ep OUT/archive.rar words.txt bitmap.bin',
     '4 MiB requested over 500 KB of data: rar records the 512 KiB it needs'),
    ('rar5-dict-256m-small-data', "rar7", 'a -m3 -md256m -ep OUT/archive.rar words.txt',
     '256 MiB requested over 300 KB of data: rar records 512 KiB, not 256 MiB'),
    ('rar5-dict-256m', "rar7", 'a -m3 -md256m -ep OUT/archive.rar far-256m.bin',
     'A real 256 MiB dictionary: 136 MB of zeros between two copies of a 3000-byte marker, so the second is a match 130 MiB back; the archive is 10 KB'),
    ('rar5-dict-4608m-version1', "rar7", 'a -m1 -md8g -ep OUT/archive.rar huge.bin',
     'Algorithm version 1 with a 4.5 GiB dictionary: 4.7 GB of zeros between two markers, a match 4.7 GB back (distance slots 64 and up); needs a raised dictionary cap and a 4.7 GB window, so its extraction test is ignored by default'),
    ('rar5-bench-64m', "rar7", 'a -m3 -ep OUT/archive.rar pages.bin',
     '64 MiB of 4 KiB pages drawn from a set of 256, which the decompression benchmark extracts: 256 literal pages and 16384 long matches in a 1.1 MB archive'),
    ('rar5-solid-reused-tables', "rar7", 'a -s -m3 -ep OUT/archive.rar pattern.bin small.bin zeros-3m.bin',
     'Solid chain whose second entry opens with a block that has no tables of its own: rar ends each entry with a block that carries the next entry\'s tables, so the decoder has to read to the block marked last and not stop when the output is complete'),
    ('rar5-solid-mixed', "rar7", 'a -s -m3 -ep OUT/archive.rar words.txt words2.txt x86.bin audio16.bin bitmap.bin random-100k.bin zeros-3m.bin',
     'Solid archive of text, x86 code, audio, a bitmap, incompressible and constant data; later entries match earlier ones'),
    ('rar5-solid-dict128k', "rar7", 'a -s -m3 -md128k -ep OUT/archive.rar words.txt words2.txt x86.bin',
     'Solid archive whose window wraps while it moves from one entry to the next'),
    ('rar5-solid-m5', "rar7", 'a -s -m5 -ep OUT/archive.rar words.txt words2.txt x86.bin',
     'Solid archive at method 5'),
    ('rar5-compressed-multivolume', "rar7", 'a -m3 -ep -v64k OUT/archive.rar words.txt',
     'Compressed entry split across `.partN.rar` volumes; blocks straddle the volume boundaries'),
    ('rar5-solid-multivolume', "rar7", 'a -s -m3 -ep -v100k OUT/archive.rar words.txt words2.txt x86.bin',
     'Solid chain across volumes'),
    ('rar5-compressed-encrypted', "rar7", f'a -m3 -ep -p{PASSWORD} OUT/archive.rar words.txt x86.bin',
     f'Compressed and encrypted data, plain headers; password `{PASSWORD}`'),
    ('rar5-compressed-encrypted-headers', "rar7", f'a -m3 -ep -hp{PASSWORD} OUT/archive.rar words.txt',
     f'Compressed data with encrypted headers; password `{PASSWORD}`'),
    ('rar5-solid-encrypted', "rar7", f'a -s -m3 -ep -p{PASSWORD} OUT/archive.rar words.txt words2.txt x86.bin',
     f'Solid chain of encrypted entries, each with its own salt and IV; password `{PASSWORD}`'),
    ('rar5-compressed-encrypted-multivolume', "rar7", f'a -m3 -ep -v64k -p{PASSWORD} OUT/archive.rar words.txt',
     f'Compressed, encrypted and split: one CBC stream across volumes; password `{PASSWORD}`'),
    ('rar5-filter-x86', "rar7", 'a -m3 -ep OUT/archive.rar x86.bin',
     'x86 code that rar filters with the E8/E9 filter'),
    ('rar5-filter-x86-calls', "rar7", 'a -m3 -mcE+ -ep OUT/archive.rar x86.bin',
     'x86 code forced through `-mcE+`, which rar writes as the E8-only filter'),
    ('rar5-filter-delta-audio', "rar7", 'a -m3 -ep OUT/archive.rar audio16.bin audio24.bin audio8.bin',
     '16-bit stereo, 24-bit stereo and 8-bit mono samples that rar filters with delta'),
    ('rar5-filter-delta-bitmap', "rar7", 'a -m3 -ep OUT/archive.rar bitmap.bin',
     '24-bit pixel rows that rar filters with delta'),
    ('rar5-filter-delta-2ch', "rar7", 'a -m3 -mc2D+ -ep OUT/archive.rar audio16.bin',
     'Delta filter forced to 2 channels'),
    ('rar5-filter-delta-3ch', "rar7", 'a -m3 -mc3D+ -ep OUT/archive.rar bitmap.bin',
     'Delta filter forced to 3 channels'),
    ('rar5-filter-delta-4ch', "rar7", 'a -m3 -mc4D+ -ep OUT/archive.rar audio16.bin',
     'Delta filter forced to 4 channels'),
    ('rar5-data-constant', "rar7", 'a -m3 -ep OUT/archive.rar zeros-3m.bin pattern.bin',
     '3 MB of zeros and 2 MB of a ten-byte pattern: a handful of very long matches each'),
    ('rar5-data-incompressible', "rar7", 'a -m3 -ep OUT/archive.rar random-100k.bin',
     'Random bytes at -m3: rar stores them, so the entry is method 0'),
    ('rar5-data-tiny', "rar7", 'a -m3 -ep OUT/archive.rar tiny-1.bin tiny-100.txt tiny-2k.txt empty.dat',
     'Entries of 1, 100 and 2000 bytes and an empty one, at -m3'),
    ('rar5-data-tiny-solid', "rar7", 'a -s -m3 -ep OUT/archive.rar tiny-1.bin tiny-100.txt tiny-2k.txt empty.dat',
     'The same tiny entries in a solid chain'),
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
    ("rar4-lz-m1", "rar6", "a -ma4 -m1 -ep OUT/archive.rar prose.txt table.dat",
     "LZ method 1 (fastest) over text and 32-bit records"),
    ("rar4-lz-m2", "rar6", "a -ma4 -m2 -ep OUT/archive.rar prose.txt table.dat",
     "LZ method 2 over text and 32-bit records"),
    ("rar4-lz-m3", "rar6", "a -ma4 -m3 -ep OUT/archive.rar prose.txt table.dat",
     "LZ method 3 (normal) over text and 32-bit records"),
    ("rar4-lz-m4", "rar6", "a -ma4 -m4 -ep OUT/archive.rar prose.txt table.dat",
     "LZ method 4 over text and 32-bit records"),
    ("rar4-lz-m5", "rar6", "a -ma4 -m5 -ep OUT/archive.rar prose.txt table.dat",
     "LZ method 5 (best) over text and 32-bit records"),
    ("rar4-lz-dict-64k", "rar6", "a -ma4 -m5 -md64k -ep OUT/archive.rar prose.txt records.dat",
     "LZ with the smallest dictionary, 64 KiB"),
    ("rar4-lz-dict-4m", "rar6", "a -ma4 -m5 -md4096k -ep OUT/archive.rar far.bin",
     "LZ with the largest dictionary: a 100000-byte block repeated after 3 MiB of zeros, which "
     "is the longest distance slots"),
    ("rar4-lz-wrap", "rar6", "a -ma4 -m5 -md4096k -ep OUT/archive.rar wrap.bin",
     "LZ over 5.2 MB with matches of 4 MB and 1 MB, so the largest window wraps while matches reach across it"),
    ("rar4-lz-records", "rar6", "a -ma4 -m5 -ep OUT/archive.rar records.dat",
     "LZ over 16-byte records, whose matches reuse the low distance bits"),
    ("rar4-lz-edge", "rar6", "a -ma4 -m3 -ep OUT/archive.rar one.txt two.txt random.bin zeros.bin",
     "A 1-byte and a 2-byte file, incompressible data that rar stores, and 2 MB of zeros that compress to bytes"),
    ("rar4-lz-solid", "rar6", "a -ma4 -m3 -s -ep OUT/archive.rar prose.txt prose-2.txt table.dat records.dat",
     "Solid LZ: later files match earlier ones, and the window carries over"),
    ("rar4-lz-solid-incompressible", "rar6", "a -ma4 -m5 -s -ep OUT/archive.rar prose.txt random.bin table.dat",
     "Solid LZ with an incompressible file, which rar still codes as compressed data inside a solid chain"),
    ("rar4-lz-solid-delta", "rar6", "a -ma4 -m3 -s -ds -mc2d+ -ep OUT/archive.rar prose.txt prose-2.txt table.dat one.txt",
     "Solid LZ with the delta filter forced on, where rar ends an entry with an empty block before the end marker, so the next entry has no table header"),
    ("rar4-lz-multivolume", "rar6", "a -ma4 -m3 -vn -v16k -ep OUT/archive.rar prose.txt table.dat",
     "Compressed LZ data split across volumes (`.rar`, `.r00`, ...), entries continuing between volumes"),
    ("rar4-lz-solid-multivolume", "rar6", "a -ma4 -m3 -s -v24k -ep OUT/archive.rar prose.txt prose-2.txt table.dat",
     "Solid LZ split across `.partN.rar` volumes"),
    ("rar4-ppmd", "rar6", "a -ma4 -m3 -mct+ -ep OUT/archive.rar prose.txt mixed.bin",
     "PPMd (`-mct+`) over text and a file of text, binary and random segments"),
    ("rar4-ppmd-order2", "rar6", "a -ma4 -m3 -mc2:16t+ -ep OUT/archive.rar prose.txt",
     "PPMd at order 2 with 16 MB of model memory"),
    ("rar4-ppmd-order63", "rar6", "a -ma4 -m3 -mc63:16t+ -ep OUT/archive.rar prose.txt",
     "PPMd at order 63, which the header encodes as a stepped value"),
    ("rar4-ppmd-restart", "rar6", "a -ma4 -m3 -mc12:1t+ -ep OUT/archive.rar prose.txt mixed.bin",
     "PPMd with 1 MB of model memory, so the model runs out and restarts many times"),
    ("rar4-ppmd-auto", "rar6", "a -ma4 -m5 -mct -ep OUT/archive.rar mixed.bin",
     "PPMd chosen by rar for the text parts of a mixed file, so LZ and PPMd blocks alternate"),
    ("rar4-ppmd-solid", "rar6", "a -ma4 -m3 -mct+ -s -ep OUT/archive.rar prose.txt prose-2.txt table.dat",
     "Solid PPMd: the model carries over between entries"),
    ("rar4-ppmd-solid-auto", "rar6", "a -ma4 -m5 -s -ds -mct -ep OUT/archive.rar prose.txt table.dat prose-2.txt records.dat",
     "Solid entries in the order given (`-ds`) that rar codes with PPMd or LZ as the data suggests, so a solid chain goes from PPMd to LZ and back"),
    ("rar4-ppmd-multivolume", "rar6", "a -ma4 -m3 -mct+ -v12k -ep OUT/archive.rar prose.txt",
     "PPMd data split across volumes"),
    ("rar4-filter-then-ppmd", "rar6", "a -ma4 -m3 -mce+ -mct+ -ep OUT/archive.rar code.x86",
     "An E8 filter in an LZ block, then a PPMd block, in one file"),
    ("rar4-filter-e8", "rar6", "a -ma4 -m3 -mce+ -ep OUT/archive.rar code.x86",
     "x86 call filter over code-like data"),
    ("rar4-filter-e8e9", "rar6", "a -ma4 -m3 -ep OUT/archive.rar calls.x86",
     "x86 call and jump filter, which rar picks itself (with no `-mc` switch) when calls repeat their targets"),
    ("rar4-filter-rgb", "rar6", "a -ma4 -m3 -mcc+ -ep OUT/archive.rar image.rgb",
     "True-colour filter over 24-bit bitmap-like rows"),
    ("rar4-filter-audio", "rar6", "a -ma4 -m3 -mc4a+ -ep OUT/archive.rar wave.pcm",
     "Audio filter over 16-bit stereo samples (4 byte channels)"),
    ("rar4-filter-delta", "rar6", "a -ma4 -m3 -mc4d+ -ep OUT/archive.rar table.dat",
     "Delta filter over 32-bit records (4 byte channels)"),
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


def sha256_file(path: str) -> str:
    digest = hashlib.sha256()
    with open(path, "rb") as f:
        while chunk := f.read(1 << 24):
            digest.update(chunk)
    return digest.hexdigest()


def record_expected(case_dir: str, password) -> None:
    with tempfile.TemporaryDirectory() as out:
        # -md16g lifts unrar's own cap on the dictionary it will extract with.
        cmd = [UNRAR7, "x", "-idq", "-y", "-md16g", f"-p{password}" if password else "-p-",
               first_volume(case_dir), out + "/"]
        subprocess.run(cmd, check=True)
        lines = []
        for base, _, files in os.walk(out):
            for name in files:
                path = os.path.join(base, name)
                if os.path.islink(path):
                    continue
                rel = os.path.relpath(path, out)
                lines.append((rel, f"{sha256_file(path)}  {rel}\n"))
        with open(os.path.join(case_dir, "expected.sha256"), "w") as f:
            f.writelines(line for _, line in sorted(lines))


def write_big(content: str, name: str) -> None:
    """Writes far-256m.bin, huge.bin or pages.bin, which are too large to make for every run."""
    path = os.path.join(content, name)
    if os.path.exists(path):
        return
    with open(path, "wb") as f:
        if name == "far-256m.bin":
            f.write(corpus.far_match("far"))
        elif name == "pages.bin":
            f.write(corpus.pages("pages"))
        else:
            marker = corpus.noise("huge", 3000)
            f.write(marker)
            zeros = bytes(1 << 20)
            for _ in range(4500):
                f.write(zeros)
            f.write(marker)
            f.write(corpus.noise("huge-tail", 500))


def build(name, tool, args, content, out_root):
    for big in ("far-256m.bin", "huge.bin", "pages.bin"):
        if big in args.split():
            write_big(content, big)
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


def build_crafted(name, out_root):
    case_dir = os.path.join(out_root, name)
    shutil.rmtree(case_dir, ignore_errors=True)
    os.makedirs(case_dir)
    if name in corpus.HOSTILE:
        with open(os.path.join(case_dir, "archive.rar"), "wb") as f:
            f.write(corpus.HOSTILE[name][0]())
        return
    builder, _ = corpus.CRAFTED[name]
    with open(os.path.join(case_dir, "archive.rar"), "wb") as f:
        f.write(craft5.archive(builder()))
    record_expected(case_dir, None)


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


def patch_rar4_unpack_version(data: bytes, version: int) -> bytes:
    """Sets the unpack version of every compressed file header and fixes the header CRC16."""
    out = bytearray(data)
    pos = 7
    while pos < len(out):
        _, kind, _, size = struct.unpack_from("<HBHH", out, pos)
        add = 0
        if kind == 0x74:
            add = struct.unpack_from("<I", out, pos + 7)[0]
            method_at = pos + 7 + 4 + 4 + 1 + 4 + 4 + 1
            if out[method_at] != 0x30:
                out[method_at - 1] = version
                struct.pack_into("<H", out, pos, zlib.crc32(bytes(out[pos + 2:pos + size])) & 0xFFFF)
        pos += size + add
    return bytes(out)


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


def first_data_offset(data: bytes) -> int:
    """Where the first file entry's data starts in a RAR 5.0 volume."""
    pos = 8
    while pos < len(data):
        size, body = vint(data, pos + 4)
        kind, p = vint(data, body)
        flags, p = vint(data, p)
        data_size = 0
        if flags & 1:
            _, p = vint(data, p)
        if flags & 2:
            data_size, p = vint(data, p)
        if kind == 2:
            return body + size
        pos = body + size + data_size
    raise SystemExit("no file header")


def flip_in_first_block(offset: int) -> Op:
    """Flips a bit `offset` bytes into the first file's compressed data, which begins with the
    first block's header."""
    def apply(data: bytes) -> bytes:
        return flip(first_data_offset(data) + offset).apply(data)
    return Op(apply, f"bit 0 of byte {offset} of the first entry's compressed data flipped")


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
    for version, what in ((15, "RAR 1.5"), (20, "RAR 2.0"), (26, "RAR 2.0 with large file support")):
        specs.append((f"rar4-legacy-v{version}", "rar4-compressed",
                      {"archive.rar": Op(lambda d, v=version: patch_rar4_unpack_version(d, v),
                                         f"unpack version of compressed entries set to {version}, "
                                         "header CRC recomputed")},
                      f"A compressed entry that claims to need {what} to extract; must be refused as a legacy method"))
    multi5 = "rar5-stored-multivolume"
    multi4 = "rar4-stored-multivolume-old-naming"
    specs += [
        ("rar5-damaged-compressed-flipped-data", "rar5-method-3", {"archive.rar": flip(40_000)},
         "One bit flipped in the middle of the compressed data, which may decode to other bytes "
         "or to nonsense, and must never pass the checksum"),
        ("rar5-damaged-compressed-flipped-tables", "rar5-method-3", {"archive.rar": flip_in_first_block(9)},
         "One bit flipped in the Huffman table definition at the start of the first block"),
        ("rar5-damaged-compressed-flipped-block-header", "rar5-method-3",
         {"archive.rar": flip_in_first_block(0)},
         "One bit flipped in the first block's flags byte, which its checksum byte no longer matches"),
        ("rar5-damaged-solid-flipped-data", "rar5-solid-m5", {"archive.rar": flip(30_000)},
         "One bit flipped in the first entry of a solid chain, which every entry after it depends on"),
        ("rar5-damaged-compressed-multivolume-flipped", "rar5-compressed-multivolume",
         {"archive.part2.rar": flip(5_000)},
         "One bit flipped in the compressed data of volume 2 of 5"),
        ("rar5-damaged-compressed-encrypted-flipped", "rar5-compressed-encrypted-multivolume",
         {"archive.part2.rar": flip(20_000)},
         "One bit flipped in encrypted compressed data: CBC garbles the block and the next one"),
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
    if name.startswith("rar4-legacy-"):
        # The content is the source's; only the claimed unpack version differs.
        shutil.copy(os.path.join(src_dir, "expected.sha256"), dst)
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

def table_rows() -> list:
    lines = []
    for name, tool, args, text in BUILT:
        command = f"`{tool} {args}`".replace("OUT/", "<case>/")
        lines.append((f"fixtures/rar/{name}/",
                      f"| `fixtures/rar/{name}/` | {text} | {command}, run in the content directory; "
                      f"`expected.sha256` from `unrar7 x -md16g -p<password> archive.rar out/` | {TOOL_LABEL[tool]} |"))
    for name, (_, text) in corpus.CRAFTED.items():
        lines.append((f"fixtures/rar/{name}/",
                      f"| `fixtures/rar/{name}/` | {text} | written by `corpus.crafted_{name.split('crafted-')[1].replace('-', '_')}()` "
                      f"through `craft5.archive()`; `expected.sha256` from `unrar7 x -md16g archive.rar out/` "
                      f"| `craft5.py` + RAR 7.23 `unrar` |"))
    for name, (builder, text) in corpus.HOSTILE.items():
        lines.append((f"fixtures/rar/{name}/",
                      f"| `fixtures/rar/{name}/` | {text}; extraction must fail | written by "
                      f"`corpus.{builder.__name__}()` through `craft5.archive()`; no `expected.sha256` "
                      f"| `craft5.py` |"))
    for name, src, ops, text in derived_specs():
        how = "; ".join(f"`{vol}` {op.how}" for vol, op in sorted(ops.items()))
        lines.append((f"fixtures/rar/{name}/",
                      f"| `fixtures/rar/{name}/` | {text} | copy of `fixtures/rar/{src}/`, {how}, made by "
                      f"`make-fixtures.py` | patched copy; no `rar` run |"))
    return sorted(lines)


def rows() -> None:
    for _, line in table_rows():
        print(line)


def update_readme(repo: str) -> None:
    """Replaces the rows of the cases this script makes in fixtures/README.md, keeping the rest."""
    path = os.path.join(repo, "fixtures", "README.md")
    with open(path) as f:
        lines = f.read().split("\n")
    made = {key for key, _ in table_rows()}
    first = next(i for i, line in enumerate(lines) if line.startswith("| `fixtures/"))
    last = max(i for i, line in enumerate(lines) if line.startswith("| `fixtures/"))
    kept = []
    for line in lines[first:last + 1]:
        key = line.split("|")[1].strip().strip("`")
        if key not in made:
            kept.append((key, line))
    others = [row for row in kept if not row[0].startswith("fixtures/rar/")]
    ours = sorted([row for row in kept if row[0].startswith("fixtures/rar/")] + table_rows())
    lines[first:last + 1] = [line for _, line in others + ours]
    with open(path, "w") as f:
        f.write("\n".join(lines))


def main() -> None:
    args = sys.argv[1:]
    if "--rows" in args:
        rows()
        return
    repo = os.path.abspath(args[0])
    if "--readme" in args:
        update_readme(repo)
        return
    only = set(args[args.index("--only") + 1:]) if "--only" in args else None
    out_root = os.path.join(repo, "fixtures", "rar")
    with tempfile.TemporaryDirectory() as content:
        write_content(content)
        for name, tool, argv, _ in BUILT:
            if only is None or name in only:
                build(name, tool, argv, content, out_root)
    for name in [*corpus.CRAFTED, *corpus.HOSTILE]:
        if only is None or name in only:
            build_crafted(name, out_root)
    for spec in derived_specs():
        if only is None or spec[0] in only:
            build_derived(out_root, spec)


if __name__ == "__main__":
    main()
