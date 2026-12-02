"""Builds RAR 5.0 archives whose compressed data is written by hand, symbol by symbol.

The `rar` binary never emits some things the format allows (the ARM filter, tables written with
every run-length escape, a solid entry that reuses the previous entry's tables, distance slots
above 4 GiB). These archives hold them. They are not produced by compressing anything: a
`Stream` is a list of literals, matches, repeats and filter declarations, and `archive()` wraps
the bytes in a RAR 5.0 container with no checksums, so the expected output is whatever
`unrar` makes of them, recorded in expected.sha256 by make-fixtures.py.

Only the writer lives here. It shares no code with the decoder under test and does not model what
a filter does to the bytes; it only decides which bytes the decoder is handed.
"""
import zlib

SIGNATURE = b"Rar!\x1a\x07\x01\x00"

NC, LDC, RC = 306, 16, 44
DC_BASE, DC_EXTENDED = 64, 80

DELTA, X86, X86_JUMPS, ARM = 0, 1, 2, 3


def vint(value: int) -> bytes:
    out = bytearray()
    while True:
        byte = value & 0x7F
        value >>= 7
        if value:
            out.append(byte | 0x80)
        else:
            out.append(byte)
            return bytes(out)


class Bits:
    """An MSB-first bit sink."""

    def __init__(self):
        self.bits = []

    def put(self, value: int, count: int) -> None:
        assert 0 <= value < (1 << count) or count == 0, (value, count)
        for i in range(count - 1, -1, -1):
            self.bits.append((value >> i) & 1)

    def __len__(self):
        return len(self.bits)

    def data(self) -> bytes:
        padded = self.bits + [0] * (-len(self.bits) % 8)
        return bytes(
            sum(bit << (7 - j) for j, bit in enumerate(padded[i:i + 8]))
            for i in range(0, len(padded), 8)
        )


def canonical(lengths, check=True):
    """Maps each symbol with a code to (code, length), the way a canonical Huffman code is
    numbered: by length, then by symbol. `check` refuses an over-subscribed set of lengths."""
    count = [0] * 16
    for length in lengths:
        count[length] += 1
    count[0] = 0
    code, first = 0, [0] * 16
    for length in range(1, 16):
        first[length] = code
        code = (code + count[length]) << 1
    assert not check or sum(count[l] << (15 - l) for l in range(1, 16)) <= 1 << 15, "over-subscribed"
    nxt, codes = list(first), {}
    for symbol, length in enumerate(lengths):
        if length:
            codes[symbol] = (nxt[length], length)
            nxt[length] += 1
    return codes


class Tables:
    """The code lengths of the four main alphabets, and how to spell them out in a block."""

    def __init__(self, literals, distances, low, repeats, code_lengths=None, compress=False):
        assert len(literals) == NC and len(low) == LDC and len(repeats) == RC
        assert len(distances) in (DC_BASE, DC_EXTENDED)
        self.literals, self.distances, self.low, self.repeats = literals, distances, low, repeats
        # The alphabet that spells the lengths out: by default every one of its 20 symbols has a
        # five-bit code, so any run-length escape can be used.
        self.code_lengths = code_lengths or [5] * 20
        self.compress = compress

    @staticmethod
    def incomplete(slots=DC_BASE, compress=False):
        """Every alphabet uses one length for all its symbols and leaves code space unused,
        which RAR itself does for a lone symbol."""
        return Tables(
            [9] * NC, [6 if slots == DC_BASE else 7] * slots, [4] * LDC, [6] * RC, compress=compress
        )

    @staticmethod
    def complete(slots=DC_BASE, compress=False):
        """Mixed lengths that fill the code space exactly."""
        lits = [8] * 206 + [9] * 100
        dist = [6] * slots if slots == DC_BASE else [6] * 48 + [7] * 32
        reps = [5] * 20 + [6] * 24
        return Tables(lits, dist, [4] * LDC, reps, compress=compress)

    def lengths(self):
        return self.literals + self.distances + self.low + self.repeats

    def write(self, bits: Bits) -> None:
        cl = self.code_lengths
        # The 20 lengths of the code-length alphabet, four bits each; runs of zeros use the
        # escape 15, n for n + 2 zeros and 15, 0 for a real 15.
        i = 0
        while i < 20:
            if cl[i] == 15:
                bits.put(15, 4)
                bits.put(0, 4)
                i += 1
            elif cl[i] == 0:
                run = 1
                while i + run < 20 and cl[i + run] == 0:
                    run += 1
                if run >= 3 and self.compress:
                    n = min(run, 17)
                    bits.put(15, 4)
                    bits.put(n - 2, 4)
                    i += n
                else:
                    bits.put(0, 4)
                    i += 1
            else:
                bits.put(cl[i], 4)
                i += 1
        codes = canonical(cl)

        def emit(symbol):
            code, length = codes[symbol]
            bits.put(code, length)

        seq = self.lengths()
        i = 0
        while i < len(seq):
            value = seq[i]
            run = 1
            while i + run < len(seq) and seq[i + run] == value:
                run += 1
            if self.compress and value == 0 and run >= 3:
                n = min(run, 138)
                if n <= 10:
                    emit(18)
                    bits.put(n - 3, 3)
                else:
                    emit(19)
                    bits.put(n - 11, 7)
                i += n
            elif self.compress and i > 0 and seq[i - 1] == value and run >= 3:
                n = min(run, 138)
                if n <= 10:
                    emit(16)
                    bits.put(n - 3, 3)
                else:
                    emit(17)
                    bits.put(n - 11, 7)
                i += n
            else:
                emit(value)
                i += 1


