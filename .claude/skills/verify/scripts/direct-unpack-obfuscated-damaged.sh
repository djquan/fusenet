#!/usr/bin/env bash
# Journey: in an obfuscated post, a volume loses an article. Nothing unpacked early is used: PAR2
# repairs the volume and the set is unpacked after the download, with the right files in the end
# (feature: direct-unpack). Needs a slow server and one article of the third volume missing; the
# files are numbered in the order of their random names, and archive.part3.rar is the third:
#   FIXTURE=dod3-obfuscated-rar scripts/launch.sh --slow 40000 --missing 2.3@fusenet.test
# Writes evidence/direct-unpack-obfuscated-damaged/.
#
# usage: scripts/direct-unpack-obfuscated-damaged.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin direct-unpack-obfuscated-damaged

expect "this run serves dod3-obfuscated-rar (it serves '$FIXTURE')" test "$FIXTURE" = dod3-obfuscated-rar
"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-direct-unpack-obfuscated-damaged.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0

none=$(empty_path)
out=$RUN/out/post
expected_count=$(wc -l < "$RUN/expected.sha256" | tr -d ' ')
third=$(awk '$2 == "archive.part3.rar" {print $1}' "$RUN/mapping.txt")
expect "the file the launch flag damages, number 2, is archive.part3.rar" \
  test "$(ls "$RUN/payload" | LC_ALL=C sort | sed -n 3p)" = "$third"

"$here/reset.sh" "$RUN"
"$here/capture.sh" direct-unpack-obfuscated-damaged -- /usr/bin/env PATH="$none" "$FUSENET" download --json --config "$CONFIG" -o "$RUN/out" "$NZB"
d=$RUN/evidence/direct-unpack-obfuscated-damaged
expect "download exits 0" exit_is "$d" 0
expect "the output holds exactly the files the fixture lists, byte-identical" tree_equals_expected "$out"
expect "the lost article, the third of the third file, was reported" \
  jq -es 'any(.[]; .event == "segment_missing" and .file == 2 and .segment == 2)' "$d/stdout.txt"
expect "completed: one file did not verify, repair rebuilt it, the files were unpacked after the download" \
  jq -es --argjson n "$expected_count" '.[-1] | .extracted_files == $n and .direct_unpack == false and .damaged_files == 1 and .repair != null' "$d/stdout.txt"
expect "nothing early is used: whatever began was discarded" \
  jq -es '
    ([.[] | select(.event == "direct_unpack_started")] | length) as $began
    | ([.[] | select(.event == "direct_unpack_discarded")] | length) as $dropped
    | $began == $dropped' "$d/stdout.txt"
expect "the work directory is gone" sh -c "[ -z \"\$(ls -A '$RUN/work')\" ]"

"$here/reset.sh" "$RUN"
finish
