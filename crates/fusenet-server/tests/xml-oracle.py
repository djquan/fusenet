#!/usr/bin/env python3
"""The XML that SABnzbd 4.5.4 writes for a JSON document, from its own code.

    python3 -I tests/xml-oracle.py [SABNZBD_SOURCE_DIR] < documents.jsonl

Reads one JSON document per line and prints, for each, the JSON string of the answer that
`api.py` would send with `output=xml` if the document were what the mode reports. It runs
`XmlOutputFactory` and `plural_to_single` as 4.5.4 has them, so the expected texts of
`sab_xml.rs` (`ORACLE`) can be made again. SABnzbd's source is `/usr/share/sabnzbdplus/sabnzbd`
when it is installed from the Debian package.

The root follows `report`: an object with one member is `report(keyword=<member>)`, except
`{"status": <bool>}`, which is `report()`, and any other document is `report(keyword="")`. Names
and text go in as they are, as 4.5.4 writes them, so a document whose keys are not XML names
gets the XML 4.5.4 would give it, which is not well formed.
"""
import json
import sys
from xml.sax.saxutils import escape

source_dir = sys.argv[1] if len(sys.argv) > 1 else "/usr/share/sabnzbdplus/sabnzbd"
api = open(f"{source_dir}/api.py", encoding="utf-8").read()
table = api[api.index("_PLURAL_TO_SINGLE = {"):api.index("def del_from_section")]
factory = api[api.index("class XmlOutputFactory"):api.index("def handle_server_api")]

names = {"xml_name": lambda value: "" if value is None else escape(str(value))}
exec(table, names)
exec(factory, names)


def report(keyword, data):
    text = names["XmlOutputFactory"]().run(keyword or "result", data)
    return '<?xml version="1.0" encoding="UTF-8" ?>\n%s\n' % text


def answer(document):
    if isinstance(document, dict) and len(document) == 1:
        (key, value), = document.items()
        if not (key == "status" and isinstance(value, bool)):
            return report(key, value)
    return report("", document)


for line in sys.stdin:
    if line.strip():
        print(json.dumps(answer(json.loads(line))))
