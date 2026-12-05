# Serve: archive passwords

A job added through `fusenet serve` keeps every password it was given, in order, and the engine tries them in that order on an encrypted archive. This is part of milestone M5 of `docs/web-server/plan.md`; the README of `crates/fusenet-server` ("The add path", Names) says where each comes from. For `fusenet download` and the NZB's own `password` meta see [password](./password.md).

## Sub-features

- `spw-forms` every form of a password unpacks the post (`dod5-password-data`: encrypted data, `dod5-password-headers`: encrypted headers): the `password=` parameter; `{{pw}}`, `name / pw` and `name password=pw` in `nzbname`; and `{{pw}}` in the upload's file name. The job's name and its folder never hold the password.
- `spw-list` the list is the `password=` parameter first and then the password the name carried, each once, none empty: a wrong parameter and the right password in the name unpack, and so do the right parameter and a wrong one in the name. The row's `passwords` column is that list as JSON.
- `spw-none` a job none of whose passwords is right ends `Failed` with a message that says the password is wrong, and unpacks nothing.
- `spw-link` a link whose file name carries `{{pw}}` (in its path, or in a `Content-Disposition` header) gives the job that password once its NZB arrives, after the ones it was added with.

## Driving it with scripts/serve-passwords.sh

Preconditions: `FIXTURE=dod5-password-data .claude/skills/verify/scripts/launch.sh --serve --serve-news` (and again with `FIXTURE=dod5-password-headers`), then `scripts/doctor.sh` is all `ok`. The case's `password.txt` is copied to `$RUN/`.

- **`serve-passwords.sh`.** Adds the post as seven uploads (one for each form, and the two orders of the list) and one that has no right password, waits for each, and checks the history name, the folder byte for byte against `expected.sha256`, the `passwords` column of the two list jobs, and that no job name or folder holds the password; then a link to a file named `Pw.Link{{pw}}.nzb` on a link server (`python3 -I -m http.server`). Evidence: `$RUN/evidence/serve-passwords-*/`.

## Gotchas

- The password of the fixtures, `fusenet-test-pw`, is in `$RUN/password.txt` and in the journey's output; it is a test value.
