#!/usr/bin/env bash
# Journey: a clean post downloads byte-identical (feature: download-clean, DoD 1).
# Needs a launched run (plain or --tls). Writes evidence/download-clean/ in the run directory.
#
# usage: scripts/clean-download.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin download-clean

"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-download-clean.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0

counter() { sed -n "s/^$1=//p" "$RUN/stats"; }
sleep 0.3
bodies_before=$(counter bodies)
auth_before=$(counter auth_successes)
"$here/capture.sh" download-clean-inspect -- "$FUSENET" inspect "$NZB"
"$here/capture.sh" download-clean -- "$FUSENET" download --json --config "$CONFIG" -o "$RUN/out" "$NZB"
sleep 0.5

d=$RUN/evidence/download-clean
i=$RUN/evidence/download-clean-inspect
segments=$(grep -c '<segment ' "$NZB")
out=$RUN/out/post

expect "inspect exits 0 and reports no missing segments" \
  sh -c "[ \"\$(cat '$i/exit-code.txt')\" = 0 ] && grep -q 'missing segments: 0' '$i/stdout.txt'"
expect "download exits 0" test "$(cat "$d/exit-code.txt")" = 0
expect "stderr is empty" test ! -s "$d/stderr.txt"
expect "every stdout line is JSON" jq -e . "$d/stdout.txt"
expect "first event is job, last is completed with exit_code 0" \
  jq -es '.[0].event == "job" and (.[-1] | .event == "completed" and .exit_code == 0)' "$d/stdout.txt"
expect "state changes are queued>downloading>completed" \
  jq -es '[.[] | select(.event == "state") | .from + ">" + .to] == ["queued>downloading", "downloading>completed"]' "$d/stdout.txt"
expect "no segment_missing event and an empty missing list" \
  jq -es 'all(.[]; .event != "segment_missing") and (.[-1].missing == [])' "$d/stdout.txt"
expect "the only warning is post_processing_unavailable (unpacking lands in M9)" \
  jq -es '[.[] | select(.event == "warning") | .kind] | all(. == "post_processing_unavailable")' "$d/stdout.txt"
expect "output holds exactly the served files" \
  sh -c "[ \"\$(ls '$out' | sort)\" = \"\$(awk '{print \$2}' '$RUN/expected.sha256' | sort)\" ]"
expect "every output file has the sha256 of the file that was served" \
  sh -c "cd '$out' && shasum -a 256 -c '$RUN/expected.sha256'"
expect "the completed event reports the sizes on disk" \
  sh -c "cd '$out' && for f in *; do echo \"\$f \$(wc -c < \"\$f\" | tr -d ' ')\"; done | sort > '$d/disk-sizes.txt' && jq -rs '.[-1].files[] | .name + \" \" + (.bytes|tostring)' '$d/stdout.txt' | sort | diff - '$d/disk-sizes.txt'"
expect "the client says it fetched $segments articles from server 0" \
  jq -es --argjson n "$segments" '.[-1].servers[0].articles_fetched == $n and .[-1].servers[0].articles_missing == 0' "$d/stdout.txt"
expect "the server counted $segments new BODY requests (stats file, since before the download)" \
  test "$(( $(counter bodies) - bodies_before ))" = "$segments"
expect "the server authenticated at least one new connection" \
  test "$(counter auth_successes)" -gt "$auth_before"
cp "$RUN/stats" "$d/server-stats.txt"
finish
