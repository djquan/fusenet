"""Check the comparison against two independent stores with no timed assertions.

After building the release CLI and testserver examples, run python3 -I bench/test_pages.py.
"""

import contextlib
import io
import socket
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace

sys.path.insert(0, str(Path(__file__).resolve().parent))
import pages  # noqa: E402


class PageComparison(unittest.TestCase):
    def test_each_calendar_is_read_with_the_key_of_its_own_server(self):
        release = pages.REPO / "target/release"
        with contextlib.ExitStack() as stack:
            scratch = Path(stack.enter_context(tempfile.TemporaryDirectory()))
            fakes = pages.Fakes(release / "examples", scratch)
            stack.callback(fakes.stop)
            apps, ports = [], []
            for label in ("base", "new"):
                port = stack.enter_context(socket.socket())
                port.bind(("127.0.0.1", 0))
                ports.append(port)
                app = pages.App(label, release / "fusenet", scratch / label,
                                port.getsockname()[1], fakes)
                stack.callback(app.stop)
                app.configure()
                apps.append(app)
            results = {}
            for port in ports:
                port.close()
            with contextlib.redirect_stdout(io.StringIO()):
                pages.part_pages(SimpleNamespace(settle=0, rounds=1), apps, results)
            calendars = results["pages"]["/calendar.ics"]
            for app in apps:
                self.assertEqual(calendars[app.label]["status"], 200, app.label)
                self.assertGreater(calendars[app.label]["bytes"], 0)
        self.assertTrue(fakes.news.process.stdout.closed)
        for process in fakes.indexers.processes:
            self.assertTrue(process.stdout.closed)


if __name__ == "__main__":
    unittest.main()
