#!/usr/bin/env python3
"""Writes the table behind `mode=get_config` from the recording of SABnzbd 4.5.4's own answer.

    python3 -I scripts/sab-config-table.py           write crates/fusenet-server/src/http/sab/config_table.rs
    python3 -I scripts/sab-config-table.py --check   say whether that file is what this would write

The recording, `fixtures/sabnzbd-api/get_config_full.body`, is 4.5.4's whole configuration. A key
fusenet has no setting for is a constant in the table, with the type and the value of the recording.
A key it has a setting for is a `Setting`, and `config.rs` reads its value from the facts of the
request. Moving a key from one to the other is an edit of SETTINGS below, a rerun, and one arm
in `Setting::value`, which the compiler asks for.

Fixtures are kept out of release artifacts, so what ships is the generated table: key names, JSON
types and 4.5.4's default values, which are facts. `categories` and `servers` are built from the
settings and are not in the table.
"""

import json
import pathlib
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
RECORDING = ROOT / "fixtures/sabnzbd-api/get_config_full.body"
TABLE = ROOT / "crates/fusenet-server/src/http/sab/config_table.rs"
SCRIPT = "scripts/sab-config-table.py"

BUILT_FROM_SETTINGS = ("categories", "servers")

# The keys of 4.5.4 that fusenet takes from its own settings, by section.
SETTINGS = {
    "misc": [
        "host",
        "port",
        "url_base",
        "api_key",
        "nzb_key",
        "password",
        "download_dir",
        "complete_dir",
        "dirscan_dir",
        "script_dir",
        "admin_dir",
        "log_dir",
        "permissions",
        "bandwidth_max",
        "bandwidth_perc",
        "download_free",
        "no_dupes",
        "cleanup_list",
        "unwanted_extensions",
        "ignore_samples",
        "history_retention_option",
        "history_retention_number",
        "host_whitelist",
    ],
}

# Keys whose recorded value says a feature is on that fusenet does not have: the session that made
# the recording had desktop notifications enabled, and fusenet never sends one.
NOT_BUILT = {
    ("ntfosd", "ntfosd_enable"): 0,
}

# The keys of fusenet's that the recording does not have, after the recorded ones.
EXTRA_SETTINGS = {
    "misc": ["default_pp"],
}


def camel(key):
    return "".join(part.capitalize() for part in key.split("_"))


def literal(text):
    if not all(" " <= c <= "~" for c in text):
        sys.exit(f"{text!r} is not printable ASCII, which the table writes as it is")
    return json.dumps(text)


def constant(section, key, value):
    where = f"{section}.{key}"
    # bool before int: Python's True is an int.
    if isinstance(value, bool):
        return f"Const::Bool({'true' if value else 'false'})"
    if isinstance(value, int):
        if not -(2**63) <= value < 2**63:
            sys.exit(f"{where}: {value} does not fit an i64")
        return f"Const::Int({value})"
    if isinstance(value, float):
        return f"Const::Float({value!r})"
    if isinstance(value, str):
        return f"Const::Text({literal(value)})"
    if isinstance(value, list) and all(isinstance(item, str) for item in value):
        return "Const::List(&[" + ", ".join(literal(item) for item in value) + "])"
    sys.exit(f"{where}: {value!r} is a JSON type the table does not have")


def read_sections():
    config = json.loads(RECORDING.read_text())["config"]
    sections = []
    for name, body in config.items():
        if name in BUILT_FROM_SETTINGS:
            continue
        if not isinstance(body, dict):
            sys.exit(f"{name} is not an object of keys")
        sections.append((name, dict(body)))
    for (section, key), value in NOT_BUILT.items():
        recorded = dict(sections).get(section)
        if recorded is None or key not in recorded:
            sys.exit(f"NOT_BUILT names {section}.{key}, which the recording lacks")
        if type(recorded[key]) is not type(value):
            sys.exit(f"NOT_BUILT gives {section}.{key} another JSON type than the recording")
        recorded[key] = value
    return sections


