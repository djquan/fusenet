# Pass 7z and zip archives through

With `--unpack-archives` or `[downloads] unpack_archives = true`, the Linux build uses the system 7-Zip decoder for ZIP, 7z, encrypted single-volume RAR 4 and archives inside archives. Run `FIXTURE=archives scripts/launch.sh`, then `scripts/archives.sh` to check password failure, a retry without new BODY requests and the exact bytes of the unpacked movie and subtitles.

By default, `fusenet` leaves 7z and ZIP files packed. A post that holds one downloads, verifies and repairs as usual, the archive goes into the output byte for byte, a warning says so, and the job exits 0. A post that holds a RAR set as well unpacks the RAR and passes the 7z or zip through. A password-protected 7z or zip is passed through too, because fusenet never opens it. A zip is told by its `.zip` name as well as its signature, so an `.epub` or `.jar` is an ordinary file and draws no warning.

## Sub-features

- `pass-bytes` the output holds every file the server was given, byte-identical, the archives included, with exit 0 and the states `queued>downloading>verifying>completed`.
- `pass-warning` one `warning` event per archive, of kind `archive_left_packed`, whose message is `<name> is a <7z|zip> archive; it stays packed by default. Use --unpack-archives to extract it`.
- `pass-completed` `completed` has `left_packed`, a list of `{name, format}` with `format` `7z` or `zip`, and `extracted_files` is 0.
- `pass-text` without `--json` stderr has one `warning: ...` line per archive, and stdout has a `Left <name> packed: use --unpack-archives to extract <format> archives` line for each.
- `pass-no-unpack` with `--no-unpack` or `--download-only` the output is the same, there is no warning, and `left_packed` is empty: the user asked for the archives as they are.

Exit 6 is for a RAR feature fusenet cannot unpack, such as a symbolic link in the archive, and it no longer covers 7z or zip.

## How to get to it (user POV)

- Run `fusenet download post.nzb` on a post with a 7z or zip in it, and read stderr.

## Driving it with scripts/passthrough.sh

Preconditions:

- `PAYLOAD="post.7z:300000 post.zip:150000 locked.7z:60000 locked.zip:60000 c.bin:12345" .claude/skills/verify/scripts/launch.sh`. For a payload name that ends in `.7z` or `.zip`, `launch.sh` makes a real stored archive with `7z` or `zip` from that many random bytes; `locked.*` are protected with the password `fusenet-test-pw`. Both tools must be on `PATH`.
- `scripts/doctor.sh` is all `ok`.

- **Whole journey.** `.claude/skills/verify/scripts/passthrough.sh`. It runs the same post with `--json`, in text, with `--no-unpack` and with `--download-only`, and asserts every item above. It ends with `RESULT: pass`. Evidence: `$RUN/evidence/passthrough/`, `passthrough-text/`, `passthrough-no-unpack/`, `passthrough-download-only/`.

## Gotchas

- The mixed case (a RAR set and a zip) is not driven here: `launch.sh` serves either a fixture or random payload files. `crates/fusenet-cli/tests/passthrough.rs` drives it.
- The archives are not verified by PAR2 here, because the post has no PAR2 data. The job still checks every article's CRC.
