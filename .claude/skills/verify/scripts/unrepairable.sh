#!/usr/bin/env bash
# Journey: a post that cannot be repaired fails as soon as that is known, says how many
# recovery blocks it needed, and does not download the rest (feature: unrepairable, DoD 6).
# Needs the dod2-repair post with all 15 articles of alpha.bin missing (19 slices lost, 15
# recovery blocks on offer), a long file after the damaged ones that the early stop can leave
# unfetched, and a slow server so that the job cannot race through it:
#   FIXTURE=dod2-repair PAYLOAD="tail.bin:800000" scripts/launch.sh --slow 2000000 \
#     --missing 0.1@fusenet.test ... --missing 0.15@fusenet.test
# Writes evidence/unrepairable/ and evidence/unrepairable-text/ in the run directory.
#
# usage: scripts/unrepairable.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin unrepairable

expect "this run serves FIXTURE=dod2-repair" test "$FIXTURE" = dod2-repair
tail_articles=$(articles_of tail.bin 2> /dev/null)
expect "the post has a tail.bin of at least 40 articles that the job can leave unfetched ($tail_articles)" \
  test "$tail_articles" -ge 40
"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-unrepairable.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
"$here/reset.sh" "$RUN"

"$here/capture.sh" unrepairable -- "$FUSENET" download --json --config "$CONFIG" -o "$RUN/out" "$NZB"
stats_idle
d=$RUN/evidence/unrepairable
cp "$RUN/stats" "$d/server-stats.txt"
stats=$d/server-stats.txt
segments=$(grep -c '<segment ' "$NZB")
lost=$(articles_of alpha.bin)

expect "download exits 4" exit_is "$d" 4
expect "stderr is empty" test ! -s "$d/stderr.txt"
expect "last event is failed, error unrepairable, exit_code 4, and no completed event" \
  jq -es '(.[-1] | .event == "failed" and .error == "unrepairable" and .exit_code == 4) and all(.[]; .event != "completed")' "$d/stdout.txt"
expect "the message is exactly: repair needs 19 recovery blocks and the post offers 15" \
  jq -es '.[-1].message == "repair needs 19 recovery blocks and the post offers 15"' "$d/stdout.txt"
expect "the hint says the files that did arrive are in the work directory" \
  jq -es '.[-1].hint | test("work directory")' "$d/stdout.txt"
expect "the client reported all $lost articles of alpha.bin missing, and no other" \
  jq -es --argjson n "$lost" '[.[] | select(.event == "segment_missing")] | length == $n and all(.[]; .file == 0 and .reason == "article_not_found")' "$d/stdout.txt"
expect_path "$d/stdout.txt" "queued>downloading>failed"
expect "no repair was planned and none was started" \
  jq -es 'all(.[]; .event != "repair_planned" and (.event != "state" or (.to != "repairing" and .to != "extracting")))' "$d/stdout.txt"

expect "the server was asked for $(counter bodies "$stats") of the post's $segments articles, fewer than half" \
  test "$(( $(counter bodies "$stats") * 2 ))" -lt "$segments"
expect "tail.bin was fetched for fewer than a quarter of its $tail_articles articles ($(fetched_of tail.bin "$stats"))" \
  test "$(( $(fetched_of tail.bin "$stats") * 4 ))" -lt "$tail_articles"
for volume in $(ls "$RUN/payload" | grep '\.vol'); do
  expect "$volume was not asked for: no volume helps a repair that cannot work" test "$(asked_of "$volume" "$stats")" = 0
done
expect "nothing was published to the output directory" test ! -e "$RUN/out/post"
expect "the files that did arrive stay in the work directory" \
  sh -c "[ -n \"\$(ls '$RUN'/work/*/files 2> /dev/null)\" ]"

"$here/capture.sh" unrepairable-text -- "$FUSENET" download --config "$CONFIG" -o "$RUN/out" "$NZB"
t=$RUN/evidence/unrepairable-text
expect "text mode: the same command exits 4" exit_is "$t" 4
expect "text mode: stderr has the line fusenet: repair needs 19 recovery blocks and the post offers 15" \
  grep -qx 'fusenet: repair needs 19 recovery blocks and the post offers 15' "$t/stderr.txt"
expect "text mode: stdout is empty" test ! -s "$t/stdout.txt"
"$here/reset.sh" "$RUN"
finish
