#!/usr/bin/env python3
"""Regenerates fixtures/e2e/<case>/ with the real rar, unrar and par2 binaries.

Usage: python3 -I make-fixtures.py <repo-root> [--only case ... | --verify [case ...]]
       python3 -I make-fixtures.py --rows

Needs RAR 7.23 (`rar7`, `unrar7`), RAR 6.24 (`rar6`, for `-ma4`) and par2cmdline 2.0.0; override
the paths with RAR7, UNRAR7, RAR6 and PAR2. The PAR2 bytes are deterministic for fixed inputs. The
content is deterministic too (SHA-256 counter streams, the repeated sentence, and word-salad prose,
made by the helpers of fixtures/scripts/rar/make-fixtures.py) and its times are pinned, so the
unencrypted RAR sets regenerate to the same bytes. The two dod5 sets (random salts) and
nested-archive (outer.rar stores the time of inner.rar) do not, so the outputs are checked in.

Each case holds exactly the files a poster would upload, plus expected.sha256 (`sha256sum`
format, sorted by path) for the final unpacked or plain files, password.txt where the archive is
encrypted, and mapping.txt where the names are obfuscated. Every case is built in a scratch
directory and checked there before it replaces fixtures/e2e/<case>/. The check runs the real
tools on a copy with the original names: `par2 v -q` must exit 0, and `unrar x` must extract
exactly the files and hashes of expected.sha256. A RAR case also asserts that what `unrar` extracts
equals the content the script put in. `--verify` runs the check on the checked-in cases only.

With --rows the script prints the fixtures/README.md table rows and runs nothing.
"""
import glob
import hashlib
import importlib.util
import os
import re
import shlex
import shutil
import struct
import subprocess
import sys
import tempfile
from dataclasses import dataclass

sys.dont_write_bytecode = True


