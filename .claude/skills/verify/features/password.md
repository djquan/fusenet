# Archive passwords

An encrypted RAR5 set needs its password. `fusenet download` tries the passwords it has in this order: `--password`, then the NZB's `password` meta tags (the first eight), then the `{{password}}` in the NZB's file name. A job that has none exits 5 with `password_required`; one whose passwords all fail exits 5 with `wrong_password`. Both keep the downloaded files in the work directory, so the next run with the right password resumes instead of downloading again. This is the plan's definition of done item 5.

## Sub-features

- `pw-none` no password: exit 5, last event `failed` with `error` `password_required` and `exit_code` 5, a message that says a password is required, a `hint` that names `--password` and `{{password}}`. Nothing is published to the output directory and the downloaded files stay under `work/<id>/files`. In text mode stderr says `fusenet: a password is required`.
- `pw-wrong` `--password` with a wrong value: exit 5, `error` `wrong_password`, a message that says the password is wrong; nothing published, files kept.
- `pw-flag` the right password in `--password`: exit 0, a `resumed` event for the kept files, the output holds exactly the files the fixture's `expected.sha256` lists, no `.rar` or `.par2` file. Across the four runs so far the server was asked for each article of each volume exactly once.
- `pw-name` the NZB copied to `post{{<password>}}.nzb` and no `--password`: exit 0, the right bytes, and the job is named `post`, so the output is `out/post` and the password is in neither stdout nor stderr.
- `pw-meta` an NZB with `<head><meta type="password">...</meta></head>` and no `--password`: exit 0, the right bytes. `fusenet inspect` of that NZB says `passwords: 1` and prints nothing of it.
- `pw-order` a wrong `--password` does not stop the NZB's own password from being tried: with the right one in the file name the job exits 0.

## How to get to it (user POV)

- `fusenet download post.nzb --password '...'`, or a post whose NZB carries the password in its `password` meta or in its file name as `Name{{password}}.nzb`.

## Driving it with scripts/password.sh

Preconditions, either of:

- `FIXTURE=dod5-password-data .claude/skills/verify/scripts/launch.sh`: two RAR5 volumes with encrypted file data and readable names, and a PAR2 set of 7 blocks.
- `FIXTURE=dod5-password-headers .claude/skills/verify/scripts/launch.sh`: the same with the headers encrypted too, so even the file names are hidden.
- `scripts/doctor.sh` is all `ok`.

- **Whole journey.** `.claude/skills/verify/scripts/password.sh`. It reads the fixture's password from `$RUN/password.txt` (copied there by `launch.sh`), runs no password, text mode, wrong password and the right one in `--password` in that order on one work directory, then resets and runs the file name, the meta and the wrong-flag-then-name cases. It ends with `RESULT: pass`. Evidence: `$RUN/evidence/password-none/`, `password-none-text/`, `password-wrong/`, `password-flag/` (with `server-stats.txt`), `password-name/`, `password-meta/`, `password-meta-inspect/`, `password-wrong-flag-then-name/`.
- **By hand.** `scripts/capture.sh pw -- $FUSENET download --json --config $CONFIG -o $RUN/out $NZB` exits 5; add `--password "$(tr -d '\n' < $RUN/password.txt)"` and rerun it.

## Gotchas

- The password is a fixture value (`fixtures/e2e/<case>/password.txt`), not a secret. `command.txt` in the evidence holds it, because the command line does.
- A job that fails with exit 5 leaves its work directory; the next run resumes it. That is what the journey drives. Between the separate cases it resets, because a finished job leaves `out/post`, and the next download into it exits 2.
