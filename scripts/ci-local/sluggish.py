#!/usr/bin/env python3
"""Runs the tests of the server and the CLI on a fusenet that is slow on purpose, and says which fail.

A test that fails here assumes a fast machine, or fusenet is wrong when it is slow. Either is red on
GitHub sooner or later. The commit is checked out in a worktree of its own, where the naps below are
written into the source, so nothing of this can be committed. A seed says how long each nap is.

    scripts/ci-local/sluggish.py [--seed N] [--rev REV] [FILTER...]

A FILTER is a test's name or a part of it (`serve_ui_queue_browser::`); without one, everything runs,
which takes about 20 minutes. The worktree, its build and the logs stay in
~/fusenet-ci-local/sluggish-<hash of the checkout path> (CI_LOCAL_DIR) for the next run.

One test may fail here and say nothing: `serve_auth::a_burst_of_wrong_logins_does_not_hold_up_a_poll`
counts the polls answered while a password is hashed, and the naps are before each answer to a poll
and not in the hash.
"""

import argparse
import hashlib
import os
import pathlib
import random
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
SRC = "crates/fusenet-server/src/"

# Each nap: the file, the text it goes before (`<`) or after (`>`), which the file has once, and the
# longest it takes in milliseconds. They are where a reader can see one half of a change: between a
# question and its answer, a commit and the row, warning or file that follows it, and a news
# server's answer and its place in the status.
NAPS = [
    ("http/router.rs", ">", "    async fn serve(&self, peer: SocketAddr, request: Request<Incoming>) -> Response<Body> {\n", 260),
    ("server_status.rs", "<", "                        status.record_since(&server.name, server.login, found, begun);\n", 400),
    ("dispatch.rs", ">", "    async fn warn(&self, kind: &str, text: &str) {\n", 1500),
    ("dispatch/remove.rs", "<", "            let removed = tokio::task::spawn_blocking(move || remove_folder(&folder)).await;\n", 700),
    ("post.rs", "<", '        crash_point!("after_complete_commit");\n', 700),
    ("watch.rs", ">", "    async fn warn(&self, text: String) -> Result<(), Stopped> {\n", 1500),
]
for watcher in ("movies/watch.rs", "series/watch.rs"):
    NAPS += [
        (watcher, ">", "    async fn say(&self, text: &str) -> Result<(), Stopped> {\n", 1500),
        (watcher, "<", "        for text in replaced::retire(store, now).await? {\n", 900),
        (watcher, "<", "            let removed = tokio::task::spawn_blocking(move || remove_finished(&storage)).await;\n", 700),
    ]

# The free space is another one at each look, as on a disk that other programs write to.
LOOK = "        let free = free_space(snapshot.dirs.work.clone()).await;\n"
OTHER_FREE = """        let free = {
            static LOOKS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            free + (LOOKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) << 40)
        };
"""

SUITES = {
    "fusenet-server and fusenet-cli": "-p fusenet-server -p fusenet-cli",
    "fusenet, crash points": "-p fusenet --features crash-points --test crash",
    "fusenet-server, crash points": "-p fusenet-server --features crash-points --test server -- crash_points:: dispatch_crash::",
    "fusenet-cli, crash points": "-p fusenet-cli --features crash-points --test cli -- serve_holds:: serve_suspend:: serve_servers:: dod:: serve_ui_restore::a_crash_during_a_restore serve_ui_series::a_crash_during_manual_import",
}


def nap(longest, dice):
    """A block that sleeps for up to `longest` milliseconds, each time another while."""
    step, start = dice.randrange(1, longest) | 1, dice.randrange(longest)
    return (
        "{ static NAPS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0); "
        "let nap = NAPS.fetch_add(1, std::sync::atomic::Ordering::Relaxed); "
        f"tokio::time::sleep(std::time::Duration::from_millis((nap % 1_000_000 * {step} + {start}) % {longest})).await; }}\n"
    )


def put(tree, name, text, slow):
    path = tree / SRC / name
    source = path.read_text()
    if source.count(text) != 1:
        sys.exit(f"{name} has {source.count(text)} of this, not one; give {__file__} its new text:\n{text}")
    path.write_text(source.replace(text, slow))


def slow_down(tree, seed):
    dice = random.Random(seed)
    for name, side, text, longest in NAPS:
        block = nap(longest, dice)
        put(tree, name, text, text + block if side == ">" else block + text)
    put(tree, "http/ui/hub.rs", LOOK, LOOK + OTHER_FREE)


def main():
    ask = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ask.add_argument("--seed", type=int, default=1)
    ask.add_argument("--rev", default="HEAD")
    ask.add_argument("filters", nargs="*")
    asked = ask.parse_args()

    checkout = hashlib.sha256(str(ROOT).encode()).hexdigest()[:12]
    home = pathlib.Path(os.environ.get("CI_LOCAL_DIR") or pathlib.Path.home() / f"fusenet-ci-local/sluggish-{checkout}")
    tree, logs, tmp = home / "tree", home / "logs", home / "tmp"
    for folder in (logs, tmp):
        folder.mkdir(parents=True, exist_ok=True)
    rev = subprocess.check_output(["git", "rev-parse", asked.rev], cwd=ROOT, text=True).strip()
    if tree.exists():
        subprocess.check_call(["git", "checkout", "--quiet", "--force", "--detach", rev], cwd=tree)
    else:
        subprocess.check_call(["git", "worktree", "add", "--quiet", "--detach", str(tree), rev], cwd=ROOT)
    slow_down(tree, asked.seed)

    env = dict(os.environ, CARGO_TARGET_DIR=str(home / "target"), TMPDIR=str(tmp), FUSENET_REQUIRE_BROWSER="1")
    env.setdefault("RUST_TEST_THREADS", "8")
    red = False
    for suite, args in SUITES.items():
        if asked.filters:
            args = f"{args.split(' -- ')[0]} -- {' '.join(asked.filters)}"
        log = logs / f"{re.sub('[^a-z]+', '-', suite)}-{asked.seed}.log"
        with log.open("w") as out:
            status = subprocess.run(["cargo", "test", "--no-fail-fast", *args.split()], cwd=tree, env=env, stdout=out, stderr=subprocess.STDOUT).returncode
        failed = sorted(set(re.findall(r"^    (\w+(?:::\w+)+)$", log.read_text(errors="replace"), re.M)))
        print(f"{suite}: {'ok' if status == 0 else f'{len(failed)} failed' if failed else 'did not run'} ({log})", flush=True)
        for test in failed if status else []:
            print(f"    {test}", flush=True)
        red = red or status != 0
    sys.exit(red)


if __name__ == "__main__":
    main()