def load_rar_script():
    here = os.path.dirname(os.path.abspath(__file__))
    path = os.path.join(here, "..", "rar", "make-fixtures.py")
    spec = importlib.util.spec_from_file_location("rar_make_fixtures", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


RAR = load_rar_script()
stream, text, prose = RAR.stream, RAR.text, RAR.prose
PAR2 = os.environ.get("PAR2", "par2")
TOOLS = {"rar7": RAR.RAR7, "rar6": RAR.RAR6, "par2": PAR2}
UNRAR7 = RAR.UNRAR7
PASSWORD = "fusenet-test-pw"
PAR2_MAGIC = b"PAR2\0PKT"
PINNED_TIME = 1_700_000_000
SIDE_FILES = ("expected.sha256", "password.txt", "mapping.txt")


def content():
    return {
        "alpha.bin": stream("alpha", 150_000),
        "beta.bin": stream("beta", 70_000),
        "gamma.txt": text(30_000),
        "movie.bin": stream("movie", 200_000),
        "readme.txt": text(4_000),
        "sub/extra.bin": stream("extra", 20_000),
        "story.txt": prose(40_000, "story"),
        "notes.txt": prose(15_000, "notes"),
        "secret-payload.bin": stream("secret", 100_000),
        "deep.txt": text(300),
        "top.txt": text(200),
    }


@dataclass(frozen=True)
class Case:
    name: str
    exercises: str
    stage: tuple = ()
    commands: tuple = ()
    post: tuple = ()
    result: tuple = ()
    password: str = ""
    obfuscates: str = ""


MOVIE_FILES = ("movie.bin", "readme.txt", "sub/extra.bin")
SECRET_FILES = ("secret-payload.bin", "readme.txt")
PROSE_FILES = ("story.txt", "notes.txt")
PAYLOAD_FILES = ("alpha.bin", "beta.bin", "gamma.txt")

CASES = {
    case.name: case
    for case in (
        Case(
            "dod2-repair",
            "Plain payload and its PAR2 set, every file intact: `alpha.bin` (150000 bytes), `beta.bin` (70000) and `gamma.txt` (30000) in 8000-byte slices (19, 9 and 4 slices), and 15 recovery blocks in volumes of 1, 2, 4 and 8 blocks",
            stage=PAYLOAD_FILES,
            commands=("par2 c -s8000 -c15 -q post.par2 alpha.bin beta.bin gamma.txt",),
            post=(*PAYLOAD_FILES, "post.*"),
            result=PAYLOAD_FILES,
        ),
        Case(
            "dod3-obfuscated",
            "The files of `dod2-repair`, payload and PAR2 alike, under 24-hex-digit names with no extension, so only their content identifies them; `expected.sha256` has the original names",
            obfuscates="dod2-repair",
        ),
        Case(
            "dod4-stored-multivolume",
            "Stored RAR5 archive of `movie.bin`, `readme.txt` and `sub/extra.bin` (a file in a subdirectory) in four volumes (`archive.part1.rar` to `archive.part4.rar`), and a PAR2 set over the volumes: 8000-byte slices and 15 recovery blocks in volumes of 1, 2, 4 and 8 blocks",
            stage=MOVIE_FILES,
            commands=(
                "rar7 a -ma5 -m0 -v60k archive.rar movie.bin readme.txt sub/extra.bin",
                "par2 c -s8000 -c15 -q archive.par2 <volumes>",
            ),
            post=("archive.*",),
            result=MOVIE_FILES,
        ),
        Case(
            "dod3-obfuscated-rar",
            "The volumes and PAR2 files of `dod4-stored-multivolume` under 24-hex-digit names with no extension, so only their content identifies them; `expected.sha256` has the unpacked names",
            obfuscates="dod4-stored-multivolume",
        ),
        Case(
            "dod5-password-headers",
            "RAR5 archive of `secret-payload.bin` and `readme.txt` with encrypted headers (`-hp`), so the file names are hidden, in two volumes, and a PAR2 set over the volumes: 8000-byte slices and 7 recovery blocks in volumes of 1, 2 and 4 blocks; the password is in `password.txt`",
            stage=SECRET_FILES,
            commands=(
                f"rar7 a -ma5 -m0 -v60k -hp{PASSWORD} archive.rar secret-payload.bin readme.txt",
                "par2 c -s8000 -c7 -q archive.par2 <volumes>",
            ),
            post=("archive.*",),
            result=SECRET_FILES,
            password=PASSWORD,
        ),
        Case(
            "dod5-password-data",
            "RAR5 archive of `secret-payload.bin` and `readme.txt` with encrypted data (`-p`) and visible headers, in two volumes, and a PAR2 set over the volumes: 8000-byte slices and 7 recovery blocks in volumes of 1, 2 and 4 blocks; the password is in `password.txt`",
            stage=SECRET_FILES,
            commands=(
                f"rar7 a -ma5 -m0 -v60k -p{PASSWORD} archive.rar secret-payload.bin readme.txt",
                "par2 c -s8000 -c7 -q archive.par2 <volumes>",
            ),
            post=("archive.*",),
            result=SECRET_FILES,
            password=PASSWORD,
        ),
        Case(
            "dod9-rar5-compressed",
            "Compressed (`-m3`) RAR5 archive of `story.txt` and `notes.txt` in three volumes (`archive.part01.rar` to `archive.part03.rar`), and a PAR2 set over the volumes: 8000-byte slices and 7 recovery blocks in volumes of 1, 2 and 4 blocks",
            stage=PROSE_FILES,
            commands=(
                "rar7 a -ma5 -m3 -v48k archive.rar story.txt notes.txt",
                "par2 c -s8000 -c7 -q archive.par2 <volumes>",
            ),
            post=("archive.*",),
            result=PROSE_FILES,
        ),
        Case(
            "dod9-rar4-solid",
            "Compressed (`-m3`) solid (`-s`) RAR4 archive of `story.txt` and `notes.txt` in three volumes (`archive.part01.rar` to `archive.part03.rar`, the naming rar 6.24 uses for RAR4 by default), and a PAR2 set over the volumes: 8000-byte slices and 7 recovery blocks in volumes of 1, 2 and 4 blocks",
            stage=PROSE_FILES,
            commands=(
                "rar6 a -ma4 -s -m3 -v48k archive.rar story.txt notes.txt",
                "par2 c -s8000 -c7 -q archive.par2 <volumes>",
            ),
            post=("archive.*",),
            result=PROSE_FILES,
        ),
        Case(
            "nested-archive",
            "A stored RAR5 archive `outer.rar` that holds a stored RAR5 archive `inner.rar` and `top.txt`; extracting it yields `inner.rar`, which is not unpacked further; no PAR2",
            stage=("deep.txt", "top.txt"),
            commands=(
                "rar7 a -ma5 -m0 inner.rar deep.txt",
                "rar7 a -ma5 -m0 outer.rar inner.rar top.txt",
            ),
            post=("outer.rar",),
            result=("inner.rar", "top.txt"),
        ),
    )
}


# Helpers ------------------------------------------------------------------------------------


def natural(name):
    return [int(part) if part.isdigit() else part for part in re.split(r"(\d+)", name)]


def sha256_file(path):
    with open(path, "rb") as f:
        return hashlib.sha256(f.read()).hexdigest()


def obfuscated(name):
    return hashlib.sha256(name.encode()).hexdigest()[:24]


def run(argv, cwd):
    proc = subprocess.run(argv, cwd=cwd, capture_output=True)
    if proc.returncode != 0:
        sys.stderr.write(proc.stdout.decode(errors="replace") + proc.stderr.decode(errors="replace"))
        raise SystemExit(f"{' '.join(argv)} exited {proc.returncode}")


def sha256sum_lines(hashes):
    return "".join(f"{digest}  {name}\n" for name, digest in sorted(hashes.items()))


def read_expected(path):
    with open(path) as f:
        return {name: digest for digest, name in (line.rstrip("\n").split("  ", 1) for line in f)}


def first_volume(names):
    rars = [n for n in names if n.endswith(".rar")]
    pick = [n for n in rars if re.search(r"\.part0*1\.rar$", n)] or rars
    if len(pick) != 1:
        raise SystemExit(f"cannot tell the first volume among {sorted(names)}")
    return pick[0]


def unpack_hashes(directory, volume, password):
    """SHA-256 of every file `unrar x` extracts from `directory/volume`, by relative path."""
    out = tempfile.mkdtemp(prefix="fusenet-e2e-x-", dir=os.path.dirname(directory))
    try:
        run([UNRAR7, "x", "-idq", "-y", f"-p{password}" if password else "-p-", volume, out + "/"], directory)
        return {
            os.path.relpath(os.path.join(base, n), out): sha256_file(os.path.join(base, n))
            for base, _, names in os.walk(out)
            for n in names
        }
    finally:
        shutil.rmtree(out)


def par2_packets(data):
    pos = 0
    while pos < len(data):
        assert data[pos : pos + 8] == PAR2_MAGIC, f"no packet magic at {pos}"
        (length,) = struct.unpack_from("<Q", data, pos + 8)
        yield pos, data[pos + 48 : pos + 64]
        pos += length


# Build --------------------------------------------------------------------------------------


def stage_content(case, work):
    data = content()
    for name in case.stage:
        path = os.path.join(work, name)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "wb") as f:
            f.write(data[name])
        os.utime(path, (PINNED_TIME, PINNED_TIME))


