#!/usr/bin/env bash
# FIXTURE=archives scripts/launch.sh
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin archives
expect "the post is the encrypted 7z and ZIP fixture" test "$FIXTURE" = archives
"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-archives.txt" 2>&1
expect "doctor passes" test $? -eq 0
"$here/reset.sh" "$RUN"
out=$RUN/out/post
download() {
  local label=$1
  shift
  "$here/capture.sh" "$label" -- "$FUSENET" download --json --unpack-archives --config "$CONFIG" -o "$RUN/out" "$@" "$NZB"
}
download archives-locked
expect "missing password exits 5" exit_is "$RUN/evidence/archives-locked" 5
expect "nothing published" test ! -e "$out"
stats_idle
before=$(counter bodies "$RUN/stats")
download archives --password "$(cat "$RUN/password.txt")"
d=$RUN/evidence/archives
expect "the retry succeeds" exit_is "$d" 0
expect_path "$d/stdout.txt" "queued>downloading>verifying>extracting>completed"
expect "the output matches the original movie and subtitles" tree_equals_expected "$out"
expect "four files extracted, including the ZIP" jq -es '.[-1] | .extracted_files == 4 and .left_packed == []' "$d/stdout.txt"
stats_idle
expect "the retry fetched no articles" test "$before" = "$(counter bodies "$RUN/stats")"
expect "the work directory is empty" test -z "$(ls -A "$RUN/work")"
finish
