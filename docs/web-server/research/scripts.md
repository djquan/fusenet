# Post-processing scripts: research

Goal: run a user's post-processing script after a job, with the argument contract of SABnzbd 4.5.4, so that the scripts people already use (nzbToMedia, Mylar's ComicRN, their own shell scripts) work unchanged. The plan's [Security model](../plan.md#security-model) and [Q10](../plan.md#open-questions-for-the-operator) set the hard rules: no shell, a cleared environment, names only from a listing of `scripts_dir`. This file gives:

- the contract as SABnzbd 4.5.4 implements it;
- what common scripts and apps actually read;
- the contract fusenet implements, and why each rule is there;
- what fusenet deliberately does not keep.

## Sources and labels

- **SABnzbd 4.5.4 source (read).** The Ubuntu package `sabnzbdplus` 4.5.4+dfsg-4, installed at `/usr/share/sabnzbdplus/sabnzbd/`. It was diffed against upstream tag 4.5.4. `newsunpack.py`, `postproc.py`, `filesystem.py`, `api.py`, `cfg.py`, `nzbstuff.py` and `database.py` are byte-identical. `misc.py` differs only by two Debian lines at 487-488 (the version check), so a `misc.py` line past 486 is two higher than upstream. Citations are to the installed files. The source is GPL-2.0+; no code or text was copied.
- **SABnzbd wiki (read).** [Post-processing scripts](https://sabnzbd.org/wiki/configuration/4.5/scripts/post-processing-scripts). Where it and the code differ, the code wins, and the difference is noted.
- **Scripts and apps (read).** nzbToMedia (`clinton-hall/nzbToMedia`, master at `ce111f42`), Mylar3's ComicRN (`mylar3/mylar3`, master at `cdc94a44`), SABnzbd's own `scripts/Sample-PostProc.py` (tag 4.5.4), Sonarr (develop at `03f822c7`) and Radarr (develop at `baf55ead`).
- **fusenet (measured).** Every rule in [The contract fusenet implements](#3-the-contract-fusenet-implements) is held by a test that runs real scripts as real processes. [Tests](#6-tests) maps each rule to its test.

Labels: **read** (from source), **measured** (run), **inferred** (reasoned, not run). Everything in sections 1 and 2 is read unless it says otherwise. Nothing in them was observed by running SABnzbd.

## 1. SABnzbd 4.5.4's contract

### 1.1 When a script runs

- The script runs when `(all_ok or not cfg.safe_postproc()) and not nzb_list` (`postproc.py:546`).
- `safe_postproc` defaults to on (`cfg.py:433`). Its UI text is "Only unpack and run scripts on jobs that passed the verification stage" (`skintext.py:416-419`).
- So by default a script never sees a job whose verify or unpack failed, or one whose download already set `fail_msg` (`postproc.py:369-372`).
- The one failed status a default setup passes is `-1`, for an empty download with `empty_postproc` on (default off, `cfg.py:489`; `postproc.py:390`).
- A job that turns out to hold NZBs (`nzb_list`) runs no script.

### 1.2 Arguments

The command is built at `newsunpack.py:207-216`, called from `postproc.py:565-567`. Every item is passed through `str()`.

| argv | Holds | Source |
| --- | --- | --- |
| 0 | The script's path, `os.path.join(script_dir, name)` | `filesystem.py:607` |
| 1 | The job's final folder (`workdir_complete`) | `newsunpack.py:209` |
| 2 | `nzo.filename`, the NZB's file name as added, with `.nzb` | `newsunpack.py:210`, `nzbstuff.py:624` |
| 3 | `nzo.final_name`, the clean job name | `newsunpack.py:211` |
| 4 | Always `""`. The wiki still calls it the indexer's report number | `newsunpack.py:212` |
| 5 | The category; `*` for none, because `cat_to_opts` maps empty, `none`, `default` and unknown names to `*` | `misc.py:256-261` |
| 6 | The first newsgroup, or the literal `None` when the NZB has none | `nzbstuff.py:1817-1821` |
| 7 | The post-processing status: 0 OK, 1 verify failed, 2 unpack failed, 3 both, -1 an empty download | `postproc.py:528-531` |
| 8 | The indexer's failure URL from its `X-DNZB-Failure` header, else `""` | `newsunpack.py:206,215`, `urlgrabber.py:186-187` |

The PP level is not an argument. It is only `SAB_PP` in the environment.

### 1.3 Environment

`create_env` is at `newsunpack.py:1406-1460`.

- **The base is SABnzbd's whole environment**: `env = os.environ.copy()` (`:1411`). Only `PYTHONPATH` and `PYTHONHOME` are removed, and only on macOS (`:1454-1458`).
- **Job fields** become `SAB_<FIELD>` (`ENV_NZO_FIELDS`, `newsunpack.py:174-198`; `:1414-1427`). `None` becomes `""` and a bool `"0"` or `"1"`:
  `BYTES`, `BYTES_DOWNLOADED`, `BYTES_TRIED`, `CAT`, `CORRECT_PASSWORD`, `DUPLICATE`, `DUPLICATE_KEY`, `ENCRYPTED`, `FAIL_MSG`, `FILENAME`, `FINAL_NAME`, `GROUP`, `NZO_ID`, `OVERSIZED`, `PASSWORD`, `PP`, `PRIORITY`, `REPAIR`, `SCRIPT`, `STATUS` (always `Running` at that point, `postproc.py:562`), `UNPACK`, `UNWANTED_EXT`, `URL`.
- **Run fields** (`newsunpack.py:223-236`): `FAILURE_URL`, `COMPLETE_DIR` (argv 1), `PP_STATUS` (argv 7), `DOWNLOAD_TIME`, `AVG_BPS` (KiB/s despite the name, inferred from `nzbstuff.py:954`), `AGE`, `ORIG_NZB_GZ`, and, for a `.py` script only, `SAB_PYTHONUNBUFFERED=True`. The wiki says `PYTHONUNBUFFERED=1` is set; the code sets the prefixed name instead, so Python never sees it.
- **Always** (`newsunpack.py:1431-1441`): `PROGRAM_DIR`, `API_KEY`, `API_URL`, `PAR2_COMMAND`, `RAR_COMMAND`, `7ZIP_COMMAND`, `VERSION`. The wiki's `SAB_MULTIPAR_COMMAND` and `SAB_ZIP_COMMAND` are not in 4.5.4.

**Secrets in it.** `SAB_API_KEY` is the full API key. `SAB_PASSWORD` and `SAB_CORRECT_PASSWORD` are archive passwords. The inherited `os.environ` carries whatever SABnzbd was started with, which in a container is often every key of the stack. SABnzbd's own `Sample-PostProc.py` prints every `SAB_*` variable (`:18-21`), so the full key lands in the script log, in history's database and in the end-of-job email (inferred).

### 1.4 How it starts

- `subprocess.Popen(command, ...)` with a list: no shell (`misc.py:1328`).
- No `cwd`: the script inherits SABnzbd's working directory (`misc.py:1309-1325`).
- stdout is a pipe, stderr is merged into it (`"stderr": subprocess.STDOUT`, `misc.py:1311`), read as UTF-8 with `errors="replace"`.
- A `.py` file needs the user's execute bit, or the launch raises. One whose first two bytes are not `#!` is run with `sys.executable` (`misc.py:1279-1284`). Every other file runs on its own `#!` line.
- Optional `nice` and `ionice` prefixes, empty by default (`misc.py:1286-1293`, `cfg.py:411-413`).
- **No timeout.** The loop reads until end of file, then waits (`newsunpack.py:242-257`).
- Aborting post-processing kills the direct child only (`postproc.py:206-209`). A process the script started keeps running.

### 1.5 Exit code

- `ret = p.wait()` (`newsunpack.py:257`). A launch that throws gives `("Cannot run script <path>\r\n", -1)` (`:252-254`).
- A code that is not 0 fails the job only with `script_can_fail` on, which is off by default (`cfg.py:406`). Then `fail_msg = script_line` (`postproc.py:580-584`). With it off, the job is Completed whatever the script returned.
- No code has a special meaning for a post-processing script. (A pre-queue script's codes do, `newsunpack.py:1859-1866`; that is another feature.)

### 1.6 Output, `script_line` and `script_log`

- Each line is stripped and kept in a list with no limit; the list is joined with `\n` (`newsunpack.py:242-256`).
- `script_line` is the last line that is not blank, with HTML tags removed and anything of 150 characters or more cut to 147 and `...` (`postproc.py:1176-1196`, called at `:570`).
- A code that is not 0 makes it `Exit(<code>): <line> ` (with a trailing space), or `Script exit code is <code>` with no output. Exit 0 with no output is `Ran <script>` (`postproc.py:571-577`).
- The `Script` stage of the stage log says `Running user script <name>` while it runs, then `script_line` (`postproc.py:564,578`). When the log has more than one line, the stage gets an HTML link `(More)` to `./scriptlog?name=<nzo_id>` (`postproc.py:602-608`).
- `script_log` is stored zlib-compressed in history's database (`database.py:172-180,501-509`). The history API removes it from every slot (`database.py:601-602`). Only the web page `/scriptlog` shows it (`interface.py:498-505`). There is no API mode for it.
- While the script runs, history's `action_line` is `Running script: <latest line>` (`newsunpack.py:251`).

### 1.7 Listing and choosing a script

- `list_scripts` (`filesystem.py:575-598`) reads `script_dir` only if it is set and readable, with no recursion. `os.path.isfile` follows links, so a link to any file anywhere is listed. A file is kept if it ends in `.py` (no execute bit, dot or hidden check), or has the user's execute bit and does not start with a dot. The list is sorted with `str.casefold`. `None` is put first, and only when the folder could be read: with no folder the list is empty.
- `get_scripts` answers that list, with `None` and without `Default` (`api.py:725-726`), and needs the full key (`api.py:1040`). Fixture `get_scripts` (no folder) records `{"scripts":[]}` (measured).
- `is_valid_script(name)` is membership in the list (`filesystem.py:570-572`). `make_script_path` checks it again when the script is about to run, and refuses `none` and `default` (`filesystem.py:601-613`).
- `change_script` (`api.py:400-409`) maps an empty value or `none` to no script. The queue takes a name only when `is_valid_script` holds (`nzbqueue.py:259-268`), and the answer is `status: true` when at least one job took it. Full key (`api.py:1025`). Fixture `change_script` (`value2=None`) records `{"status":true}`.
- At add, `addfile`, `addlocalfile` and `addurl` take `script` (`api.py:305-356,634-644`). Empty and `default` mean the category's (`misc.py:216-234`). `cat_to_opts` does not check the name: an explicit script wins, else the category's, else `*`'s when the category says empty or `Default` (`misc.py:268-271`). A category's script defaults to `Default` (`config.py:540`), and `*`'s to `None` (`config.py:1145`). So an add can store a name that is not a script; it never runs, because `make_script_path` checks again (inferred).
- Queue and history slots say the job's script, or `None` (`api.py:1605`).

## 2. What scripts and apps rely on

| Reader | Reads | Writes back |
| --- | --- | --- |
| nzbToMedia | Detects SABnzbd by `SAB_SCRIPT` in the environment (`nzbToMedia.py:762-763`), else by 8 or more arguments (`core/processor/sab.py:7`). Environment path: `SAB_VERSION`, `SAB_COMPLETE_DIR`, `SAB_FINAL_NAME`, `SAB_PP_STATUS` (as an int), `SAB_NZO_ID`, `SAB_CAT`, `SAB_FAILURE_URL`, each with `os.environ[...]`, so a missing one is a `KeyError` (`core/processor/sab.py:10-21`). Argument path: argv 1, 2, 5, 7 and `''.join(argv[8:])` (`sab.py:24-50`); with no `nzo_id` it asks SABnzbd's API with the key in its own config file (`core/plugins/downloaders/nzb/utils.py:16-51`). It passes the `nzo_id` to Sonarr and Radarr as `downloadClientId` (`core/auto_process/tv.py:326-331`). A status above 0 runs failed-download handling (`tv.py:430`). | Exit 0, or -1 (255) on error (`nzbToMedia.py:776-795`); its last line is `<message>!`. Logs under its own folder (`core/__init__.py:32,39-42`) |
| Mylar3 ComicRN | argv 1 (folder), argv 3 (name), argv 7 (status) (`post-processing/sabnzbd/ComicRN.py:18-24`). Its config from `dirname(sys.argv[0])/autoProcessComics.cfg` (`autoProcessComics.py:37`), so `argv[0]` must be a real path in the scripts folder. No `SAB_*` variable | Exit 0 on "Post Processing SUCCESSFUL", else 1 |
| SABnzbd `Sample-PostProc.py` | Exactly nine argv items, else exit 1 (`:24-28`); prints every `SAB_*` variable (`:18-21`) | Exit 0; its last line is `script_line` |
| Sonarr, Radarr | No script field. `SabnzbdHistoryItem` maps `fail_message`, `bytes`, `category`, `nzb_name`, `download_time`, `storage`, `status`, `nzo_id`, `name` (`SabnzbdHistoryItem.cs:7-27`). `Failed` is Failed, `Completed` is Completed, every other status, `Running` included, is Downloading (`Sabnzbd.cs:138-157`) | Nothing. A script reaches them only through `status` and `fail_message` |

So the load-bearing parts are: argv 1, 3, 5 and 7 in their places, `SAB_SCRIPT`, `SAB_COMPLETE_DIR`, `SAB_FINAL_NAME`, `SAB_PP_STATUS`, `SAB_NZO_ID`, `SAB_CAT`, `SAB_VERSION` and `SAB_FAILURE_URL` present, `argv[0]` inside the scripts folder, and exit 0 for success. No common script reads `SAB_API_KEY` or a password from the environment (read: nzbToMedia and ComicRN keep their own keys in their own config files).

## 3. The contract fusenet implements

The code is `crates/fusenet-server/src/post/script.rs` (the listing, the judge, the arguments, the environment, the run and the verdict) and `post.rs` (the `Running` step).

| Rule | fusenet | Why |
| --- | --- | --- |
| Where scripts are | `[downloads] scripts_dir` in `config.toml`, a path relative to the file or absolute. No API writes it: `set_config` refuses `scripts_dir` and a category's `script` (M9's allowlist). No folder, no script runs | The API key must not become code execution ([S-B12](../reviews/build-security.md)). Only someone who can write the config file and the folder chooses what runs |
| A name | One file name: not empty, at most 255 bytes, no `/`, no control character, no leading dot, not `None` (`domain::ScriptName`). Stored and read back through the same rule | A name can never be a path, a hidden file, or SABnzbd's word for "no script" |
| A script | An entry of `scripts_dir` whose real path (links followed) is inside the real `scripts_dir`, is a regular file, and has an execute bit (`judge`). Listed sorted without regard to case | A link that leads out of the folder, to `/bin/sh` say, is not a script. A subfolder is not searched |
| Fresh every time | `get_scripts`, `change_script` and every run read the folder again. A run judges the name a moment before it starts the process | What a name meant when it was listed or picked does not count. A file replaced by a link out of the folder after it was listed does not run |
| `get_scripts` | `["None", <scripts>]`; `[]` when `scripts_dir` is unset or unreadable. Full key | 4.5.4's shape, and its fixture |
| A job's script | At add: the request's `script` if it is a well-formed name, `None` for none; otherwise the category's, else `*`'s (`Default` or unset means inherit, `None` means none). `change_cat` takes the new category's. `change_script` takes `None` (any case) or a name the fresh listing has, exactly; anything else answers `status: false` and changes nothing. Only a job the queue lists changes; one in its server step keeps its script | `cat_to_opts` and `change_script` of 4.5.4. An add's name is kept unchecked as 4.5.4 keeps it; it runs only if the listing has it when the step begins |
| When | After the `Moving` step: renames, permissions, and every file, folder, `output_dir` and its parent synced. Only for a job the engine completed: status is always 0 | The script sees the folder the app will import. SABnzbd's default (`safe_postproc`) never runs a script for a failed job either |
| Start | `execve` of the judged real path with exactly eight arguments, no shell. Own process group. Working directory `scripts_dir`. stdin `/dev/null`. stdout and stderr on one pipe | No shell means no quoting bug and no injection through a job name. A process group keeps a terminal's Ctrl-C to the server from reaching the script; the server's stop decides |
| Arguments | argv 1 the job folder, 2 the NZB's name, 3 the folder's name, 4 `""`, 5 the category (`*` for none), 6 `""`, 7 `0`, 8 `""` | SABnzbd's places. fusenet keeps no newsgroup and no failure URL |
| Environment | Cleared, then: `SAB_SCRIPT`, `SAB_VERSION`, `SAB_NZO_ID`, `SAB_FILENAME`, `SAB_FINAL_NAME`, `SAB_COMPLETE_DIR`, `SAB_CAT`, `SAB_PP`, `SAB_REPAIR`, `SAB_UNPACK`, `SAB_PRIORITY`, `SAB_STATUS` (`Running`), `SAB_PP_STATUS` (`0`), `SAB_FAIL_MSG`, `SAB_FAILURE_URL`, `SAB_GROUP` (all three `""`), `SAB_URL` (the add URL with key values blanked, or `""`), `SAB_BYTES`, `SAB_BYTES_DOWNLOADED`, `SAB_DOWNLOAD_TIME`, `SAB_DUPLICATE_KEY`; and from the server's own environment only `PATH` (a default when unset), `HOME`, `LANG`, `LC_ALL`, `TZ` | Every variable nzbToMedia reads is there. No key, no password, and nothing else the server was started with ([HP21](../plan.md#hp21-secrets-at-rest-and-in-logs)) |
| Timeout | `[downloads] script_timeout`, file only, 1 s to 24 h, default 1 h. At the timeout the script is sent SIGKILL. Output is read for 2 s more after the script ends, then the pipe is dropped | A hung script must not hold the queue's server step for ever. SABnzbd has none |
| Output | The last 64 KiB are kept, with a first line that says how many bytes went before. `script_line` is the last line that is not blank, cut at 150 characters to 147 and `...` | A script that writes gigabytes cannot fill memory or the database |
| Exit | 0: Completed. Any other code: Failed, kind `script`, `Exit(<code>): <line>` or `Script exit code is <code>`. A signal: `Killed by signal <n>: <line>`. The timeout: `Timed out after <s> s: <line>`. `fail_message` is `script_line`. Exit 0 with no output: `Ran <name>` | The plan's lifecycle (`Running --> Failed`), which is SABnzbd with `script_can_fail` on. An app sees the failure in `status` and `fail_message` |
| A script that does not start | The name is not in the listing now, leads outside, is not a file, has no execute bit, or the system will not start it (a bad `#!` line): nothing runs. The job completes, `script_line` is `Cannot run script <name>: <reason>`, and a `script` warning row says the same | The files are whole and synced. Failing the job would make Sonarr blocklist a good release and fetch it again |
| History | `script` (the name or `None`) in queue and history slots; `script_line`; a last stage `Script` with the line. `script_log` is stored (the `script_log` column, migration 3) and never in the API, as in 4.5.4 | 4.5.4's fields |
| Running | `post_step = running` and `script_started` are committed before the script starts. History says `Running`; Sonarr reads that as still downloading | Crash safety, below |
| A restart | A row found in `Running` is failed, kind `script`, "The script <name> was stopped by a restart; it is not run again". The script is not run a second time | Below |
| Logging | One `info` line per run with the job, the name and `script_line`. The environment and the arguments are never logged | [HP21](../plan.md#hp21-secrets-at-rest-and-in-logs) |

### Restart: fail, not rerun

A script acts outside what the server can redo or undo. nzbToMedia tells Sonarr to import, which moves the files out of the folder. A user's script may move, delete, transcode or announce. Running it twice can import twice, notify twice, or act on a folder it already emptied; and the server cannot know how far the first run got. The `Moving` step is idempotent and is redone; `Running` is not. So `Running` is committed before the script starts (a crash between the commit and the start costs a script that never ran, which is the safe side), and a restart that finds it fails the job with a message that says why. The plan's restart sequence already says "a script that started is not rerun". The folder is complete and named in `storage`, so the user can run the script by hand or retry.

A graceful stop does not wait for a script: the server gives followers 5 s, then the process exits, and the script is killed when the runtime drops the step that holds it (`kill_on_drop`; inferred, not run). The next start fails the job as above.

## 4. Deliberately not kept

| SABnzbd 4.5.4 | fusenet | Why |
| --- | --- | --- |
| The whole `os.environ` passed through | Cleared; five named variables | Secrets of the stack must not reach a script |
| `SAB_API_KEY`, `SAB_PASSWORD`, `SAB_CORRECT_PASSWORD` | Not set | Secrets. No surveyed script reads them |
| `SAB_PROGRAM_DIR`, `SAB_PAR2_COMMAND`, `SAB_RAR_COMMAND`, `SAB_7ZIP_COMMAND`, `SAB_API_URL`, `SAB_ORIG_NZB_GZ`, `SAB_AVG_BPS`, `SAB_AGE`, `SAB_ENCRYPTED`, `SAB_OVERSIZED`, `SAB_UNWANTED_EXT`, `SAB_BYTES_TRIED`, `SAB_DUPLICATE`, `SAB_PYTHONUNBUFFERED` | Not set | fusenet has no external par2 or unrar, keeps no NZB copy at that path, and does not track these numbers. No surveyed script reads them |
| argv 6, the newsgroup (or `None`) | `""` | fusenet does not keep the newsgroups of a job |
| argv 8 and `SAB_FAILURE_URL`, the indexer's failure link | `""` | fusenet does not keep `X-DNZB-Failure` |
| A script for a failed job (`safe_postproc` off, `empty_postproc`) | Never | A script runs only after `Moving`, which only a completed engine job reaches. History already tells an app a job failed |
| `script_can_fail` off by default: a failing script leaves the job Completed | A code that is not 0 fails the job | The plan's lifecycle. The operator can make a script exit 0 |
| A `.py` file listed without an execute bit, and run with Python's interpreter when it has no `#!` | Listed and run only with an execute bit, on its own `#!` line | No interpreter guessing; `execve` runs what the file says |
| A link to anywhere listed and run | Only a link whose target is inside `scripts_dir` | A link out of the folder is how a name would reach `/bin/sh` |
| A hidden `.py` file listed | No name starting with a dot | One rule for every name |
| The working directory of SABnzbd | `scripts_dir` | Predictable, and where nzbToMedia and ComicRN keep their files anyway |
| No timeout; output kept in full | `script_timeout`; the last 64 KiB | A hung or noisy script cannot hold the queue or fill the disk |
| HTML tags stripped from `script_line`; an HTML `(More)` link in the stage log | Neither | fusenet's UI escapes every string; the API gives `script_line` as text |
| The trailing space of `Exit(<code>): <line> ` | No trailing space | A quirk no reader depends on |
| The `/scriptlog` page and the end-of-job email | `script_log` is stored; the UI (M8) has not shown it yet. No email | Email is a non-goal |
| `action_line` with the script's latest line while it runs | `""` | The live line is not kept outside the process |
| Pre-queue and end-of-queue scripts | Not built | Q10 is about post-processing scripts; a pre-queue script takes the password in argv |
| `nice` and `ionice` prefixes | None | Not asked for; the container or unit sets priority |

## 5. Limits that remain

- **Write access to `scripts_dir` is the trust boundary.** Whoever can write a file there can run code as the server, by design. The listing and the judge stop the API from naming anything else. A file swapped in the moment between the judge and `execve` runs, but only someone who could already write the folder can swap it.
- **At the timeout the script's process group is signalled, not only the script.** SIGTERM goes to the group, and SIGKILL 2 s later. `kill(2)` with a negative pid needs a libc binding, which the plan avoids ("Sending signals: not done", [Crates the plan avoids](../plan.md#crates-the-plan-avoids)), so the server runs `/bin/kill -TERM -- -<pgid>` as a child process. Where there is no `/bin/kill` (the distroless image) it kills the script alone, as before. A process that called `setsid` is out of the group and out of reach. A script that ended by itself is not signalled: what it left is its own business, as in SABnzbd (`postproc.py:206-209`). The server stops reading the pipe 2 s after the script ends, so a leftover process cannot stall the step; it gets `SIGPIPE` if it writes again.

## 6. Tests

| Rule | Test |
| --- | --- |
| The listing: executable visible files, links inside only, sorted; a missing folder lists nothing; each refusal's reason; a name only as listed (`/`, `..`, `../x`, `/bin/sh`, `sub/x`, `None`, a link out, a non-executable file, a hidden file, another case) | `crates/fusenet-server/tests/scripts.rs`, `listing` |
| The eight arguments, the working directory, the exact environment, nothing of the test process's own environment, the default `PATH`; no archive password | `scripts.rs`, `contract` |
| Exit codes, a signal, the timeout with leftover children holding the pipe (ended by SIGTERM, and by SIGKILL after the grace when they ignore it), a script that ended in time left alone, 4 MiB of output kept as its last 64 KiB, stderr merged in order, a bad `#!` line | `scripts.rs`, `ending`; the line rules in `post/script.rs` unit tests |
| `Running` stored before the script; history `Running`; exit 0 Completed; exit 3 Failed with the line; timeout; a missing script and no `scripts_dir` complete with a warning; a script replaced by a link out after it was listed never runs | `crates/fusenet-server/tests/dispatch_script.rs` |
| A crash while the script runs: the restart fails the job and the script ran once. A crash before the outcome: `Moving` is redone and the script runs once | `crates/fusenet-server/tests/dispatch_crash.rs` (feature `crash-points`, point `mid_script`) |
| The stored shapes: `Running` needs a script and a start, a script's line and log come together and only with a report | `domain/row/shapes.rs`, `domain/lifecycle/tests.rs` |
| Through the binary: `get_scripts`, `change_script` with every refused name and the NZB key, an add's and a category's script, `change_cat`; a category's script runs, its history fields, and it sees no key, no news-server password and no variable of the server's own; a failing and a hanging script fail the job for the app | `crates/fusenet-cli/tests/serve_scripts.rs` |
| What a user does: a category with a script, end to end | The `verify` skill's `serve-scripts` journey |