def run_commands(case, work):
    volumes = []
    for command in case.commands:
        tool, *args = shlex.split(command)
        if "<volumes>" in args:
            at = args.index("<volumes>")
            args[at : at + 1] = volumes
        before = set(os.listdir(work))
        run([TOOLS[tool], *args], work)
        if tool != "par2":
            volumes = sorted(set(os.listdir(work)) - before, key=natural)


def build_made(case, scratch, dest):
    work = os.path.join(scratch, "work")
    os.makedirs(work)
    stage_content(case, work)
    run_commands(case, work)
    posted = sorted({p for pattern in case.post for p in glob.glob(pattern, root_dir=work)})
    for name in posted:
        shutil.copyfile(os.path.join(work, name), os.path.join(dest, name))
    inputs = {name: sha256_file(os.path.join(work, name)) for name in case.result}
    if any(name.endswith(".rar") for name in posted):
        expected = unpack_hashes(dest, first_volume(posted), case.password)
        if expected != inputs:
            raise SystemExit(f"{case.name}: unrar extracted {expected}, the content hashes are {inputs}")
    else:
        expected = inputs
    with open(os.path.join(dest, "expected.sha256"), "w") as f:
        f.write(sha256sum_lines(expected))
    if case.password:
        with open(os.path.join(dest, "password.txt"), "w") as f:
            f.write(case.password + "\n")


