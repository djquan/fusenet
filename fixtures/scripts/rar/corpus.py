"""Deterministic inputs for the compressed RAR 5.0 fixtures, and the hand-written streams.

Everything here is a pure function of its arguments: randomness comes from SHA-256 in counter
mode, never from `random`, and nothing uses floating point, so the same bytes come out on every
machine and Python version. The archives built from them are not reproducible (rar stamps times
and salts), which is why they are checked in.
"""
import hashlib

import craft5 as c


class Rng:
    """A SHA-256 counter-mode generator with the few methods of `random.Random` used here."""

    def __init__(self, label: str):
        self.label, self.counter, self.buf = label, 0, b""

    def bytes(self, n: int) -> bytes:
        while len(self.buf) < n:
            self.buf += hashlib.sha256(f"{self.label}:{self.counter}".encode()).digest()
            self.counter += 1
        out, self.buf = self.buf[:n], self.buf[n:]
        return out

    def getrandbits(self, k: int) -> int:
        n = (k + 7) // 8
        return int.from_bytes(self.bytes(n), "little") & ((1 << k) - 1)

    def randrange(self, n: int) -> int:
        return self.getrandbits(32) % n

    def randint(self, a: int, b: int) -> int:
        return a + self.randrange(b - a + 1)

    def choice(self, seq):
        return seq[self.randrange(len(seq))]

    def random(self) -> float:
        return self.getrandbits(32) / 2**32

    def shuffle(self, items) -> None:
        for i in range(len(items) - 1, 0, -1):
            j = self.randrange(i + 1)
            items[i], items[j] = items[j], items[i]


# ---- inputs ----------------------------------------------------------------------------------

def noise(label: str, n: int) -> bytes:
    return Rng(label).bytes(n)


def words_text(label: str, n: int) -> bytes:
    """Lines of lower-case words from a made-up vocabulary: compresses about 3 to 1."""
    rng = Rng(label)
    vocab = [
        "".join(chr(97 + rng.randrange(26)) for _ in range(rng.randint(2, 9))) for _ in range(500)
    ]
    out, size = [], 0
    while size < n:
        line = " ".join(rng.choice(vocab) for _ in range(rng.randint(5, 14))) + ".\n"
        out.append(line)
        size += len(line)
    return "".join(out).encode()[:n]


def triangle(i: int, period: int, amplitude: int) -> int:
    phase = i % period
    half = period // 2
    rising = phase if phase < half else period - phase
    return (rising * 2 * amplitude) // half - amplitude


