#!/usr/bin/env bash
# Journey: obfuscated RAR volumes of one length that each lost their first article are told
# apart by the slices they kept, so repair rebuilds only the lost slices and the archive unpacks
# (feature: rename). Their first 16 KiB no longer match the set, and their length is shared, so
# only their content says which volume each is. Needs dod3-obfuscated-rar with the first article
# of part1 (file 1) and of part2 (file 5) missing:
#   FIXTURE=dod3-obfuscated-rar scripts/launch.sh --missing 1.1@fusenet.test --missing 5.1@fusenet.test
# Writes evidence/rename-lost-heads/ in the run directory.
#
# usage: scripts/rename-lost-heads.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin rename-lost-heads

expect "this run serves FIXTURE=dod3-obfuscated-rar" test "$FIXTURE" = dod3-obfuscated-rar
"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-rename-lost-heads.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
"$here/reset.sh" "$RUN"

part1=$(awk '$2 == "archive.part1.rar" {print $1}' "$RUN/mapping.txt")
part2=$(awk '$2 == "archive.part2.rar" {print $1}' "$RUN/mapping.txt")
part3=$(awk '$2 == "archive.part3.rar" {print $1}' "$RUN/mapping.txt")
expect "part1 is file 1, and its first article is 1.1@fusenet.test" \
  test "$(ids_of "$part1" | sed -n 1p)" = 1.1@fusenet.test
expect "part2 is file 5, and its first article is 5.1@fusenet.test" \
  test "$(ids_of "$part2" | sed -n 1p)" = 5.1@fusenet.test
expect "part1, part2 and part3 are one length, so length alone cannot tell them apart" \
  sh -c "[ \$(wc -c < '$RUN/payload/$part1') = \$(wc -c < '$RUN/payload/$part2') ] && [ \$(wc -c < '$RUN/payload/$part2') = \$(wc -c < '$RUN/payload/$part3') ]"

"$here/capture.sh" rename-lost-heads -- "$FUSENET" download --json --config "$CONFIG" -o "$RUN/out" "$NZB"
d=$RUN/evidence/rename-lost-heads
out=$RUN/out/post

expect "download exits 0" exit_is "$d" 0
expect "stderr is empty" test ! -s "$d/stderr.txt"
expect_path "$d/stdout.txt" "queued>downloading>verifying>repairing>extracting>completed"
expect "the two segment_missing events are the first articles of part1 and part2" \
  jq -es '[.[] | select(.event == "segment_missing") | [.file, .segment]] == [[1, 0], [5, 0]]' "$d/stdout.txt"
expect "both damaged volumes were renamed to their real names" \
  jq -es --arg p1 "$part1" --arg p2 "$part2" '
    [.[] | select(.event == "file_renamed") | [.from, .to]] as $r
    | any($r[]; . == [$p1, "archive.part1.rar"]) and any($r[]; . == [$p2, "archive.part2.rar"])' "$d/stdout.txt"
expect "one repair_planned event: 4 blocks needed (two slices of each volume), 15 on offer" \
  jq -es '[.[] | select(.event == "repair_planned") | [.blocks_needed, .blocks_available]] == [[4, 15]]' "$d/stdout.txt"
expect "completed reports 2 damaged files, 4 slices rebuilt in 2 files, and 3 files extracted" \
  jq -es '.[-1] | .damaged_files == 2 and .repair.slices_rebuilt == 4 and .repair.files_touched == 2 and .extracted_files == 3' "$d/stdout.txt"
expect "the output holds exactly the unpacked files, byte-identical" tree_equals_expected "$out"
expect "no hex name is left in the output" sh -c "! find '$out' -type f | grep -qE '/[0-9a-f]{24}\$'"
expect "the work directory is gone" sh -c "[ -z \"\$(ls -A '$RUN/work')\" ]"
"$here/reset.sh" "$RUN"
finish
