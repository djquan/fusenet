#!/usr/bin/env bash
# Journey: --json failure events and exit codes (feature: json-and-exit-codes).
# Needs a run launched with:  scripts/launch.sh --missing 0.2@fusenet.test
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
  expect "$label: exit code is $want" test "$(cat "$d/exit-code.txt")" = "$want"
  if [ "$error" != - ]; then
    expect "$label: last event is failed with error=$error and the same exit_code" \
      jq -es --arg e "$error" --argjson c "$want" '.[-1] | .event == "failed" and .error == $e and .exit_code == $c' "$d/stdout.txt"
  fi
}

d=$RUN/evidence
case_ missing-article 4 incomplete download --json --config "$CONFIG" -o "$RUN/out" "$NZB"
expect "missing-article: a segment_missing event says article_not_found" \
  jq -es 'any(.[]; .event == "segment_missing" and .reason == "article_not_found")' "$d/exit-missing-article/stdout.txt"
expect "missing-article: the message says 1 of 6 segments and names the partial files" \
  jq -es '.[-1].message | test("^1 of 6 segments are missing") and test("partial files are in")' "$d/exit-missing-article/stdout.txt"
expect "missing-article: partial files stay in the work directory, none in out/" \
  sh -c "[ -n \"\$(ls '$RUN'/work/*/files 2>/dev/null)\" ] && [ ! -e '$RUN/out/post' ]"

case_ wrong-password 3 server_failure download --json --config "$RUN/wrong-password.toml" -o "$RUN/out" "$NZB"
expect "wrong-password: a server_unavailable event names the 481" \
  jq -es 'any(.[]; .event == "server_unavailable" and (.reason | test("481")))' "$d/exit-wrong-password/stdout.txt"

case_ dead-port 3 server_failure download --json --config "$RUN/dead-port.toml" -o "$RUN/out" "$NZB"
case_ missing-nzb 2 usage download --json --config "$CONFIG" -o "$RUN/out" "$RUN/does-not-exist.nzb"
case_ bad-rate 2 usage download --json --config "$CONFIG" --rate fast -o "$RUN/out" "$NZB"
case_ no-arguments 2 - download
case_ inspect-missing-nzb 2 - inspect "$RUN/does-not-exist.nzb"

"$here/reset.sh" "$RUN"
"$here/capture.sh" exit-first-failure -- "$FUSENET" download --json --config "$CONFIG" -o "$RUN/out" "$NZB" > /dev/null
"$here/capture.sh" exit-rerun -- "$FUSENET" download --json --config "$CONFIG" -o "$RUN/out" "$NZB" > /dev/null
expect "rerun after a failure resumes, and the same article is still missing: exit 4, incomplete" \
  jq -es '.[-1] | .error == "incomplete" and .exit_code == 4' "$d/exit-rerun/stdout.txt"
expect "rerun after a failure reports resumed with the five segments that were written" \
  jq -es 'any(.[]; .event == "resumed" and .segments == 5)' "$d/exit-rerun/stdout.txt"
"$here/reset.sh" "$RUN"
finish
