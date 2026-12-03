#!/usr/bin/env bash
# Journey: an obfuscated post whose PAR2 index never arrives is complete when its recovery
# volumes describe the set (feature: rename). The index's name says nothing, so the download
# cannot tell it from payload; the set its volumes describe says every file it promises is
# here. Needs dod3-obfuscated with the index's one article missing:
#   FIXTURE=dod3-obfuscated scripts/launch.sh --missing 4.1@fusenet.test
# Writes evidence/rename-lost-index/ in the run directory.
#
# usage: scripts/rename-lost-index.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin rename-lost-index

expect "this run serves FIXTURE=dod3-obfuscated" test "$FIXTURE" = dod3-obfuscated
"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-rename-lost-index.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
"$here/reset.sh" "$RUN"

index=$(awk '$2 == "post.par2" {print $1}' "$RUN/mapping.txt")
expect "the index is file 4, one article: 4.1@fusenet.test" \
  test "$(ids_of "$index")" = 4.1@fusenet.test

"$here/capture.sh" rename-lost-index -- "$FUSENET" download --json --config "$CONFIG" -o "$RUN/out" "$NZB"
d=$RUN/evidence/rename-lost-index
out=$RUN/out/post

expect "download exits 0" exit_is "$d" 0
expect "stderr is empty" test ! -s "$d/stderr.txt"
expect_path "$d/stdout.txt" "queued>downloading>verifying>completed"
expect "the one segment_missing event is the index's article" \
  jq -es '[.[] | select(.event == "segment_missing") | [.file, .segment]] == [[4, 0]]' "$d/stdout.txt"
expect "completed: nothing damaged, the index's article still listed as missing" \
  jq -es '.[-1] | .exit_code == 0 and .damaged_files == 0 and (.missing | length) == 1' "$d/stdout.txt"
expect "one warning, uncovered_segments_missing, and completed counts the index's article as uncovered" \
  jq -es '[.[] | select(.event == "warning") | .kind] == ["uncovered_segments_missing"] and .[-1].uncovered_missing_segments == 1' "$d/stdout.txt"
expect "the warning says the lost file's name gave no clue, the set's files are complete, and it was likely the PAR2 index" \
  jq -es '[.[] | select(.event == "warning") | .message] == ["1 file (1 segment) never arrived and its name gave no clue; every file the PAR2 set describes is complete, no PAR2 index arrived, and the lost file is no larger than the PAR2 files that did, so it was likely the PAR2 index"]' "$d/stdout.txt"
expect "the output holds exactly the files the fixture lists, byte-identical, under their real names" tree_equals_expected "$out"
"$here/reset.sh" "$RUN"
finish
