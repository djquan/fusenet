#!/usr/bin/env bash
# Journey: a primary that lacks articles is covered by the backup (feature: failover).
# Needs a run with a backup, and a primary that answers 430 for two articles:
#   PAYLOAD="a.bin:300000 b.bin:150000" scripts/launch.sh --backup \
#     --missing 0.2@fusenet.test --missing 1.1@fusenet.test
# Writes evidence/failover/ in the run directory.
#
# usage: scripts/failover.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin failover
"$here/reset.sh" "$RUN"

d=$RUN/evidence/failover
"$here/capture.sh" failover -- "$FUSENET" download --json --config "$CONFIG" -o "$RUN/out" "$NZB" > /dev/null
stats_idle "$RUN/stats" "$RUN/backup-stats"
cp "$RUN/stats" "$d/primary-stats.txt"
cp "$RUN/backup-stats" "$d/backup-stats.txt"
segments=$(grep -c '<segment ' "$NZB")
asked() { sed -n "s/^body $2=//p" "$1"; }

expect "exit code is 0" exit_is "$d" 0
expect "the output is byte-identical to what the server was given" \
  sh -c "cd '$RUN/out/post' && shasum -a 256 -c '$RUN/expected.sha256'"
expect "no segment is reported missing, so nothing needed repair" \
  jq -es 'all(.[]; .event != "segment_missing") and (.[-1] | .missing == [] and .damaged_files == 0 and .repair == null)' "$d/stdout.txt"
expect_path "$d/stdout.txt" "queued>downloading>verifying>completed"
expect "the primary was asked for all $segments articles, once each" \
  sh -c "[ \"\$(grep -c '^body ' '$d/primary-stats.txt')\" = $segments ] && ! grep '^body ' '$d/primary-stats.txt' | grep -qv '=1\$'"
expect "the backup was asked for exactly the two articles the primary lacks" \
  sh -c "[ \"\$(grep -c '^body ' '$d/backup-stats.txt')\" = 2 ] && [ \"\$(sed -n 's/^bodies=//p' '$d/backup-stats.txt')\" = 2 ]"
expect "0.2@fusenet.test and 1.1@fusenet.test came from the backup" \
  sh -c "[ \"\$(grep -c '^body \(0.2\|1.1\)@fusenet.test=1\$' '$d/backup-stats.txt')\" = 2 ]"
expect "the report says the first server lacked two and the second delivered two" \
  jq -es '.[-1] | .servers[0].articles_missing == 2 and .servers[1].articles_fetched == 2' "$d/stdout.txt"
expect "only the two gaps are credited to the backup as rescues" \
  jq -es '.[-1].servers | .[0].is_backup == false and .[0].segments_rescued == 0 and
    .[1].is_backup == true and .[1].segments_supplied == 2 and .[1].segments_rescued == 2' "$d/stdout.txt"
"$here/reset.sh" "$RUN"
finish
