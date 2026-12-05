#!/usr/bin/env bash
# Journey: a clean post of plain files, with no PAR2 data, downloads byte-identical in the
# default mode (feature: download-clean, DoD 1). Needs a launched run (plain or --tls) with
# the default payload. Writes evidence/download-clean/ and evidence/download-text/ in the run
# directory.
#
# usage: scripts/clean-download.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin download-clean

"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-download-clean.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
"$here/reset.sh" "$RUN"

stats_idle
bodies_before=$(counter bodies)
auth_before=$(counter auth_successes)
"$here/capture.sh" download-clean-inspect -- "$FUSENET" inspect "$NZB"
"$here/capture.sh" download-clean -- "$FUSENET" download --json --config "$CONFIG" -o "$RUN/out" "$NZB"
stats_idle

d=$RUN/evidence/download-clean
i=$RUN/evidence/download-clean-inspect
segments=$(grep -c '<segment ' "$NZB")
out=$RUN/out/post

expect "inspect exits 0 and reports no unlisted segments" \
  sh -c "[ \"\$(cat '$i/exit-code.txt')\" = 0 ] && grep -q 'unlisted segments: 0' '$i/stdout.txt'"
expect "download exits 0" exit_is "$d" 0
expect "stderr is empty" test ! -s "$d/stderr.txt"
expect "every stdout line is JSON" jq -e . "$d/stdout.txt"
expect "first event is job, last is completed with exit_code 0" \
  jq -es '.[0].event == "job" and (.[-1] | .event == "completed" and .exit_code == 0)' "$d/stdout.txt"
expect_path "$d/stdout.txt" "queued>downloading>verifying>completed"
expect "no segment_missing event and an empty missing list" \
  jq -es 'all(.[]; .event != "segment_missing") and (.[-1].missing == [])' "$d/stdout.txt"
expect "there is no warning event" jq -es 'all(.[]; .event != "warning")' "$d/stdout.txt"
expect "nothing was damaged, repaired, extracted or removed: there is no PAR2 data and no archive" \
  jq -es '.[-1] | .damaged_files == 0 and .repair == null and .extracted_files == 0 and .removed == [] and .skipped == []' "$d/stdout.txt"
expect "output holds exactly the served files" \
  sh -c "[ \"\$(ls '$out' | sort)\" = \"\$(awk '{print \$2}' '$RUN/expected.sha256' | sort)\" ]"
expect "every output file has the sha256 of the file that was served" \
  sh -c "cd '$out' && shasum -a 256 -c '$RUN/expected.sha256'"
expect "the completed event reports the sizes on disk" \
  sh -c "cd '$out' && for f in *; do echo \"\$f \$(wc -c < \"\$f\" | tr -d ' ')\"; done | sort > '$d/disk-sizes.txt' && jq -rs '.[-1].files[] | .name + \" \" + (.bytes|tostring)' '$d/stdout.txt' | sort | diff - '$d/disk-sizes.txt'"
expect "the client says it fetched $segments articles from the first server" \
  jq -es --argjson n "$segments" '.[-1].servers[0].articles_fetched == $n and .[-1].servers[0].articles_missing == 0' "$d/stdout.txt"
expect "the server counted $segments new BODY requests (stats file, since before the download)" \
  test "$(( $(counter bodies) - bodies_before ))" = "$segments"
expect "the server authenticated at least one new connection" \
  test "$(counter auth_successes)" -gt "$auth_before"
cp "$RUN/stats" "$d/server-stats.txt"

"$here/reset.sh" "$RUN"
"$here/capture.sh" download-text -- "$FUSENET" download --config "$CONFIG" -o "$RUN/out" "$NZB"
t=$RUN/evidence/download-text
files=$(wc -l < "$RUN/expected.sha256" | tr -d ' ')
expect "text mode: exit 0" exit_is "$t" 0
expect "text mode: stdout is exactly one line" test "$(lines_of "$t/stdout.txt")" = 1
expect "text mode: that line is 'Downloaded $files files (...) in ... to $out'" \
  grep -q "^Downloaded $files files (.*) in .* to $out\$" "$t/stdout.txt"
expect "text mode: stderr is the one line 'downloaded; verifying'" test "$(cat "$t/stderr.txt")" = "downloaded; verifying"
expect "text mode: the same bytes" sh -c "cd '$out' && shasum -a 256 -c '$RUN/expected.sha256'"
finish