def rust(sections):
    settings = []
    for section, keys in SETTINGS.items():
        recorded = dict(sections).get(section)
        if recorded is None:
            sys.exit(f"SETTINGS names the section {section}, which the recording lacks")
        for key in keys:
            if key not in recorded:
                sys.exit(f"{section}.{key} is in SETTINGS and not in the recording")
    for section, keys in EXTRA_SETTINGS.items():
        recorded = dict(sections).get(section)
        if recorded is None:
            sys.exit(f"EXTRA_SETTINGS names the section {section}, which the recording lacks")
        for key in keys:
            if key in recorded:
                sys.exit(f"{section}.{key} is recorded: move it to SETTINGS")
    for keys in list(SETTINGS.values()) + list(EXTRA_SETTINGS.values()):
        settings.extend(keys)
    if len(settings) != len(set(settings)):
        sys.exit("a key is a setting twice")
    names = [camel(key) for key in settings]
    if len(names) != len(set(names)):
        sys.exit("two settings make one variant name")

    out = []
    out.append(
        f"""//! The keys of `get_config` that fusenet has no setting for, and the ones it has.
//!
//! GENERATED from `fixtures/sabnzbd-api/get_config_full.body`, SABnzbd 4.5.4's own answer, by
//! `{SCRIPT}`. Do not edit it by hand: change SETTINGS in the script and rerun
//! `python3 -I {SCRIPT}`. Fixtures stay out of release artifacts, so what
//! ships is this table: the names, JSON types and default values of 4.5.4's keys, in its order.
//!
//! A [`Slot::Const`] is a key with no setting behind it, with the recorded value. A
//! [`Slot::Setting`] is one that fusenet takes from its own settings, and `config.rs` gives its
//! value. `categories` and `servers` are built from the settings and are not here.

use super::config::{{Const, Slot}};

/// A key that fusenet takes from its own settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Setting {{"""
    )
    for name in names:
        out.append(f"    {name},")
    out.append("}\n")
    out.append("impl Setting {")
    out.append("    /// The key as 4.5.4 spells it.")
    out.append("    pub(super) const fn key(self) -> &'static str {")
    out.append("        match self {")
    for key, name in zip(settings, names):
        out.append(f"            Self::{name} => {literal(key)},")
    out.append("        }")
    out.append("    }\n")
    out.append("    /// The setting a keyword is, matched exactly, or none.")
    out.append("    pub(super) fn of(keyword: &str) -> Option<Self> {")
    out.append("        match keyword {")
    for key, name in zip(settings, names):
        out.append(f"            {literal(key)} => Some(Self::{name}),")
    out.append("            _ => None,")
    out.append("        }")
    out.append("    }")
    out.append("}\n")

    out.append("/// The sections of `get_config` in 4.5.4's order, each with its keys in 4.5.4's order.")
    out.append("pub(super) const SECTIONS: &[(&str, &[Slot])] = &[")
    for name, body in sections:
        out.append(f"    ({literal(name)}, &[")
        mapped = SETTINGS.get(name, [])
        for key, value in body.items():
            if key in mapped:
                out.append(f"        Slot::Setting(Setting::{camel(key)}),")
            else:
                out.append(f"        Slot::Const({literal(key)}, {constant(name, key, value)}),")
        for key in EXTRA_SETTINGS.get(name, []):
            out.append(f"        Slot::Setting(Setting::{camel(key)}),")
        out.append("    ]),")
    out.append("];")
    return "\n".join(out) + "\n"


def formatted(text):
    done = subprocess.run(
        ["rustfmt", "--edition", "2024"],
        input=text,
        capture_output=True,
        text=True,
        check=False,
    )
    if done.returncode != 0:
        sys.exit(f"rustfmt refused the table:\n{done.stderr}")
    return done.stdout


def main(argv):
    if argv not in ([], ["--check"]):
        sys.exit(__doc__)
    text = formatted(rust(read_sections()))
    if argv == ["--check"]:
        if TABLE.read_text() != text:
            sys.exit(f"{TABLE.relative_to(ROOT)} is not what {SCRIPT} writes: rerun it")
        print(f"{TABLE.relative_to(ROOT)} is what {SCRIPT} writes")
        return
    TABLE.write_text(text)
    print(f"wrote {TABLE.relative_to(ROOT)}: {text.count(chr(10))} lines")


main(sys.argv[1:])
