#!/usr/bin/env bash
# Journey: a post whose PAR2 volumes are named name.vol-NN.par2, which gives no block count, and
# which names no index, is repaired from the fewest volumes (feature: repair). The NZB the server
# wrote is rewritten: post.par2 leaves it, and the volumes become post.vol-01.par2 to
# post.vol-04.par2 in order of size. Needs the dod2-repair post with article 3 of alpha.bin
# missing:
#   FIXTURE=dod2-repair scripts/launch.sh --missing 0.3@fusenet.test
# Writes evidence/uncounted-inspect/, evidence/uncounted/ and evidence/uncounted-text/ in the
# run directory.
#
# usage: scripts/uncounted.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin uncounted

expect "this run serves FIXTURE=dod2-repair" test "$FIXTURE" = dod2-repair
"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-uncounted.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
"$here/reset.sh" "$RUN"

uncounted=$RUN/uncounted.nzb
perl -0pe '
  s{ <file [^\n]*&quot;post\.par2&quot;.*?</file>\n}{}s;
  s{post\.vol00\+1\.par2}{post.vol-01.par2}g;
  s{post\.vol01\+2\.par2}{post.vol-02.par2}g;
  s{post\.vol03\+4\.par2}{post.vol-03.par2}g;
  s{post\.vol07\+8\.par2}{post.vol-04.par2}g;
' "$NZB" > "$uncounted"
expect "the rewritten NZB lists 7 files, none of them post.par2" \
  sh -c "[ \"\$(grep -c '<file ' '$uncounted')\" = 7 ] && ! grep -q '&quot;post.par2&quot;' '$uncounted'"

"$here/capture.sh" uncounted-inspect -- "$FUSENET" inspect "$uncounted"
i=$RUN/evidence/uncounted-inspect
expect "inspect exits 0" exit_is "$i" 0
expect "inspect calls each of the 4 volumes a volume of unknown blocks, and none the index" \
  sh -c "[ \"\$(grep -c 'par2-volume (blocks unknown)' '$i/stdout.txt')\" = 4 ] && ! grep -q par2-index '$i/stdout.txt'"
expect "inspect's totals say no name gives a count" \
  grep -qx "  par2 recovery blocks: unknown, in 4 volumes whose names do not say how many blocks" "$i/stdout.txt"

"$here/capture.sh" uncounted -- "$FUSENET" download --json --config "$CONFIG" -o "$RUN/out" "$uncounted"
stats_idle
d=$RUN/evidence/uncounted
cp "$RUN/stats" "$d/server-stats.txt"
out=$RUN/out/uncounted

expect "download exits 0" exit_is "$d" 0
expect "stderr is empty" test ! -s "$d/stderr.txt"
expect_path "$d/stdout.txt" \
  "queued>downloading>verifying>downloading>verifying>repairing>completed" \
  "the smallest volume came with the payload, and one more is fetched for the block repair lacks"
# The NZB lists each article's encoded size, about 3.6 percent over its bytes, so the 8-block
# volume's size allows 9: an upper bound, as the count is until the volume is read.
expect "repair needs 2 blocks; the post offers vol-01's 1 and at most 2, 4 and 9 by the others' sizes" \
  jq -es '[.[] | select(.event == "repair_planned")] == [{"event": "repair_planned", "blocks_needed": 2, "blocks_available": 16}]' "$d/stdout.txt"
expect "completed: 1 file damaged, 2 slices rebuilt" \
  jq -es '.[-1] | .damaged_files == 1 and .repair.slices_rebuilt == 2' "$d/stdout.txt"
expect "completed leaves vol-03 and vol-04 on the server, their block counts unknown" \
  jq -es '[.[-1].skipped[] | [.name, .recovery_blocks]] | sort == [["post.vol-03.par2", null], ["post.vol-04.par2", null]]' "$d/stdout.txt"
expect "the output holds exactly the posted files, byte-identical" tree_equals_expected "$out"
expect "post.par2, which the NZB does not list, was never asked for" \
  test "$(asked_of post.par2 "$d/server-stats.txt")" = 0
for volume in post.vol00+1.par2 post.vol01+2.par2; do
  expect "$volume was fetched, each of its $(articles_of "$volume") articles once" \
    test "$(fetched_of "$volume" "$d/server-stats.txt")" = "$(articles_of "$volume")"
done
for volume in post.vol03+4.par2 post.vol07+8.par2; do
  expect "$volume was never asked for" test "$(asked_of "$volume" "$d/server-stats.txt")" = 0
done

"$here/reset.sh" "$RUN"
"$here/capture.sh" uncounted-text -- "$FUSENET" download --config "$CONFIG" -o "$RUN/out" "$uncounted"
t=$RUN/evidence/uncounted-text
expect "text mode exits 0" exit_is "$t" 0
expect "text mode counts the volumes whose names give no block count beside the blocks the others give" \
  grep -qx 'Left 2 PAR2 recovery volumes (2 volumes whose names do not say how many blocks) on the server; nothing needed them' "$t/stdout.txt"
"$here/reset.sh" "$RUN"
finish
