#!/usr/bin/env bash
# Journey: 7z and zip archives are downloaded and verified like any file, and reach the output
# as they were posted, with a warning and exit 0 (feature: passthrough). Needs a post of real
# archives:
#   PAYLOAD="post.7z:300000 post.zip:150000 locked.7z:60000 locked.zip:60000 c.bin:12345" scripts/launch.sh
# (launch.sh builds the archives with 7z and zip; locked.* are password protected.)
# The same post runs four times: default --json, text, --no-unpack and --download-only.
# Writes evidence/passthrough*/ and evidence/passthrough/result.txt.
#
# usage: scripts/passthrough.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin passthrough

archives="locked.7z locked.zip post.7z post.zip"
for name in $archives c.bin; do
  expect "the run serves $name" test -f "$RUN/payload/$name"
done
"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-passthrough.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0

out=$RUN/out/post
run() { # label, fusenet flags...
  local label=$1
  shift
  "$here/reset.sh" "$RUN"
  "$here/capture.sh" "$label" -- "$FUSENET" download "$@" --config "$CONFIG" -o "$RUN/out" "$NZB"
}

run passthrough --json
d=$RUN/evidence/passthrough
expect "download exits 0" exit_is "$d" 0
expect "the last event is completed with exit_code 0, and no event is failed" \
  jq -es '(.[-1] | .event == "completed" and .exit_code == 0) and all(.[]; .event != "failed")' "$d/stdout.txt"
expect_path "$d/stdout.txt" "queued>downloading>verifying>completed"
expect "the output holds every file the server was given, byte-identical" tree_equals_expected "$out"
expect "one warning event per archive, each of kind archive_left_packed and naming the file and the format" \
  jq -es '[.[] | select(.event == "warning")] as $w
    | ($w | length) == 4 and all($w[]; .kind == "archive_left_packed")
    and ([$w[].message] | sort) == [
      "locked.7z is a 7z archive; fusenet does not unpack that format, so it is in the output as it was posted",
      "locked.zip is a zip archive; fusenet does not unpack that format, so it is in the output as it was posted",
      "post.7z is a 7z archive; fusenet does not unpack that format, so it is in the output as it was posted",
      "post.zip is a zip archive; fusenet does not unpack that format, so it is in the output as it was posted"]' "$d/stdout.txt"
expect "completed lists the four archives as left packed, with their formats, and extracted nothing" \
  jq -es '.[-1] | ([.left_packed[] | "\(.name) \(.format)"] | sort) == ["locked.7z 7z", "locked.zip zip", "post.7z 7z", "post.zip zip"]
    and .extracted_files == 0 and .extracted_bytes == 0' "$d/stdout.txt"
expect "stderr is empty" test ! -s "$d/stderr.txt"

run passthrough-text
d=$RUN/evidence/passthrough-text
expect "text: exit 0" exit_is "$d" 0
expect "text: stderr has one warning line per archive and nothing else with the word warning" \
  test "$(grep -c '^warning: ' "$d/stderr.txt")" = 4 -a "$(grep -c warning "$d/stderr.txt")" = 4
expect "text: stderr warns about post.7z in one line" \
  grep -qx 'warning: post.7z is a 7z archive; fusenet does not unpack that format, so it is in the output as it was posted' "$d/stderr.txt"
expect "text: stdout says what was left packed" \
  grep -qx 'Left post.zip packed: fusenet does not unpack zip archives' "$d/stdout.txt"

run passthrough-no-unpack --json --no-unpack
d=$RUN/evidence/passthrough-no-unpack
expect "--no-unpack: exit 0" exit_is "$d" 0
expect "--no-unpack: no warning event and nothing left packed" \
  jq -es 'all(.[]; .event != "warning") and (.[-1].left_packed == [])' "$d/stdout.txt"
expect "--no-unpack: the output holds every file the server was given, byte-identical" tree_equals_expected "$out"

run passthrough-download-only --json --download-only
d=$RUN/evidence/passthrough-download-only
expect "--download-only: exit 0" exit_is "$d" 0
expect "--download-only: no warning event and nothing left packed" \
  jq -es 'all(.[]; .event != "warning") and (.[-1].left_packed == [])' "$d/stdout.txt"
expect "--download-only: the output holds every file the server was given, byte-identical" tree_equals_expected "$out"

"$here/reset.sh" "$RUN"
finish
