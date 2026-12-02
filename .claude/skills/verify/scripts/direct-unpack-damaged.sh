#!/usr/bin/env bash
# Journey: a volume that lost an article makes fusenet throw away what it unpacked early, repair
# the volume from PAR2, and unpack the set after the download, with the right files in the end
# (feature: direct-unpack). Needs a slow server and one article of the third volume missing:
#   FIXTURE=dod4-stored-multivolume scripts/launch.sh --slow 40000 --missing 3.3@fusenet.test
# Writes evidence/direct-unpack-damaged/.
#
# usage: scripts/direct-unpack-damaged.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin direct-unpack-damaged

expect "this run serves dod4-stored-multivolume (it serves '$FIXTURE')" test "$FIXTURE" = dod4-stored-multivolume
"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-direct-unpack-damaged.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0

none=$(empty_path)
out=$RUN/out/post
expected_count=$(wc -l < "$RUN/expected.sha256" | tr -d ' ')

"$here/reset.sh" "$RUN"
"$here/capture.sh" direct-unpack-damaged -- /usr/bin/env PATH="$none" "$FUSENET" download --json --config "$CONFIG" -o "$RUN/out" "$NZB"
d=$RUN/evidence/direct-unpack-damaged
expect "download exits 0" exit_is "$d" 0
expect "the output holds exactly the files the fixture lists, byte-identical" tree_equals_expected "$out"
expect "the lost article, the third of archive.part3.rar, was reported" \
  jq -es 'any(.[]; .event == "segment_missing" and .file == 3 and .segment == 2)' "$d/stdout.txt"
expect "completed: one file did not verify, repair rebuilt it, the files were unpacked after the download" \
  jq -es --argjson n "$expected_count" '.[-1] | .extracted_files == $n and .direct_unpack == false and .damaged_files == 1 and .repair != null' "$d/stdout.txt"
expect "nothing early is used: either unpacking never began or it was discarded because a volume was damaged" \
  jq -es '
    ([.[] | select(.event == "direct_unpack_started")] | length) as $began
    | ([.[] | select(.event == "direct_unpack_discarded" and .reason == "damaged_volume")] | length) as $dropped
    | $began == $dropped' "$d/stdout.txt"
expect "the work directory is gone" sh -c "[ -z \"\$(ls -A '$RUN/work')\" ]"

"$here/reset.sh" "$RUN"
finish
