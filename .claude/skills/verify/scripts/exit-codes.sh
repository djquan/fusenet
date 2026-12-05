#!/usr/bin/env bash
# Journey: --json failure events and exit codes (feature: json-and-exit-codes).
# Needs a run launched with:  scripts/launch.sh --missing 0.2@fusenet.test
# The post has no PAR2 data, so the missing article cannot be repaired.
# Writes evidence/exit-<case>/ and evidence/json-and-exit-codes/result.txt in the run directory.
#
# usage: scripts/exit-codes.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin json-and-exit-codes

sed "s/$USER_PASSWORD/wrong-password/" "$CONFIG" > "$RUN/wrong-password.toml"
sed 's/^port = .*/port = 1/' "$CONFIG" > "$RUN/dead-port.toml"
chmod 600 "$RUN/wrong-password.toml" "$RUN/dead-port.toml"

# case <label> <expected exit> <expected failed.error or -> <fusenet args...>
case_() {
  local label=$1 want=$2 error=$3
  shift 3
  "$here/reset.sh" "$RUN"
  "$here/capture.sh" "exit-$label" -- "$FUSENET" "$@" > /dev/null
  local d=$RUN/evidence/exit-$label
  expect "$label: exit code is $want" exit_is "$d" "$want"
  if [ "$error" != - ]; then
    expect "$label: last event is failed with error=$error and the same exit_code" \
      jq -es --arg e "$error" --argjson c "$want" '.[-1] | .event == "failed" and .error == $e and .exit_code == $c' "$d/stdout.txt"
  fi
}

d=$RUN/evidence
case_ missing-article 4 incomplete download --json --config "$CONFIG" -o "$RUN/out" "$NZB"
expect "missing-article: a segment_missing event says article_not_found" \
  jq -es 'any(.[]; .event == "segment_missing" and .reason == "article_not_found")' "$d/exit-missing-article/stdout.txt"
expect_path "$d/exit-missing-article/stdout.txt" "queued>downloading>verifying>failed" missing-article
expect "missing-article: the message says 1 of 6 segments is missing, that no PAR2 data covers the loss, and where the partial files are" \
  jq -es '.[-1].message | test("^1 of 6 segments is missing and no PAR2 data covers the loss, so it cannot be repaired; the partial files are in ")' "$d/exit-missing-article/stdout.txt"
expect "missing-article: the hint says a rerun asks the servers for the missing articles again" \
  jq -es '.[-1].hint | test("a rerun asks the servers for the missing articles again")' "$d/exit-missing-article/stdout.txt"
expect "missing-article: partial files stay in the work directory, none in out/" \
  sh -c "[ -n \"\$(ls '$RUN'/work/*/files 2>/dev/null)\" ] && [ ! -e '$RUN/out/post' ]"

case_ missing-article-no-unpack 4 incomplete download --json --no-unpack --config "$CONFIG" -o "$RUN/out" "$NZB"
expect "missing-article-no-unpack: partial files stay in the work directory, none in out/" \
  sh -c "[ -n \"\$(ls '$RUN'/work/*/files 2>/dev/null)\" ] && [ ! -e '$RUN/out/post' ]"

case_ missing-article-download-only 4 - download --json --download-only --config "$CONFIG" -o "$RUN/out" "$NZB"
o=$d/exit-missing-article-download-only/stdout.txt
expect "missing-article-download-only: the job completes, with exit_code 4 and a message that --download-only does not repair" \
  jq -es '.[-1] | .event == "completed" and .exit_code == 4 and (.message | test("--download-only does not repair"))' "$o"
expect_path "$o" "queued>downloading>completed" missing-article-download-only
expect "missing-article-download-only: the one missing segment is listed" \
  jq -es '.[-1].missing | length == 1 and .[0].reason == "article_not_found"' "$o"
expect "missing-article-download-only: the damaged files are published to out/post, three of them" \
  test "$(ls "$RUN/out/post" | wc -l | tr -d ' ')" = 3

"$here/reset.sh" "$RUN"
"$here/capture.sh" exit-missing-article-text -- "$FUSENET" download --config "$CONFIG" -o "$RUN/out" "$NZB" > /dev/null
t=$d/exit-missing-article-text
expect "missing-article-text: exit code is 4" exit_is "$t" 4
expect "missing-article-text: stderr says fusenet: 1 of 6 segments is missing and no PAR2 data covers the loss" \
  grep -q '^fusenet: 1 of 6 segments is missing and no PAR2 data covers the loss, so it cannot be repaired; the partial files are in ' "$t/stderr.txt"
expect "missing-article-text: the next stderr line is the hint" \
  grep -q '^  the files that did arrive are kept in the work directory; a rerun asks the servers for the missing articles again, and another server in the config may have them$' "$t/stderr.txt"
expect "missing-article-text: stdout is empty" test ! -s "$t/stdout.txt"

