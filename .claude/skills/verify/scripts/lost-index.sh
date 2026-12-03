#!/usr/bin/env bash
# Journey: a post whose PAR2 index never arrives, and whose subjects promise three more articles
# per file than the NZB lists, still downloads and unpacks (feature: repair). Needs the
# dod4-stored-multivolume post with the index's one article missing:
#   FIXTURE=dod4-stored-multivolume scripts/launch.sh --missing 0.1@fusenet.test
# Writes evidence/lost-index-inspect/ and evidence/lost-index/ in the run directory.
#
# usage: scripts/lost-index.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin lost-index

expect "this run serves FIXTURE=dod4-stored-multivolume" test "$FIXTURE" = dod4-stored-multivolume
"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-lost-index.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
"$here/reset.sh" "$RUN"

index=$(ids_of archive.par2)
expect "the index is one article, $index" test "$(articles_of archive.par2)" = 1
overstated=$RUN/overstated.nzb
perl -pe 's/ yEnc \(1\/(\d+)\)/" yEnc (1\/" . ($1 + 3) . ")"/e' "$NZB" > "$overstated"
files=$(grep -c '<file ' "$overstated")
expect "every one of the $files subjects of the NZB was raised" \
  test "$(grep -c ' yEnc (1/' "$overstated")" = "$files"

"$here/capture.sh" lost-index-inspect -- "$FUSENET" inspect "$overstated"
i=$RUN/evidence/lost-index-inspect
expect "inspect exits 0" exit_is "$i" 0
expect "inspect counts the $((files * 3)) segment numbers the subjects add as unlisted, not missing" \
  grep -qx "  unlisted segments: $((files * 3))" "$i/stdout.txt"

"$here/capture.sh" lost-index -- "$FUSENET" download --json --config "$CONFIG" -o "$RUN/out" "$overstated"
sleep 0.5
d=$RUN/evidence/lost-index
cp "$RUN/stats" "$d/server-stats.txt"
out=$RUN/out/overstated

expect "download exits 0" exit_is "$d" 0
expect "stderr is empty" test ! -s "$d/stderr.txt"
expect "last event is completed with exit_code 0" \
  jq -es '.[-1] | .event == "completed" and .exit_code == 0' "$d/stdout.txt"
expect "the one segment_missing event is the index's article" \
  jq -es '[.[] | select(.event == "segment_missing") | [.file, .segment, .reason]] == [[0, 0, "article_not_found"]]' "$d/stdout.txt"
expect "completed counts as unlisted only the 3 the absent index's subject added" \
  jq -es '.[-1] | .unlisted_segments == 3 and (.missing | length) == 1' "$d/stdout.txt"
expect "the output holds exactly the unpacked files, byte-identical to what was posted" tree_equals_expected "$out"
expect "the server was asked for the index's article once: $index" \
  grep -qxF "body $index=1" "$d/server-stats.txt"
"$here/reset.sh" "$RUN"
finish