def length_code(coded: int):
    """(code, extra bit count, extra value) for a length as the length alphabet states it."""
    assert 2 <= coded <= 4097, coded
    v = coded - 2
    if v < 8:
        return v, 0, 0
    for code in range(8, 44):
        extra_bits = code // 4 - 1
        base = (4 | (code & 3)) << extra_bits
        if base <= v < base + (1 << extra_bits):
            return code, extra_bits, v - base
    raise AssertionError(coded)


def distance_code(dist: int):
    """(slot, raw bit count, raw value, low-bits symbol or None)."""
    v = dist - 1
    if v < 4:
        return v, 0, 0, None
    top = v.bit_length() - 1
    extra_bits = top - 1
    slot = 2 * top + ((v >> extra_bits) & 1)
    extra = v & ((1 << extra_bits) - 1)
    if extra_bits >= 4:
        return slot, extra_bits - 4, extra >> 4, extra & 15
    return slot, extra_bits, extra, None


def length_bonus(dist: int) -> int:
    return (dist > 0x100) + (dist > 0x2000) + (dist > 0x40000)


class Block:
    """`write` is the tables spelled out at the start of the block, or None for a block that
    says it has none; `encode` is the tables its symbols are coded with."""

    def __init__(self, write, encode):
        self.write, self.encode = write, encode
        self.ops = []
        self.valid_delta = 0  # hostile: claim this many fewer valid bits in the last byte
        self.last = None  # hostile: force the last-block flag