case_ wrong-password 3 server_failure download --json --config "$RUN/wrong-password.toml" -o "$RUN/out" "$NZB"
expect "wrong-password: a server_unavailable event names the 481" \
  jq -es 'any(.[]; .event == "server_unavailable" and (.reason | test("481")))' "$d/exit-wrong-password/stdout.txt"

case_ dead-port 3 server_failure download --json --config "$RUN/dead-port.toml" -o "$RUN/out" "$NZB"
case_ missing-nzb 2 usage download --json --config "$CONFIG" -o "$RUN/out" "$RUN/does-not-exist.nzb"
case_ bad-rate 2 usage download --json --config "$CONFIG" --rate fast -o "$RUN/out" "$NZB"
case_ no-arguments 2 - download
case_ inspect-missing-nzb 2 - inspect "$RUN/does-not-exist.nzb"

# A post that claims more bytes than this disk has free is refused at submit: nothing is
# fetched. Segments list 32 MiB, the largest size an NZB may give one before fusenet estimates it.
free_kib=$(df -Pk "$RUN" | awk 'NR == 2 { print $4 }')
awk -v free_kib="$free_kib" 'BEGIN {
  size = 33554432
  segments = int((free_kib * 1024 + 1073741824) / size) + 1
  print "<?xml version=\"1.0\"?>"
  print "<nzb xmlns=\"http://www.newzbin.com/DTD/2003/nzb\">"
  print "<file poster=\"p\" date=\"1\" subject=\"&quot;big.bin&quot; yEnc (1/1)\">"
  print "<groups><group>alt.binaries.test</group></groups><segments>"
  for (n = 1; n <= segments; n++) printf "<segment bytes=\"%d\" number=\"%d\">%d@larger-than-the-disk</segment>\n", size, n, n
  print "</segments></file></nzb>"
}' > "$RUN/huge.nzb"
stats_idle
connections_before=$(counter connections_opened)
bodies_before=$(counter bodies)
case_ disk-full 7 disk_full download --json --config "$CONFIG" -o "$RUN/out" "$RUN/huge.nzb"
stats_idle
f=$d/exit-disk-full/stdout.txt
expect "disk-full: the only event is failed, so no job event came before the refusal" \
  jq -es 'length == 1 and .[0].event == "failed"' "$f"
expect "disk-full: the message names the work directory and the sizes" \
  jq -es --arg w "$RUN/work" '.[-1].message | startswith("not enough free space on the disk that holds " + $w + ": the job needs ") and test("[0-9.]+ [A-Za-z]+ and [0-9.]+ [A-Za-z]+ is free$")' "$f"
expect "disk-full: the hint says to free space, move work_dir or pass another --output" \
  jq -es '.[-1].hint | test("free some space") and test("work_dir") and test("--output")' "$f"
expect "disk-full: the server saw no connection and no BODY request" \
  test "$(( $(counter connections_opened) - connections_before ))" = 0 -a "$(( $(counter bodies) - bodies_before ))" = 0
expect "disk-full: nothing in out/ and no job directory in work/" \
  sh -c "[ ! -e '$RUN/out/post' ] && [ -z \"\$(ls '$RUN/work' 2>/dev/null)\" ]"
"$here/reset.sh" "$RUN"
"$here/capture.sh" exit-disk-full-text -- "$FUSENET" download --config "$CONFIG" -o "$RUN/out" "$RUN/huge.nzb" > /dev/null
t=$d/exit-disk-full-text
expect "disk-full-text: exit code is 7" exit_is "$t" 7
expect "disk-full-text: stderr says fusenet: not enough free space, then the hint on the next line" \
  sh -c "[ \"\$(wc -l < '$t/stderr.txt' | tr -d ' ')\" = 2 ] && head -1 '$t/stderr.txt' | grep -q '^fusenet: not enough free space on the disk that holds ' && tail -1 '$t/stderr.txt' | grep -q '^  free some space, '"
expect "disk-full-text: stdout is empty" test ! -s "$t/stdout.txt"

"$here/reset.sh" "$RUN"
"$here/capture.sh" exit-first-failure -- "$FUSENET" download --json --config "$CONFIG" -o "$RUN/out" "$NZB" > /dev/null
"$here/capture.sh" exit-rerun -- "$FUSENET" download --json --config "$CONFIG" -o "$RUN/out" "$NZB" > /dev/null
expect_path "$d/exit-rerun/stdout.txt" "queued>downloading>verifying>failed" rerun
expect "rerun after a failure resumes, and the same article is still missing: exit 4, incomplete" \
  jq -es '.[-1] | .error == "incomplete" and .exit_code == 4' "$d/exit-rerun/stdout.txt"
expect "rerun after a failure reports resumed with the five segments that were written" \
  jq -es 'any(.[]; .event == "resumed" and .segments == 5)' "$d/exit-rerun/stdout.txt"
"$here/reset.sh" "$RUN"
finish
