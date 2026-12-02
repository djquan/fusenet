#!/usr/bin/env bash
# Journey: articles the server lacks are rebuilt from PAR2, and only the recovery volume that
# the repair needs is fetched (feature: repair, DoD 2). Needs the dod2-repair post with two
# articles the server answers 430 for, which damage four 8000-byte slices:
#   FIXTURE=dod2-repair scripts/launch.sh --missing 0.3@fusenet.test --missing 1.2@fusenet.test
# Writes evidence/repair/ and evidence/repair-text/ in the run directory.
#
# usage: scripts/repair.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin repair

expect "this run serves FIXTURE=dod2-repair" test "$FIXTURE" = dod2-repair
"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-repair.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
"$here/reset.sh" "$RUN"

"$here/capture.sh" repair -- "$FUSENET" download --json --config "$CONFIG" -o "$RUN/out" "$NZB"
sleep 0.5
d=$RUN/evidence/repair
cp "$RUN/stats" "$d/server-stats.txt"
stats=$d/server-stats.txt
out=$RUN/out/post
lost_alpha=$(ids_of alpha.bin | sed -n 3p)
lost_beta=$(ids_of beta.bin | sed -n 2p)

expect "download exits 0" exit_is "$d" 0
expect "stderr is empty" test ! -s "$d/stderr.txt"
expect "every stdout line is JSON" jq -e . "$d/stdout.txt"
expect "first event is job, last is completed with exit_code 0" \
  jq -es '.[0].event == "job" and (.[-1] | .event == "completed" and .exit_code == 0)' "$d/stdout.txt"
expect_path "$d/stdout.txt" "queued>downloading>verifying>downloading>verifying>repairing>completed"
expect "exactly two segment_missing events: alpha.bin segment 2 and beta.bin segment 1, both article_not_found" \
  jq -es '[.[] | select(.event == "segment_missing") | [.file, .segment, .reason]] == [[0, 2, "article_not_found"], [1, 1, "article_not_found"]]' "$d/stdout.txt"
expect "one repair_planned event: 4 blocks needed, 15 on offer" \
  jq -es '[.[] | select(.event == "repair_planned") | [.blocks_needed, .blocks_available]] == [[4, 15]]' "$d/stdout.txt"
expect "the job entered the repairing state" \
  jq -es 'any(.[]; .event == "state" and .to == "repairing")' "$d/stdout.txt"
expect "completed reports 2 damaged files and 4 slices rebuilt" \
  jq -es '.[-1] | .damaged_files == 2 and .repair.slices_rebuilt == 4 and (.missing | length) == 2' "$d/stdout.txt"
expect "completed says the PAR2 index and the one volume that was fetched were removed" \
  jq -es '[.[-1].removed[].name] | sort == ["post.par2", "post.vol03+4.par2"]' "$d/stdout.txt"
expect "completed says the other three volumes (1, 2 and 8 blocks) stayed on the server" \
  jq -es '[.[-1].skipped[] | [.name, .recovery_blocks]] | sort == [["post.vol00+1.par2", 1], ["post.vol01+2.par2", 2], ["post.vol07+8.par2", 8]]' "$d/stdout.txt"
expect "the output holds exactly the three files, byte-identical to what was posted" tree_equals_expected "$out"
expect "no PAR2 file is in the output" sh -c "! find '$out' -name '*.par2' | grep -q ."
expect "the work directory is gone" sh -c "[ -z \"\$(ls -A '$RUN/work')\" ]"

needed=post.vol03+4.par2
expect "$needed, the volume with the 4 blocks that are short, was asked for: all $(articles_of $needed) of its articles" \
  test "$(asked_of $needed "$stats")" = "$(articles_of $needed)"
expect "and each of its articles once" test "$(fetched_of $needed "$stats")" = "$(articles_of $needed)"
for volume in post.vol00+1.par2 post.vol01+2.par2 post.vol07+8.par2; do
  expect "$volume was never asked for: none of its $(articles_of "$volume") articles has a body line" \
    test "$(asked_of "$volume" "$stats")" = 0
done
expect "the index post.par2 was asked for once" test "$(fetched_of post.par2 "$stats")" = 1
expect "the server was asked for the two articles it lacks once each: $lost_alpha and $lost_beta" \
  sh -c "grep -qxF 'body $lost_alpha=1' '$stats' && grep -qxF 'body $lost_beta=1' '$stats'"
total=$(( $(articles_of alpha.bin) + $(articles_of beta.bin) + $(articles_of gamma.txt) + $(articles_of post.par2) + $(articles_of post.vol03+4.par2) ))
expect "the server counted $total bodies: the payload, the index and the one volume, nothing else" \
  test "$(counter bodies "$stats")" = "$total"

"$here/reset.sh" "$RUN"
"$here/capture.sh" repair-text -- "$FUSENET" download --config "$CONFIG" -o "$RUN/out" "$NZB"
t=$RUN/evidence/repair-text
expect "text mode exits 0" exit_is "$t" 0
expect "text stdout: Downloaded 3 files" grep -q '^Downloaded 3 files (' "$t/stdout.txt"
expect "text stdout: 2 files did not verify and 4 slices were rebuilt" \
  grep -q '^2 files of the post did not verify; repair rebuilt 4 slices in ' "$t/stdout.txt"
expect "text stdout: three recovery volumes (11 blocks) were left on the server" \
  grep -qx 'Left 3 PAR2 recovery volumes (11 blocks) on the server; nothing needed them' "$t/stdout.txt"
expect "text stderr names the plan" grep -qx 'repair needs 4 recovery blocks; the post offers 15' "$t/stderr.txt"
expect "text stderr names the stages: fetching the recovery volume, repairing" \
  sh -c "grep -qx 'fetching the recovery volumes the repair needs' '$t/stderr.txt' && grep -qx 'repairing' '$t/stderr.txt'"
expect "text mode wrote the same bytes" tree_equals_expected "$out"
"$here/reset.sh" "$RUN"
finish