def build_obfuscated(case, root, dest):
    source = os.path.join(root, "fixtures", "e2e", case.obfuscates)
    if not os.path.isdir(source):
        raise SystemExit(f"{case.name} is a renamed copy of {source}, which does not exist; build it first")
    mapping = {}
    for name in sorted(os.listdir(source)):
        new = name if name in SIDE_FILES else obfuscated(name)
        if new in mapping or new in os.listdir(dest):
            raise SystemExit(f"{case.name}: two files map to {new}")
        shutil.copyfile(os.path.join(source, name), os.path.join(dest, new))
        if new != name:
            mapping[new] = name
    with open(os.path.join(dest, "mapping.txt"), "w") as f:
        f.writelines(f"{new} {name}\n" for new, name in sorted(mapping.items()))


# Verify -------------------------------------------------------------------------------------


def verify(case_dir):
    """Checks a case directory with the real tools; returns the lines that describe its geometry."""
    scratch = os.path.realpath(tempfile.mkdtemp(prefix="fusenet-e2e-v-"))
    try:
        return verify_in(case_dir, scratch)
    finally:
        shutil.rmtree(scratch)


def verify_in(case_dir, scratch):
    restored = os.path.join(scratch, "restored")
    os.makedirs(restored)
    names = {}
    mapping_path = os.path.join(case_dir, "mapping.txt")
    if os.path.exists(mapping_path):
        with open(mapping_path) as f:
            for line in f.read().splitlines():
                new, original = line.split(" ", 1)
                if obfuscated(original) != new:
                    raise SystemExit(f"{case_dir}: {new} is not the hash of {original}")
                names[new] = original
    for name in os.listdir(case_dir):
        if name == "mapping.txt":
            continue
        shutil.copyfile(os.path.join(case_dir, name), os.path.join(restored, names.pop(name, name)))
    if names:
        raise SystemExit(f"{case_dir}: mapping.txt names files that are not there: {sorted(names)}")

    files = sorted(os.listdir(restored))
    expected = read_expected(os.path.join(restored, "expected.sha256"))
    posted = [n for n in files if n not in SIDE_FILES]
    password = ""
    if "password.txt" in files:
        with open(os.path.join(restored, "password.txt")) as f:
            password = f.read().removesuffix("\n")

    lines = []
    par2_files = [n for n in posted if n.endswith(".par2")]
    slice_size = None
    if par2_files:
        index = [n for n in par2_files if ".vol" not in n]
        if len(index) != 1:
            raise SystemExit(f"{case_dir}: expected one PAR2 index, found {index}")
        run([PAR2, "v", "-q", index[0]], restored)
        for name in par2_files:
            with open(os.path.join(restored, name), "rb") as f:
                data = f.read()
            blocks = sum(1 for _, kind in par2_packets(data) if kind == b"PAR 2.0\0RecvSlic")
            wanted = re.search(r"\+(\d+)\.par2$", name)
            if wanted and int(wanted.group(1)) != blocks:
                raise SystemExit(f"{case_dir}: {name} holds {blocks} recovery blocks")
            lines.append(f"  {name}  {len(data)} bytes  {blocks} recovery blocks")
            if name == index[0]:
                main = next(at for at, kind in par2_packets(data) if kind == b"PAR 2.0\0Main\0\0\0\0")
                (slice_size,) = struct.unpack_from("<Q", data, main + 64)
    unprotected = [n for n in posted if not n.endswith(".par2")]
    for name in unprotected:
        size = os.path.getsize(os.path.join(restored, name))
        slices = f"  {-(-size // slice_size)} slices of {slice_size}" if slice_size else ""
        lines.append(f"  {name}  {size} bytes{slices}")

    if any(n.endswith(".rar") for n in posted):
        got = unpack_hashes(restored, first_volume(posted), password)
    else:
        got = {n: sha256_file(os.path.join(restored, n)) for n in unprotected}
    if got != expected:
        raise SystemExit(f"{case_dir}: unpacked {sorted(got.items())}, expected {sorted(expected.items())}")
    return lines


