"""Check the comparison against two independent stores with no timed assertions.

After building the release CLI and testserver examples, run python3 -I bench/test_pages.py.
"""

import contextlib
import io
import socket
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace

sys.path.insert(0, str(Path(__file__).resolve().parent))
import busy  # noqa: E402
import pages  # noqa: E402


class PageComparison(unittest.TestCase):
    def test_a_failed_start_cannot_use_the_ping_of_another_server(self):
        release = pages.REPO / "target/release"
        with contextlib.ExitStack() as stack:
            scratch = Path(stack.enter_context(tempfile.TemporaryDirectory()))
            fakes = pages.Fakes(release / "examples", scratch)
            stack.callback(fakes.stop)
            with socket.socket() as port:
                port.bind(("127.0.0.1", 0))
                shared = port.getsockname()[1]
            first, second = [
                pages.App(label, release / "fusenet", scratch / label, shared, fakes)
                for label in ("first", "second")
            ]
            for app in (first, second):
                stack.callback(app.stop)
                app.configure()
            first.start()
            with self.assertRaises(SystemExit):
                second.start()
            self.assertEqual(first.get("/ping")[0], 200)

    def test_pause_comparison_resumes_every_job_after_the_warm_up(self):
        release = pages.REPO / "target/release"
        with contextlib.ExitStack() as stack:
            scratch = Path(stack.enter_context(tempfile.TemporaryDirectory()))
            fakes = pages.Fakes(release / "examples", scratch)
            stack.callback(fakes.stop)
            app = pages.App("base", release / "fusenet", scratch / "base", pages.ports(1)[0], fakes)
            stack.callback(app.stop)
            app.configure()
            app.start()
            pages.add_queue(app)
            app.stop()
            results = {}
            with contextlib.redirect_stdout(io.StringIO()):
                pages.part_pause(SimpleNamespace(settle=0, rounds=1), [app], results)
            row = results["pause"]["base"]
            self.assertEqual(row["jobs"], pages.QUEUED)
            self.assertEqual(len(row["ms"]), 1)
            app.start()
            jobs = app.api(mode="queue", limit=0)["queue"]["slots"]
            self.assertEqual([job["status"] for job in jobs], ["Queued"] * pages.QUEUED)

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
            self.assertIn("/history?search=Harbor", results["pages"])
            calendars = results["pages"]["/calendar.ics"]
            for app in apps:
                self.assertEqual(calendars[app.label]["status"], 200, app.label)
                self.assertGreater(calendars[app.label]["bytes"], 0)
        self.assertTrue(fakes.news.process.stdout.closed)
        for process in fakes.indexers.processes:
            self.assertTrue(process.stdout.closed)


class BusyStores(unittest.TestCase):
    def test_a_run_leaves_unrelated_folders_in_scratch_and_on_the_other_disk_alone(self):
        release = pages.REPO / "target/release"
        with contextlib.ExitStack() as stack:
            scratch = Path(stack.enter_context(tempfile.TemporaryDirectory()))
            for name in ("base", "fakes", "films-base"):
                folder = scratch / name
                folder.mkdir()
                (folder / "keep").write_text("unrelated")
            fakes = pages.Fakes(release / "examples", scratch)
            stack.callback(fakes.stop)
            with self.subTest(folder="fakes"):
                self.assertTrue((scratch / "fakes/keep").is_file())
            with self.subTest(folder="base"), self.assertRaisesRegex(SystemExit, "benchmark"):
                pages.App("base", release / "fusenet", scratch / "base", 18301, fakes)
            with busy.film_library(scratch, "base") as library:
                self.assertNotEqual(Path(library), scratch / "films-base")
                self.assertTrue(Path(library).is_dir())
            self.assertFalse(Path(library).exists())
            for name in ("base", "fakes", "films-base"):
                self.assertEqual((scratch / name / "keep").read_text(), "unrelated")

    def test_build_labels_are_checked_before_starting_helpers(self):
        with tempfile.TemporaryDirectory() as root:
            scratch = Path(root) / "scratch"
            scratch.mkdir()
            (scratch / "linked").symlink_to(root, target_is_directory=True)
            for builds in (["../outside=bin"], ["=bin"], ["one"], ["one="], ["fakes=bin"],
                           ["linked=bin"], ["one=bin", "one=other"], ["news-clean=a"]):
                with self.subTest(builds=builds):
                    args = [sys.executable, "-I", str(pages.REPO / "bench/busy.py"),
                            "--scratch", str(scratch), "--examples", root]
                    for build in builds:
                        args.extend(["--build", build])
                    run = subprocess.run(args, capture_output=True, text=True)
                    self.assertEqual(run.returncode, 2, run.stderr)
                    self.assertIn("--build", run.stderr)
                    self.assertFalse((scratch / "fakes").exists())

    def test_one_build_can_seed_its_store_and_add_a_second_without_replacing_the_first(self):
        release = pages.REPO / "target/release"
        with contextlib.ExitStack() as stack:
            scratch = Path(stack.enter_context(tempfile.TemporaryDirectory()))
            fakes = pages.Fakes(release / "examples", scratch)
            stack.callback(fakes.stop)
            apps = []
            for label in ("one", "two"):
                with socket.socket() as port:
                    port.bind(("127.0.0.1", 0))
                    app = busy.Busy(label, release / "fusenet", scratch / label,
                                    port.getsockname()[1], fakes)
                stack.callback(app.stop)
                apps.append(app)
                busy.prepare_stores(apps)
                self.assertTrue(pages.database(app.home).is_file())
                if label == "one":
                    marker = app.home / "keep"
                    marker.write_text("unchanged")
            self.assertEqual(marker.read_text(), "unchanged")


if __name__ == "__main__":
    unittest.main()
