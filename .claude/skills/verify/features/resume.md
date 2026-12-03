# Resume

Running the same `fusenet download` command again after the job stopped, whether by Ctrl-C, by a failure, or by being killed, continues it. The work directory `work/<job id>/` holds the partial files and an append-only journal that records each segment after its bytes were written. The rerun replays the journal, checks it against the files on disk, and fetches only what is not there. This covers the plan's definition of done item 7.

## Sub-features

- `res-resumed` the rerun's stdout has a `resumed` event with `segments` and `bytes`, and the `completed` event repeats the count as `resumed_segments`. Text mode says `resuming: N segments (...) are already downloaded` on stderr.
- `res-no-refetch` the articles kept plus the articles the second run asks the server for equal the NZB's segment count: nothing written before the interrupt is fetched again, and what was in flight at the signal is.
- `res-bytes` the output is byte-identical to what the server was given.
- `res-verified` the resumed job still goes on to verify: its states are `queued>downloading>verifying>completed`, with nothing damaged and nothing repaired.
- `res-cleanup` the work directory is gone after the completed rerun.
- `res-journal` after the interrupt `work/<id>/journal` exists and is not empty, beside `partial/file-<n>`.

Not driven here: a kill after every result is in the output and before the work directory is gone. The rerun of that job exits 0 at once with `finished_earlier: true` in its `completed` event and fetches nothing (the CLI tests `dod7_a_run_that_died_while_deleting_its_work_directory_is_finished_by_the_rerun` and `dod7_a_kill_while_the_results_move...` do it); a kill after the work directory is gone leaves a finished job the rerun cannot tell from a second download, which exits 2 (`output_exists`) as [download-clean](./download-clean.md) says. Also not driven: `kill -9` at random points and torn journal tails (the CLI tests `kill_nine_*` and `a_journal_cut_in_a_record_or_with_a_flipped_bit...` do it with a seeded loop), another process holding the job (`work_dir_in_use`), a work directory that holds another NZB (`work_dir_mismatch`), and power loss, which the journal does not guard against (it is written but not fsynced). Nor is a journal that cannot be written (a full disk, say): the download goes on with one `warning` of kind `journal_failed` whose text gives the OS reason, and a rerun cannot resume from what that run fetched after the failure.

## How to get to it (user POV)

- Run `fusenet download post.nzb ...`, press Ctrl-C, run the same command again.
- Articles that were missing are asked for again on the rerun, because the servers may have changed.

## Driving it with scripts/resume.sh

Preconditions:

- `PAYLOAD="big.bin:6000000" .claude/skills/verify/scripts/launch.sh --slow 800000 --part-size 100000` succeeded, so the download lasts several seconds, and `scripts/doctor.sh` is all `ok`.

- **Whole journey.** `.claude/skills/verify/scripts/resume.sh`. It interrupts the first run after more than 1.5 MB, reruns the same command, and asserts every item above. The server's counters (`$RUN/stats`, which has one `body <id>=<count>` line per article) give the fetches of each run. It ends with `RESULT: pass`. Evidence: `$RUN/evidence/resume/` (the first run's stdout, stderr and exit code, the second run's command, stdout, stderr and exit code, and the counters after each).
- **By hand.** Interrupt `fusenet download --json ...` with `kill -INT`, `ls $RUN/work/*/`, rerun the identical command, and read the `resumed` line with `jq -c 'select(.event=="resumed")'`.

## Gotchas

- Both runs go through the slow server, so the journey takes about ten seconds. Do not raise `--slow` to shorten it: a fast server finishes before the signal lands.
- `kept + fetched = segments` holds because the articles in flight when the signal landed were not written, and the second run asks for them again. The journey counts the second run's requests as the growth of `bodies=`, so a rerun that fetches something twice shows up as a surplus.
- A kept segment is one the journal vouches for and whose file is still there. Deleting `work/<id>/partial/file-0` between the runs makes the rerun start that file over, which is correct and which this journey does not do.
