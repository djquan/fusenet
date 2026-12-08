# Serve: post-processing scripts

A user who ran a script after each job under SABnzbd (nzbToMedia, Mylar's ComicRN, a notification) points `[downloads] scripts_dir` at the folder and gives a category its `script`. Each job in that category runs it once its folder is complete, with SABnzbd 4.5.4's eight arguments and `SAB_*` variables, and history shows what it said. Plan M11, the [Security model](../../../../docs/web-server/plan.md#security-model) and [Q10](../../../../docs/web-server/plan.md#open-questions-for-the-operator) set the rules; [`docs/web-server/research/scripts.md`](../../../../docs/web-server/research/scripts.md) is the contract and what SABnzbd does differently.

## Sub-features

- `scripts-list` with `scripts_dir` and `script_timeout = "2s"` in `[downloads]` and `script = "probe.sh"` in category `tv`, reloaded (`POST /native/v1/reload`, 200), `get_scripts` answers `{"scripts":["None","fail.sh","hang.sh","probe.sh"]}`: not `readme.txt` (no execute bit), `.hidden.sh`, or `outside.sh`, a link to a script outside the folder. The NZB key is a 403.
- `scripts-change` with the queue paused, a job added to `movies` (no script) says `None`; `change_script&value=<id>&value2=probe.sh` answers `{"status":true}` and the queue says `probe.sh`; `../../bin/sh`, `/bin/sh`, `outside.sh`, `readme.txt` and `missing.sh` each answer `{"status":false}` and the queue still says `probe.sh`; `None` answers `{"status":true}` and the queue says `None`.
- `scripts-run` a job added to `tv` says `probe.sh` in the queue, runs it once, and ends `Completed` with `script` `probe.sh`, `script_line` `imported <name>` (the script's last line), a last stage `{"name":"Script","actions":["imported <name>"]}`, no `script_log` key, and the folder byte for byte. The script saw the folder with `a.bin`, `b.bin` and `c.bin` in it, got `argv[0]` in `scripts_dir` and the arguments `<folder>`, `<name>.nzb`, `<name>`, `""`, `tv`, `""`, `0`, `""`, and an environment of `SAB_*` and only `PATH`, `HOME`, `LANG`, `LC_ALL` and `TZ` besides, with `SAB_NZO_ID`, `SAB_CAT`, `SAB_COMPLETE_DIR` and `SAB_SCRIPT` saying the job, and none of the full, NZB and feed keys or the news server's password in it or in the arguments. The server's log has `a script ended` and no environment.
- `scripts-fail` a job added with `script=fail.sh` (it exits 2 after writing `the app said no` to stderr) ends `Failed`, `fail_message` and `script_line` `Exit(2): the app said no`, `storage` its folder in `movies`, whole.
- `scripts-timeout` a job added with `script=hang.sh` (`exec sleep 300`) ends `Failed`, `Timed out after 2 s: waiting on the app`. The link out of the folder never ran.
- `scripts-again` a job added with `script=flaky.sh` (it exits 2 with `the token was refused` until a file says the token was renewed) ends `Failed`; once the file is there, `retry&value=<id>` answers `{"status":true,"nzo_id":"<the same id>"}`, the same job ends `Completed` with `script_line` `told the app` and `storage` the folder it had, the news server's BODY count does not move, `movies` holds `Script.Again` and no `Script.Again.1`, and the folder is byte for byte. The History page's button for such a row is "Run script again" (`crates/fusenet-cli/tests/serve_scripts.rs`).
- `scripts-ui` the History page (`/history`, after `fusenet auth set-password`), in headless Chrome, has a row for the `scripts-run` and the `scripts-fail` job, each with a `Script: <line>` summary (`Script: imported <name>`, `Script: Exit(2): the app said no`) over the script's output as text in the order it wrote it (`looking at the folder`, `imported <name>`; `calling the app`, `the app said no`), closed until the summary is clicked and shown after it, with no CSP violation or script error. A machine with no Chrome or Node 22 says `SKIP` for this step.

## How to get to it (user POV)

- In `config.toml`: `[downloads] scripts_dir = "/scripts"` (relative to the file, or absolute) and, optionally, `script_timeout = "1h"`; `[[category]] script = "nzbToSonarr.py"`. No API sets either.
- `curl "$WEB_URL/api?mode=get_scripts&apikey=KEY&output=json"`, `mode=change_script&value=<nzo_id>&value2=<name>`, or `script=<name>` on `addfile` and `addurl`, as SABnzbd takes them.

## Driving it with scripts/serve-scripts.sh

Preconditions: `.claude/skills/verify/scripts/launch.sh --serve --serve-news` (the default post), then `scripts/doctor.sh` is all `ok`.

- **`serve-scripts.sh`.** Writes the scripts into `$RUN/scripts` and a link to `$RUN/elsewhere/evil.sh`, edits `[downloads]` and category `tv` in the server's file, reloads, and runs the sub-features in the order above in about 10 s (`scripts-ui` last, in a headless Chrome driven by `browser.sh`). Every wait polls (`wait_until`) and none sleeps. Evidence: `$RUN/evidence/serve-scripts/` has the config file after the edit, each answer, the history slot of each job, and `probe/` with the arguments, the environment and the folder listing the probe wrote.

## Not driven yet

- A crash while the script runs (the restart fails the job and never runs the script again): `crates/fusenet-server/tests/dispatch_crash.rs`, point `mid_script`.
- A script that is replaced by a link out of the folder between `change_script` and its run, and the exact environment against a server environment full of secrets: `crates/fusenet-server/tests/dispatch_script.rs` and `tests/scripts.rs`.