def audio(label: str, n: int, channels: int, bits: int) -> bytes:
    """Interleaved integer PCM: two slow triangle waves per channel plus a little noise, so
    neighbouring samples of one channel are close, which is what the delta filter exploits."""
    rng = Rng(label)
    out = bytearray()
    i = 0
    while len(out) < n:
        for ch in range(channels):
            v = triangle(i, 211 + 29 * ch, 9000) + triangle(i, 1031, 3000) + rng.randrange(40)
            if bits == 16:
                out += (v & 0xFFFF).to_bytes(2, "little")
            elif bits == 24:
                out += ((v * 256 + rng.randrange(256)) & 0xFFFFFF).to_bytes(3, "little")
            else:
                out.append((v // 80 + 128) & 0xFF)
        i += 1
    return bytes(out[:n])


def bitmap(label: str, n: int, width: int = 160) -> bytes:
    """Rows of 24-bit pixels whose colours drift smoothly across and down."""
    rng = Rng(label)
    out, y = bytearray(), 0
    while len(out) < n:
        for x in range(width):
            out += bytes(((x * (k + 1) + y * 3 + rng.randrange(4)) & 0xFF) for k in range(3))
        y += 1
    return bytes(out[:n])


def x86_code(label: str, n: int) -> bytes:
    """Imitation x86: opcode-like bytes with calls and jumps to a few dozen function
    addresses, which is the shape the E8/E9 filter makes compressible."""
    rng = Rng(label)
    funcs = [rng.randint(0x1000, n) for _ in range(40)]
    common = [0x55, 0x89, 0xE5, 0x8B, 0x45, 0x08, 0x5D, 0xC3, 0x83, 0xEC, 0x10, 0x31, 0xC0, 0x90]
    out = bytearray()
    while len(out) < n:
        r, pos = rng.random(), len(out)
        if r < 0.12:
            out += b"\xe8" + ((rng.choice(funcs) - (pos + 5)) & 0xFFFFFFFF).to_bytes(4, "little")
        elif r < 0.17:
            out += b"\xe9" + ((rng.choice(funcs) - (pos + 5)) & 0xFFFFFFFF).to_bytes(4, "little")
        elif r < 0.5:
            out += bytes(rng.choice(common) for _ in range(rng.randint(1, 5)))
        else:
            out += rng.bytes(rng.randint(1, 4))
    return bytes(out[:n])


def pages(label: str) -> bytes:
    """64 MiB made of 16384 pages of 4 KiB, each picked from the same 256 random pages: rar
    stores the 256 pages once and a match for every other page, about 1.1 MB in all."""
    base = [noise(f"{label}-page-{i}", 4096) for i in range(256)]
    order = Rng(f"{label}-order")
    return b"".join(base[order.randrange(256)] for _ in range(16384))


def far_match(label: str) -> bytes:
    """A marker, 130 MiB of zeros, the marker again, and a tail: the second marker is a match
    130 MiB back, which needs a dictionary of 256 MiB. Compresses to about 10 KB."""
    marker = noise(label, 3000)
    return marker + bytes(130 * 1024 * 1024) + marker + noise(label + "-tail", 500)


# ---- hand-written streams --------------------------------------------------------------------

def x86_blob(rng, n):
    operands = [
        0x1234, 0x00FFFFFF, 0x01000000, 0x7FFFFFFF, 0x80000000, 0xFFFFFF00, 0xFFFFFFF0,
        0xFFFFFFFF, 0xFF000000, 0xFEFFFFFF, 0x00000000, 0x00000001, 0xE8E8E8E8,
    ]
    out = bytearray()
    while len(out) < n:
        r = rng.random()
        if r < 0.15:
            out += bytes([rng.choice([0xE8, 0xE9])]) + rng.choice(operands).to_bytes(4, "little")
        elif r < 0.3:
            out += bytes([rng.choice([0xE8, 0xE9])]) + rng.bytes(4)
        else:
            out += rng.bytes(rng.randint(1, 6))
    return bytes(out[:n])


def arm_blob(rng, n):
    edge = [0, 1, 0xFFFFFF, 0x800000, 0x7FFFFF]
    out = bytearray()
    while len(out) < n:
        r = rng.random()
        if r < 0.4:
            out += (0xEB000000 | rng.getrandbits(24)).to_bytes(4, "little")
        elif r < 0.5:
            out += (0xEB000000 | rng.choice(edge)).to_bytes(4, "little")
        else:
            out += rng.bytes(4)
    return bytes(out[:n])


class Entry:
    """A stream plus the total of what it will decode to, which the entry header declares."""

    def __init__(self, stream=None):
        self.stream = stream or c.Stream()
        self.total = 0

    def lit(self, data):
        self.stream.lit(data)
        self.total += len(data)

    def match(self, dist, length):
        self.stream.match(dist, length)
        self.total += length

    def rep(self, index, length):
        self.stream.rep(index, length)
        self.total += length

    def repeat_last(self):
        self.stream.repeat_last()
        self.total += self.stream.last_len


def fill(e, rng, n):
    """`n` bytes that cost almost nothing to store: a short seed and long matches of it."""
    seed = min(n, 1024)
    e.lit(rng.bytes(seed))
    left = n - seed
    while left:
        step = min(4098, left)
        if step < 3:
            e.lit(rng.bytes(step))
        else:
            e.match(1024, step)
        left -= step


def crafted_filters():
    """Every filter kind, with lengths from 4 up to 40000, offsets that need one and two bytes,
    two filters declared at once, filters back to back, one that spans a block boundary, and the
    delta channel counts 1 to 32. The ARM filter is the only way to reach that decoder: rar never
    writes it."""
    rng = Rng("crafted-filters")
    e = Entry()
    s = e.stream
    s.filter(c.X86, 0, 64)
    e.lit(x86_blob(rng, 64))
    e.lit(rng.bytes(20))
    s.filter(c.X86_JUMPS, 0, 100)
    e.lit(x86_blob(rng, 100))
    e.lit(rng.bytes(3))
    s.filter(c.ARM, 4, 128)
    e.lit(rng.bytes(4))
    e.lit(arm_blob(rng, 128))
    for channels, n in [(1, 50), (2, 64), (3, 100), (4, 77), (7, 70), (31, 400), (32, 300)]:
        s.filter(c.DELTA, 0, n, channels)
        e.lit(rng.bytes(n))
    s.filter(c.X86, 10, 40)
    s.filter(c.ARM, 60, 40)
    e.lit(rng.bytes(10))
    e.lit(x86_blob(rng, 40))
    e.lit(rng.bytes(10))
    e.lit(arm_blob(rng, 40))
    s.filter(c.X86, 0, 5)
    s.filter(c.DELTA, 5, 4, 2)
    s.filter(c.ARM, 9, 4)
    e.lit(x86_blob(rng, 5))
    e.lit(rng.bytes(4))
    e.lit(arm_blob(rng, 4))
    s.filter(c.DELTA, 0, 200, 3)
    e.lit(rng.bytes(90))
    s.new_block(c.Tables.complete())
    e.lit(rng.bytes(110))
    e.lit(rng.bytes(30))
    s.filter(c.X86_JUMPS, 300, 60)
    e.lit(rng.bytes(300))
    e.lit(x86_blob(rng, 60))
    s.filter(c.X86, 0, 20000)
    e.lit(x86_blob(rng, 20000))
    s.filter(c.DELTA, 0, 12000, 5)
    e.lit(rng.bytes(12000))
    e.lit(rng.bytes(100))
    # Lengths that need three bytes.
    s.filter(c.X86_JUMPS, 0, 70000)
    fill(e, rng, 70000)
    s.filter(c.DELTA, 0, 100000, 3)
    fill(e, rng, 100000)
    # Ranges up to the window, and the degenerate ones unrar accepts.
    for kind in (c.DELTA, c.X86, c.ARM):
        s.filter(kind, 0, 3, 2)
        e.lit(rng.bytes(3))
    s.filter(c.DELTA, 0, 262143, 4)
    fill(e, rng, 262143)
    return [("filters.bin", e.total, e.stream, c.compression_info())]


def crafted_matches():
    """A 1.6 MB history built from a 1 KB seed, then every length code at its smallest and
    largest value, every distance slot at its smallest and largest distance, and the
    repeat-distance cache used in every position."""
    rng = Rng("crafted-matches")
    e = Entry()

    def max_len(dist):
        return 4097 + (dist > 0x100) + (dist > 0x2000) + (dist > 0x40000)

    def min_len(dist):
        return 2 + (dist > 0x100) + (dist > 0x2000) + (dist > 0x40000)

    e.lit(rng.bytes(1024))
    for _ in range(400):
        e.match(1024, 4098)
    for code in range(44):
        if code < 8:
            lo = hi = 2 + code
        else:
            bits = code // 4 - 1
            lo = 2 + ((4 | (code & 3)) << bits)
            hi = lo + (1 << bits) - 1
        e.match(100, lo)
        e.match(100, hi)
    history, slot = e.total, 0
    while True:
        if slot < 4:
            lo = hi = slot + 1
        else:
            bits = slot // 2 - 1
            lo = 1 + ((2 | (slot & 1)) << bits)
            hi = lo + (1 << bits) - 1
        if lo > history:
            break
        for dist in sorted({lo, min(hi, history)}):
            e.match(dist, rng.randint(min_len(dist), min(max_len(dist), 300)))
        slot += 1
    for dist in (7, 77, 777, 7777):
        e.match(dist, 20)
    for index in (3, 2, 1, 0, 0, 1, 3, 2, 2, 3, 0):
        e.rep(index, rng.randint(2, 600))
        e.repeat_last()
    e.lit(rng.bytes(17))
    return [("matches.bin", e.total, e.stream, c.compression_info(dictionary_shift=5))]


def _complete_lengths(rng, n):
    """Code lengths for `n` symbols that fill the code space, none longer than 15 bits."""
    leaves = [0]
    while len(leaves) < n:
        i = rng.choice([k for k, depth in enumerate(leaves) if depth < 15])
        depth = leaves.pop(i)
        leaves += [depth + 1, depth + 1]
    rng.shuffle(leaves)
    return leaves


def crafted_tables():
    """Blocks that switch between incomplete and complete tables, with and without the
    run-length escapes, and a table with lengths from 1 to 15 over a sparse alphabet."""
    rng = Rng("crafted-tables")
    e = Entry(c.Stream(c.Tables.incomplete()))
    s = e.stream

    def chunk():
        e.lit(rng.bytes(200))
        e.match(150, 40)
        e.match(60, 12)
        e.match(1000 if e.total > 1000 else 100, 33)
        e.lit(bytes(rng.choice(b"abcde") for _ in range(300)))

    chunk()
    s.new_block(c.Tables.complete(compress=True))
    chunk()
    s.new_block(c.Tables.incomplete(compress=True))
    chunk()
    s.new_block(c.Tables.complete())
    chunk()
    used = list(range(0, 256, 7)) + list(range(257, 306))
    literals = [0] * 306
    for symbol, length in zip(used, _complete_lengths(rng, len(used))):
        literals[symbol] = length
    s.new_block(
        c.Tables(
            literals,
            _complete_lengths(rng, 64),
            _complete_lengths(rng, 16),
            _complete_lengths(rng, 44),
            compress=True,
        )
    )
    e.lit(bytes(rng.choice(range(0, 256, 7)) for _ in range(400)))
    e.match(300, 100)
    e.match(12, 40)
    e.rep(1, 50)
    e.lit(bytes(rng.choice(range(0, 256, 7)) for _ in range(100)))
    return [("tables.bin", e.total, e.stream, c.compression_info(dictionary_shift=2))]


def crafted_solid():
    """Three entries of one solid chain, each starting with its own tables as rar's do. The
    second reaches back into the first, and both it and the third use repeat distances and
    the last length that the entry before left behind."""
    rng = Rng("crafted-solid")
    one = Entry()
    one.lit(rng.bytes(3000))
    one.match(500, 200)
    one.match(2000, 150)
    one.match(90, 33)
    two = Entry(c.Stream(c.Tables.complete()))
    two.lit(rng.bytes(100))
    two.match(3200, 80)
    two.rep(2, 60)
    two.repeat_last()
    two.match(3500, 70)
    three = Entry(c.Stream(c.Tables.incomplete(compress=True)))
    three.stream.cache, three.stream.last_len = list(two.stream.cache), two.stream.last_len
    three.rep(0, 40)
    three.rep(3, 25)
    three.repeat_last()
    three.lit(rng.bytes(50))
    three.match(3700, 90)
    info = c.compression_info(dictionary_shift=3)
    solid = c.compression_info(dictionary_shift=3, solid=True)
    return [
        ("one.bin", one.total, one.stream, info),
        ("two.bin", two.total, two.stream, solid),
        ("three.bin", three.total, three.stream, solid),
    ]


def crafted_version1():
    """An entry of algorithm version 1 (RAR 7), whose tables carry 80 distance slots, with a
    dictionary of 1.25 GiB written in the version 1 form that adds a fraction."""
    rng = Rng("crafted-version1")
    e = Entry(c.Stream(slots=c.DC_EXTENDED))
    e.lit(rng.bytes(3000))
    e.match(500, 200)
    e.match(2000, 100)
    e.rep(1, 30)
    e.stream.new_block(c.Tables.complete(slots=c.DC_EXTENDED, compress=True))
    e.lit(rng.bytes(500))
    e.match(3100, 64)
    info = c.compression_info(dictionary_shift=13, version=1, fraction=8)
    return [("version1.bin", e.total, e.stream, info)]


CRAFTED = {
    "rar5-crafted-filters": (
        crafted_filters,
        "Hand-written stream with every filter kind including ARM, which rar never writes: "
        "lengths 3 to 262143, one- and two-byte offsets, filters declared together and back "
        "to back, one spanning a block boundary, delta channels 1 to 32",
    ),
    "rar5-crafted-matches": (
        crafted_matches,
        "Hand-written stream with every length code and distance slot at both ends of its "
        "range, a 1.6 MB history, and the four-entry repeat cache in every position",
    ),
    "rar5-crafted-tables": (
        crafted_tables,
        "Hand-written stream whose blocks switch between incomplete and complete Huffman tables, "
        "written plain and with every run-length escape, plus a sparse table with lengths 1 to 15",
    ),
    "rar5-crafted-solid": (
        crafted_solid,
        "Hand-written solid chain of three entries that reach into earlier entries and reuse "
        "the repeat distances and last length they leave behind",
    ),
    "rar5-crafted-version1": (
        crafted_version1,
        "Hand-written algorithm version 1 entry with the 80-slot distance alphabet and a "
        "1.25 GiB dictionary in the version 1 field form; opens only with a raised cap",
    ),
}


# ---- streams that must be refused ------------------------------------------------------------
# Each is a one-entry archive whose compressed data breaks exactly one rule of the format, so a
# decoder has to name the rule. They carry no expected.sha256: nothing extracts.

def _entry(name="bad.bin", total=None, data=b"", info=None):
    return c.archive([(name, total, data, info or c.compression_info())])


def _hundred(**kw):
    e = Entry(c.Stream(**kw))
    e.lit(Rng("hostile").bytes(100))
    return e


def _tweak(e, edit, total=None):
    data = bytearray(e.stream.data())
    edit(data)
    return _entry(total=e.total if total is None else total, data=bytes(data))


def bad_block_checksum():
    return _tweak(_hundred(), lambda d: d.__setitem__(1, d[1] ^ 0xFF))


def bad_block_size_field():
    # Flags that say the size takes four bytes, which the format cannot express.
    return _tweak(_hundred(), lambda d: d.__setitem__(0, (d[0] & ~0x38) | (3 << 3)))


def truncated_block():
    e = _hundred()
    return _entry(total=e.total, data=e.stream.data()[:-10])


def no_data():
    return _entry(total=100, data=b"")


def empty_block_with_tables():
    return _entry(total=10, data=bytes([0xC0, 0x5A ^ 0xC0, 0x00]))


def block_ends_inside_a_code():
    e = _hundred()
    e.stream.block.valid_delta = 1
    return _entry(total=e.total, data=e.stream.data())


def missing_tables():
    return _entry(total=100, data=_hundred(write_tables=False).stream.data())


def oversubscribed_table():
    tables = c.Tables([8] * c.NC, [6] * c.DC_BASE, [4] * c.LDC, [6] * c.RC)
    e = Entry(c.Stream(tables, unchecked=True))
    e.lit(Rng("hostile").bytes(50))
    return _entry(total=e.total, data=e.stream.data())


def invalid_code():
    literals = [0] * c.NC
    literals[7] = 1
    tables = c.Tables(literals, [6] * c.DC_BASE, [4] * c.LDC, [6] * c.RC)
    s = c.Stream(tables)
    s.lit(bytes([7]))
    s.raw(0xFF, 8)
    return _entry(total=10, data=s.data())


def match_before_start():
    e = Entry()
    e.lit(Rng("hostile").bytes(10))
    e.match(11, 5)
    return _entry(total=e.total, data=e.stream.data())


def match_past_dictionary():
    rng = Rng("hostile")
    e = Entry()
    fill(e, rng, 300000)
    e.match(262145, 10)
    return _entry(total=e.total, data=e.stream.data())


def output_overrun():
    e = _hundred()
    return _entry(total=50, data=e.stream.data())


def output_short():
    e = Entry()
    e.lit(Rng("hostile").bytes(50))
    return _entry(total=100, data=e.stream.data())


def filter_past_end():
    e = Entry()
    e.stream.filter(c.X86, 0, 100)
    e.lit(Rng("hostile").bytes(50))
    return _entry(total=e.total, data=e.stream.data())


def filter_overlap():
    e = Entry()
    e.stream.filter(c.DELTA, 0, 50, 1)
    e.stream.filter(c.DELTA, 10, 50, 1)
    e.lit(Rng("hostile").bytes(100))
    return _entry(total=e.total, data=e.stream.data())


def filter_unknown_type():
    e = Entry()
    e.stream.filter(5, 0, 10)
    e.lit(Rng("hostile").bytes(10))
    return _entry(total=e.total, data=e.stream.data())


def filter_too_long():
    e = Entry()
    e.stream.filter(c.X86, 0, 5 * 1024 * 1024)
    e.lit(Rng("hostile").bytes(10))
    return _entry(total=6 * 1024 * 1024, data=e.stream.data(), info=c.compression_info(dictionary_shift=6))


def too_many_filters():
    e = Entry()
    for i in range(8193):
        e.stream.filter(c.X86, 4 * i, 4)
    e.lit(Rng("hostile").bytes(10))
    return _entry(total=40000, data=e.stream.data())


def newer_version():
    e = _hundred()
    return _entry(total=e.total, data=e.stream.data(), info=c.compression_info(version=2))


HOSTILE = {
    "rar5-bad-block-checksum": (bad_block_checksum, "The first block's checksum byte is wrong"),
    "rar5-bad-block-size-field": (bad_block_size_field, "The first block's flags say its size takes four bytes; three is the most"),
    "rar5-bad-truncated-block": (truncated_block, "The first block says it is 100 bytes longer than the data that follows"),
    "rar5-bad-no-data": (no_data, "A compressed entry with no packed data at all"),
    "rar5-bad-empty-block-with-tables": (empty_block_with_tables, "A zero-byte block that claims to carry tables"),
    "rar5-bad-block-ends-inside-a-code": (block_ends_inside_a_code, "The last block's bit count ends before its last code does"),
    "rar5-bad-missing-tables": (missing_tables, "The first block has no tables and none came before it"),
    "rar5-bad-oversubscribed-table": (oversubscribed_table, "A literal table whose 306 codes of 8 bits do not fit in 8 bits"),
    "rar5-bad-invalid-code": (invalid_code, "A table with a lone one-bit code, followed by the bit pattern that is not that code"),
    "rar5-bad-match-before-start": (match_before_start, "A match 11 bytes back after 10 bytes of data"),
    "rar5-bad-match-past-dictionary": (match_past_dictionary, "A match 262145 bytes back in an archive whose window is 262144"),
    "rar5-bad-output-overrun": (output_overrun, "The stream decodes 100 bytes and the header says 50"),
    "rar5-bad-output-short": (output_short, "The stream decodes 50 bytes, ends, and the header says 100"),
    "rar5-bad-filter-past-end": (filter_past_end, "A 100-byte filter in an entry of 50 bytes"),
    "rar5-bad-filter-overlap": (filter_overlap, "A filter that starts before the previous one ends"),
    "rar5-bad-filter-unknown-type": (filter_unknown_type, "A filter of type 5, which does not exist"),
    "rar5-bad-filter-too-long": (filter_too_long, "A 5 MiB filter, longer than the 4 MiB no encoder exceeds"),
    "rar5-bad-too-many-filters": (too_many_filters, "8193 filters waiting at once, one more than the decoder holds"),
    "rar5-bad-newer-version": (newer_version, "Algorithm version 2, which unrar refuses as an unknown method"),
}
