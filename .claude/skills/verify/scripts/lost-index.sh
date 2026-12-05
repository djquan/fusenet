#!/usr/bin/env bash
# Journey: a post whose PAR2 index never arrives, that lacks one payload article too, and whose
# subjects promise three more articles per file than the NZB lists, is repaired and unpacked
# (feature: repair). The smallest recovery volume stands in for the index. Needs the
# dod4-stored-multivolume post with the index's one article and article 3 of archive.part2.rar
# missing:
#   FIXTURE=dod4-stored-multivolume scripts/launch.sh --missing 0.1@fusenet.test --missing 2.3@fusenet.test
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
hole=$(ids_of archive.part2.rar | sed -n 3p)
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
stats_idle
d=$RUN/evidence/lost-index
cp "$RUN/stats" "$d/server-stats.txt"
out=$RUN/out/overstated

expect "download exits 0" exit_is "$d" 0
expect "stderr is empty" test ! -s "$d/stderr.txt"
expect "last event is completed with exit_code 0" \
  jq -es '.[-1] | .event == "completed" and .exit_code == 0' "$d/stdout.txt"
expect "the segment_missing events are the index's article and article 3 of archive.part2.rar" \
  jq -es '[.[] | select(.event == "segment_missing") | [.file, .segment, .reason]] | sort == [[0, 0, "article_not_found"], [2, 2, "article_not_found"]]' "$d/stdout.txt"
expect_path "$d/stdout.txt" \
  "queued>downloading>verifying>downloading>verifying>downloading>verifying>repairing>extracting>completed" \
  "a volume is fetched in the index's place, then the one that holds the block repair lacks"
expect "repair needs the hole's 2 blocks, and the post offers all 15" \
  jq -es '[.[] | select(.event == "repair_planned")] == [{"event": "repair_planned", "blocks_needed": 2, "blocks_available": 15}]' "$d/stdout.txt"
expect "completed counts as unlisted only the 3 the absent index's subject added, and 2 slices rebuilt" \
  jq -es '.[-1] | .unlisted_segments == 3 and (.missing | length) == 2 and .repair.slices_rebuilt == 2' "$d/stdout.txt"
expect "completed leaves the 4- and 8-block volumes on the server" \
  jq -es '[.[-1].skipped[].name] | sort == ["archive.vol03+4.par2", "archive.vol07+8.par2"]' "$d/stdout.txt"
expect "the output holds exactly the unpacked files, byte-identical to what was posted" tree_equals_expected "$out"
expect "the server was asked for the index's article once: $index" \
  grep -qxF "body $index=1" "$d/server-stats.txt"
expect "and for the lost payload article once: $hole" \
  grep -qxF "body $hole=1" "$d/server-stats.txt"
for volume in archive.vol00+1.par2 archive.vol01+2.par2; do
  expect "$volume was fetched, each of its $(articles_of "$volume") articles once" \
    test "$(fetched_of "$volume" "$d/server-stats.txt")" = "$(articles_of "$volume")"
done
for volume in archive.vol03+4.par2 archive.vol07+8.par2; do
  expect "$volume was never asked for" test "$(asked_of "$volume" "$d/server-stats.txt")" = 0
done
"$here/reset.sh" "$RUN"
finish