class Stream:
    """One entry's compressed data."""

    def __init__(self, tables=None, slots=DC_BASE, write_tables=True, unchecked=False):
        self.slots = slots
        self.unchecked = unchecked
        self.tables = tables or Tables.incomplete(slots)
        self.blocks = [Block(self.tables if write_tables else None, self.tables)]
        self.pos = 0  # bytes the decoder has produced so far, for filter offsets
        self.last_len = 0
        self.cache = [0, 0, 0, 0]

    @property
    def block(self):
        return self.blocks[-1]

    def new_block(self, tables=None):
        """Starts a block; `tables` is a `Tables` to write, or None to keep the current ones."""
        if tables is not None:
            self.tables = tables
        self.blocks.append(Block(tables, self.tables))

    def lit(self, data: bytes):
        for b in data:
            self.block.ops.append(("lit", b))
        self.pos += len(data)

    def match(self, dist: int, length: int):
        """A new match of `length` bytes, bonus included, `dist` bytes back."""
        coded = length - length_bonus(dist)
        self.block.ops.append(("match", dist, coded))
        self.cache = [dist] + self.cache[:3]
        self.last_len = length
        self.pos += length

    def repeat_last(self):
        self.block.ops.append(("last",))
        self.pos += self.last_len

    def rep(self, index: int, length: int):
        """A match at one of the four most recent distances, which moves to the front."""
        self.block.ops.append(("rep", index, length))
        dist = self.cache.pop(index)
        self.cache.insert(0, dist)
        self.last_len = length
        self.pos += length

    def raw(self, value: int, count: int):
        """Bits that are not a symbol at all."""
        self.block.ops.append(("raw", value, count))

    def filter(self, kind: int, offset: int, length: int, channels: int = 1):
        """A filter over the `length` bytes that start `offset` bytes after the current
        position."""
        self.block.ops.append(("filter", kind, offset, length, channels))

    def _write_block(self, block, last: bool) -> bytes:
        bits = Bits()
        if block.write is not None:
            block.write.write(bits)
        check = not self.unchecked
        lit = canonical(block.encode.literals, check)
        dist = canonical(block.encode.distances, check)
        low = canonical(block.encode.low, check)
        rep = canonical(block.encode.repeats, check)

        def emit(codes, symbol):
            code, length = codes[symbol]
            bits.put(code, length)

        def put_value(value):
            n = max(1, (value.bit_length() + 7) // 8)
            bits.put(n - 1, 2)
            for i in range(n):
                bits.put((value >> (8 * i)) & 255, 8)

        for op in block.ops:
            if op[0] == "raw":
                bits.put(op[1], op[2])
            elif op[0] == "lit":
                emit(lit, op[1])
            elif op[0] == "match":
                _, d, coded = op
                code, extra_bits, extra = length_code(coded)
                emit(lit, 262 + code)
                bits.put(extra, extra_bits)
                slot, raw_bits, raw, low_symbol = distance_code(d)
                emit(dist, slot)
                bits.put(raw, raw_bits)
                if low_symbol is not None:
                    emit(low, low_symbol)
            elif op[0] == "last":
                emit(lit, 257)
            elif op[0] == "rep":
                _, index, length = op
                emit(lit, 258 + index)
                code, extra_bits, extra = length_code(length)
                emit(rep, code)
                bits.put(extra, extra_bits)
            elif op[0] == "filter":
                _, kind, offset, length, channels = op
                emit(lit, 256)
                put_value(offset)
                put_value(length)
                bits.put(kind, 3)
                if kind == DELTA:
                    bits.put(channels - 1, 5)
        body = bits.data()
        valid = (len(bits) - 1) % 8 + 1 if len(bits) else 1
        valid = max(1, valid - block.valid_delta)
        size = len(body)
        size_bytes = 1 if size < 1 << 8 else 2 if size < 1 << 16 else 3
        if block.last is not None:
            last = block.last
        flags = (0x80 if block.write is not None else 0) | (0x40 if last else 0)
        flags |= (size_bytes - 1) << 3 | (valid - 1)
        raw_size = size.to_bytes(size_bytes, "little")
        checksum = 0x5A ^ flags
        for byte in raw_size:
            checksum ^= byte
        return bytes([flags, checksum]) + raw_size + body

    def data(self) -> bytes:
        padded = self.bits + [0] * (-len(self.bits) % 8)
        return bytes(
            sum(bit << (7 - j) for j, bit in enumerate(padded[i:i + 8]))
            for i in range(0, len(padded), 8)
        )


def canonical(lengths, check=True):
    """Maps each symbol with a code to (code, length), the way a canonical Huffman code is
    numbered: by length, then by symbol. `check` refuses an over-subscribed set of lengths."""
    count = [0] * 16
    for length in lengths:
        count[length] += 1
    count[0] = 0
    code, first = 0, [0] * 16
    for length in range(1, 16):
        first[length] = code
        code = (code + count[length]) << 1
    assert not check or sum(count[l] << (15 - l) for l in range(1, 16)) <= 1 << 15, "over-subscribed"
    nxt, codes = list(first), {}
    for symbol, length in enumerate(lengths):
        if length:
            codes[symbol] = (nxt[length], length)
            nxt[length] += 1
    return codes


class Tables:
    """The code lengths of the four main alphabets, and how to spell them out in a block."""

    def __init__(self, literals, distances, low, repeats, code_lengths=None, compress=False):
        assert len(literals) == NC and len(low) == LDC and len(repeats) == RC
        assert len(distances) in (DC_BASE, DC_EXTENDED)
        self.literals, self.distances, self.low, self.repeats = literals, distances, low, repeats
        # The alphabet that spells the lengths out: by default every one of its 20 symbols has a
        # five-bit code, so any run-length escape can be used.
        self.code_lengths = code_lengths or [5] * 20
        self.compress = compress

    @staticmethod
    def incomplete(slots=DC_BASE, compress=False):
        """Every alphabet uses one length for all its symbols and leaves code space unused,
        which RAR itself does for a lone symbol."""
        return Tables(
            [9] * NC, [6 if slots == DC_BASE else 7] * slots, [4] * LDC, [6] * RC, compress=compress
        )

    @staticmethod
    def complete(slots=DC_BASE, compress=False):
        """Mixed lengths that fill the code space exactly."""
        lits = [8] * 206 + [9] * 100
        dist = [6] * slots if slots == DC_BASE else [6] * 48 + [7] * 32
        reps = [5] * 20 + [6] * 24
        return Tables(lits, dist, [4] * LDC, reps, compress=compress)

    def lengths(self):
        return self.literals + self.distances + self.low + self.repeats

    def write(self, bits: Bits) -> None:
        cl = self.code_lengths
        # The 20 lengths of the code-length alphabet, four bits each; runs of zeros use the
        # escape 15, n for n + 2 zeros and 15, 0 for a real 15.
        i = 0
        while i < 20:
            if cl[i] == 15:
                bits.put(15, 4)
                bits.put(0, 4)
                i += 1
            elif cl[i] == 0:
                run = 1
                while i + run < 20 and cl[i + run] == 0:
                    run += 1
                if run >= 3 and self.compress:
                    n = min(run, 17)
                    bits.put(15, 4)
                    bits.put(n - 2, 4)
                    i += n
                else:
                    bits.put(0, 4)
                    i += 1
            else:
                bits.put(cl[i], 4)
                i += 1
        codes = canonical(cl)

        def emit(symbol):
            code, length = codes[symbol]
            bits.put(code, length)

        seq = self.lengths()
        i = 0
        while i < len(seq):
            value = seq[i]
            run = 1
            while i + run < len(seq) and seq[i + run] == value:
                run += 1
            if self.compress and value == 0 and run >= 3:
                n = min(run, 138)
                if n <= 10:
                    emit(18)
                    bits.put(n - 3, 3)
                else:
                    emit(19)
                    bits.put(n - 11, 7)
                i += n
            elif self.compress and i > 0 and seq[i - 1] == value and run >= 3:
                n = min(run, 138)
                if n <= 10:
                    emit(16)
                    bits.put(n - 3, 3)
                else:
                    emit(17)
                    bits.put(n - 11, 7)
                i += n
            else:
                emit(value)
                i += 1


def length_code(coded: int):
    """(code, extra bit count, extra value) for a length as the length alphabet states it."""
    assert 2 <= coded <= 4097, coded
    v = coded - 2
    if v < 8:
        return v, 0, 0
    for code in range(8, 44):
        extra_bits = code // 4 - 1
        base = (4 | (code & 3)) << extra_bits
        if base <= v < base + (1 << extra_bits):
            return code, extra_bits, v - base
    raise AssertionError(coded)


def distance_code(dist: int):
    """(slot, raw bit count, raw value, low-bits symbol or None)."""
    v = dist - 1
    if v < 4:
        return v, 0, 0, None
    top = v.bit_length() - 1
    extra_bits = top - 1
    slot = 2 * top + ((v >> extra_bits) & 1)
    extra = v & ((1 << extra_bits) - 1)
    if extra_bits >= 4:
        return slot, extra_bits - 4, extra >> 4, extra & 15
    return slot, extra_bits, extra, None


def length_bonus(dist: int) -> int:
    return (dist > 0x100) + (dist > 0x2000) + (dist > 0x40000)


class Block:
    """`write` is the tables spelled out at the start of the block, or None for a block that
    says it has none; `encode` is the tables its symbols are coded with."""

    def __init__(self, write, encode):
        self.write, self.encode = write, encode
        self.ops = []
        self.valid_delta = 0  # hostile: claim this many fewer valid bits in the last byte
        self.last = None  # hostile: force the last-block flag


class Stream:
    """One entry's compressed data."""

    def __init__(self, tables=None, slots=DC_BASE, write_tables=True, unchecked=False):
        self.slots = slots
        self.unchecked = unchecked
        self.tables = tables or Tables.incomplete(slots)
        self.blocks = [Block(self.tables if write_tables else None, self.tables)]
        self.pos = 0  # bytes the decoder has produced so far, for filter offsets
        self.last_len = 0
        self.cache = [0, 0, 0, 0]

    @property
    def block(self):
        return self.blocks[-1]

    def new_block(self, tables=None):
        """Starts a block; `tables` is a `Tables` to write, or None to keep the current ones."""
        if tables is not None:
            self.tables = tables
        self.blocks.append(Block(tables, self.tables))

    def lit(self, data: bytes):
        for b in data:
            self.block.ops.append(("lit", b))
        self.pos += len(data)

    def match(self, dist: int, length: int):
        """A new match of `length` bytes, bonus included, `dist` bytes back."""
        coded = length - length_bonus(dist)
        self.block.ops.append(("match", dist, coded))
        self.cache = [dist] + self.cache[:3]
        self.last_len = length
        self.pos += length

    def repeat_last(self):
        self.block.ops.append(("last",))
        self.pos += self.last_len

    def rep(self, index: int, length: int):
        """A match at one of the four most recent distances, which moves to the front."""
        self.block.ops.append(("rep", index, length))
        dist = self.cache.pop(index)
        self.cache.insert(0, dist)
        self.last_len = length
        self.pos += length

    def raw(self, value: int, count: int):
        """Bits that are not a symbol at all."""
        self.block.ops.append(("raw", value, count))

    def filter(self, kind: int, offset: int, length: int, channels: int = 1):
        """A filter over the `length` bytes that start `offset` bytes after the current
        position."""
        self.block.ops.append(("filter", kind, offset, length, channels))

    def _write_block(self, block, last: bool) -> bytes:
        bits = Bits()
        if block.write is not None:
            block.write.write(bits)
        check = not self.unchecked
        lit = canonical(block.encode.literals, check)
        dist = canonical(block.encode.distances, check)
        low = canonical(block.encode.low, check)
        rep = canonical(block.encode.repeats, check)

        def emit(codes, symbol):
            code, length = codes[symbol]
            bits.put(code, length)

        def put_value(value):
            n = max(1, (value.bit_length() + 7) // 8)
            bits.put(n - 1, 2)
            for i in range(n):
                bits.put((value >> (8 * i)) & 255, 8)

        for op in block.ops:
            if op[0] == "raw":
                bits.put(op[1], op[2])
            elif op[0] == "lit":
                emit(lit, op[1])
            elif op[0] == "match":
                _, d, coded = op
                code, extra_bits, extra = length_code(coded)
                emit(lit, 262 + code)
                bits.put(extra, extra_bits)
                slot, raw_bits, raw, low_symbol = distance_code(d)
                emit(dist, slot)
                bits.put(raw, raw_bits)
                if low_symbol is not None:
                    emit(low, low_symbol)
            elif op[0] == "last":
                emit(lit, 257)
            elif op[0] == "rep":
                _, index, length = op
                emit(lit, 258 + index)
                code, extra_bits, extra = length_code(length)
                emit(rep, code)
                bits.put(extra, extra_bits)
            elif op[0] == "filter":
                _, kind, offset, length, channels = op
                emit(lit, 256)
                put_value(offset)
                put_value(length)
                bits.put(kind, 3)
                if kind == DELTA:
                    bits.put(channels - 1, 5)
        body = bits.data()
        valid = (len(bits) - 1) % 8 + 1 if len(bits) else 1
        valid = max(1, valid - block.valid_delta)
        size = len(body)
        size_bytes = 1 if size < 1 << 8 else 2 if size < 1 << 16 else 3
        if block.last is not None:
            last = block.last
        flags = (0x80 if block.write is not None else 0) | (0x40 if last else 0)
        flags |= (size_bytes - 1) << 3 | (valid - 1)
        raw_size = size.to_bytes(size_bytes, "little")
        checksum = 0x5A ^ flags
        for byte in raw_size:
            checksum ^= byte
        return bytes([flags, checksum]) + raw_size + body

    def tables_for(self, block):
        """The tables in force when `block` is written: its own, or the nearest earlier ones."""
        index = self.blocks.index(block)
        while self.blocks[index].tables is None:
            index -= 1
        return self.blocks[index].tables

    def data(self) -> bytes:
        return b"".join(
            self._write_block(block, last=i == len(self.blocks) - 1)
            for i, block in enumerate(self.blocks)
        )


# ---- container -------------------------------------------------------------------------------

def header(kind: int, flags: int, fields: bytes, data_size: int = 0) -> bytes:
    body = vint(kind) + vint(flags | (0x02 if data_size else 0))
    if data_size:
        body += vint(data_size)
    body += fields
    sized = vint(len(body)) + body
    return zlib.crc32(sized).to_bytes(4, "little") + sized


def compression_info(method=3, dictionary_shift=0, solid=False, version=0, fraction=0) -> int:
    value = version | (method << 7) | (dictionary_shift << 10) | (fraction << 15)
    return value | (0x40 if solid else 0)


def file_header(name: str, unpacked: int, packed: int, info: int) -> bytes:
    encoded = name.encode()
    fields = vint(0) + vint(unpacked) + vint(0o644) + vint(info) + vint(1)
    fields += vint(len(encoded)) + encoded
    return header(2, 0, fields, packed)


def archive(entries) -> bytes:
    """`entries` is a list of (name, unpacked size, Stream or raw packed bytes, compression
    info). The archive holds no checksums."""
    out = SIGNATURE + header(1, 0, vint(0))
    for name, unpacked, stream, info in entries:
        data = stream if isinstance(stream, bytes) else stream.data()
        out += file_header(name, unpacked, len(data), info) + data
    return out + header(5, 0, vint(0))
