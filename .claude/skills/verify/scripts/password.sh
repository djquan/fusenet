#!/usr/bin/env bash
# Journey: a password-protected RAR5 set needs its password, and the password can come from
# --password, from the NZB's password meta or from {{password}} in the NZB's file name
# (feature: password, DoD 5). Needs either of:
#   FIXTURE=dod5-password-data    scripts/launch.sh   (file data encrypted, names readable)
#   FIXTURE=dod5-password-headers scripts/launch.sh   (data and headers encrypted)
# Writes evidence/password/ and evidence/password-*/ in the run directory.
#
# usage: scripts/password.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin password

case "$FIXTURE" in dod5-password-data | dod5-password-headers) known=yes ;; *) known=no ;; esac
expect "this run serves dod5-password-data or dod5-password-headers (it serves '$FIXTURE')" test "$known" = yes
"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-password.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
"$here/reset.sh" "$RUN"

secret=$(tr -d '\r\n' < "$RUN/password.txt")
out=$RUN/out/post
download() { # label, NZB file, extra fusenet args...
  local label=$1 nzb=$2
  shift 2
  "$here/capture.sh" "$label" -- "$FUSENET" download "$@" --config "$CONFIG" -o "$RUN/out" "$nzb"
}
kept_files() { ls "$RUN"/work/*/files 2> /dev/null | wc -l | tr -d ' '; }

download password-none "$NZB" --json
d=$RUN/evidence/password-none
expect "no password: exit 5" exit_is "$d" 5
expect "no password: failed, password_required, exit_code 5, and the message says a password is required" \
  jq -es '.[-1] | .event == "failed" and .error == "password_required" and .exit_code == 5 and (.message | test("password is required"))' "$d/stdout.txt"
expect "no password: the hint names --password and {{password}}" \
  jq -es '.[-1].hint | test("--password") and test("\\{\\{password\\}\\}")' "$d/stdout.txt"
expect_path "$d/stdout.txt" "queued>downloading>verifying>extracting>failed"
expect "no password: nothing was published to the output directory" test ! -e "$out"
expect "no password: the downloaded files stay in the work directory" test "$(kept_files)" -ge 3

download password-none-text "$NZB"
d=$RUN/evidence/password-none-text
expect "no password, text mode: exit 5" exit_is "$d" 5
expect "no password, text mode: stderr says fusenet: a password is required" grep -qx 'fusenet: a password is required' "$d/stderr.txt"
expect "no password, text mode: stdout is empty" test ! -s "$d/stdout.txt"

download password-wrong "$NZB" --json --password "not the password"
d=$RUN/evidence/password-wrong
expect "wrong password: exit 5" exit_is "$d" 5
expect "wrong password: failed, wrong_password, and the message says the password is wrong" \
  jq -es '.[-1] | .event == "failed" and .error == "wrong_password" and .exit_code == 5 and (.message | test("password is wrong"))' "$d/stdout.txt"
expect "wrong password: nothing was published" test ! -e "$out"
expect "wrong password: the files are still in the work directory" test "$(kept_files)" -ge 3

download password-flag "$NZB" --json --password "$secret"
d=$RUN/evidence/password-flag
stats_idle
cp "$RUN/stats" "$d/server-stats.txt"
expect "--password: exit 0" exit_is "$d" 0
expect "--password: the files kept by the failed runs are resumed, not fetched again" \
  jq -es 'any(.[]; .event == "resumed" and .segments > 0)' "$d/stdout.txt"
expect_path "$d/stdout.txt" "queued>downloading>verifying>extracting>completed"
expect "--password: the output holds exactly the files the fixture lists, byte-identical" tree_equals_expected "$out"
expect "--password: no .rar and no .par2 file is in the output" sh -c "! find '$out' -name '*.rar' -o -name '*.par2' | grep -q ."
for volume in $(ls "$RUN/payload" | grep '\.rar$'); do
  expect "$volume: the four runs together asked for each of its $(articles_of "$volume") articles" \
    test "$(asked_of "$volume" "$d/server-stats.txt")" = "$(articles_of "$volume")"
  expect "$volume: and for each only once" \
    test "$(fetched_of "$volume" "$d/server-stats.txt")" = "$(articles_of "$volume")"
done

"$here/reset.sh" "$RUN"
mkdir -p "$RUN/by-name"
named="$RUN/by-name/post{{$secret}}.nzb"
cp "$NZB" "$named"
download password-name "$named" --json
d=$RUN/evidence/password-name
expect "{{password}} in the NZB's file name: exit 0 with no --password" exit_is "$d" 0
expect "{{password}} in the NZB's file name: the output holds exactly the files the fixture lists, byte-identical" tree_equals_expected "$out"
expect "{{password}} in the NZB's file name: the job is named post, without the password" \
  jq -es '.[0].name == "post"' "$d/stdout.txt"
expect "{{password}} in the NZB's file name: the output directory is out/post" test "$(ls "$RUN/out")" = post
expect "{{password}} in the NZB's file name: the password is nowhere in the stdout or stderr" \
  sh -c "! grep -qF -- '$secret' '$d/stdout.txt' '$d/stderr.txt'"

"$here/reset.sh" "$RUN"
mkdir -p "$RUN/by-meta"
awk -v pw="$secret" '{ print } /^<nzb /{ print "<head><meta type=\"password\">" pw "</meta></head>" }' "$NZB" > "$RUN/by-meta/post.nzb"
"$here/capture.sh" password-meta-inspect -- "$FUSENET" inspect "$RUN/by-meta/post.nzb"
i=$RUN/evidence/password-meta-inspect
expect "inspect of an NZB with a password meta: exit 0" exit_is "$i" 0
expect "inspect counts one password" grep -qx 'passwords: 1' "$i/stdout.txt"
expect "inspect prints nothing of the password" sh -c "! grep -qF -- '$secret' '$i/stdout.txt' '$i/stderr.txt'"
download password-meta "$RUN/by-meta/post.nzb" --json
d=$RUN/evidence/password-meta
expect "the NZB's password meta: exit 0 with no --password" exit_is "$d" 0
expect "the NZB's password meta: the output holds exactly the files the fixture lists, byte-identical" tree_equals_expected "$out"

"$here/reset.sh" "$RUN"
download password-wrong-flag-then-name "$named" --json --password "not the password"
d=$RUN/evidence/password-wrong-flag-then-name
expect "a wrong --password is followed by the file name's {{password}}: exit 0" exit_is "$d" 0
expect "a wrong --password is followed by the file name's {{password}}: byte-identical output" tree_equals_expected "$out"

"$here/reset.sh" "$RUN"
finish