# Write --------------------------------------------------------------------------------------


def write_case(root, case):
    scratch = os.path.realpath(tempfile.mkdtemp(prefix="fusenet-e2e-"))
    try:
        dest = os.path.join(scratch, "case")
        os.makedirs(dest)
        if case.obfuscates:
            build_obfuscated(case, root, dest)
        else:
            build_made(case, scratch, dest)
        lines = verify(dest)
        final = os.path.join(root, "fixtures", "e2e", case.name)
        shutil.rmtree(final, ignore_errors=True)
        os.makedirs(os.path.dirname(final), exist_ok=True)
        shutil.copytree(dest, final)
        return lines
    finally:
        shutil.rmtree(scratch)


# README rows --------------------------------------------------------------------------------


def row(case):
    if case.obfuscates:
        commands = (
            f"copy of `fixtures/e2e/{case.obfuscates}/`, every file except `expected.sha256` and `password.txt` "
            "renamed to the first 24 hex digits of the SHA-256 of its name, with no extension; "
            "`mapping.txt` written by `make-fixtures.py`"
        )
        tools = "renamed copy; no tool run"
    else:
        used = [shlex.split(c)[0] for c in case.commands]
        has_rar = any(t.startswith("rar") for t in used)
        commands = f"`{'; '.join(case.commands)}`, run in a scratch directory holding the content"
        if has_rar:
            password = "-p<password> " if case.password else ""
            commands += f"; `expected.sha256` from `unrar7 x {password}<first volume> out/`"
        labels = []
        if has_rar:
            labels.append(f"RAR 7.23 ({'`rar7`, ' if 'rar7' in used else ''}`unrar7`)")
        if "rar6" in used:
            labels.append("RAR 6.24 (`rar6`, `-ma4`)")
        if "par2" in used:
            labels.append("par2cmdline 2.0.0 (Homebrew)")
        tools = ", ".join(labels)
    return f"| `fixtures/e2e/{case.name}/` | {case.exercises} | {commands} | {tools} |"


def rows():
    for name in sorted(CASES):
        print(row(CASES[name]))


def main():
    args = sys.argv[1:]
    if not args:
        sys.exit(__doc__)
    if "--rows" in args:
        rows()
        return
    root = os.path.abspath(args.pop(0))
    mode = args.pop(0) if args and args[0] in ("--only", "--verify") else None
    unknown = [n for n in args if n not in CASES]
    if unknown:
        sys.exit(f"unknown case {unknown}; cases are {sorted(CASES)}")
    for name, case in CASES.items():
        if args and name not in args:
            continue
        directory = os.path.join(root, "fixtures", "e2e", name)
        lines = verify(directory) if mode == "--verify" else write_case(root, case)
        total = sum(os.path.getsize(os.path.join(directory, n)) for n in os.listdir(directory))
        print(f"{'verified' if mode == '--verify' else 'wrote'} fixtures/e2e/{name} ({total} bytes)")
        print("\n".join(lines))


if __name__ == "__main__":
    main()
