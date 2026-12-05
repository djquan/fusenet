#!/usr/bin/env bash
# Journey: files posted under random names get their real names back from the PAR2 metadata
# (feature: rename, DoD 3). Needs an obfuscated post, either of:
#   FIXTURE=dod3-obfuscated     scripts/launch.sh   (plain files, a PAR2 set under hex names)
#   FIXTURE=dod3-obfuscated-rar scripts/launch.sh   (a stored multi-volume RAR under hex names)
# Writes evidence/rename/ in the run directory.
#
# usage: scripts/rename.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin rename

case "$FIXTURE" in
  dod3-obfuscated) path="queued>downloading>verifying>completed" ;;
  dod3-obfuscated-rar) path="queued>downloading>verifying>extracting>completed" ;;
  *) path= ;;
esac
expect "this run serves FIXTURE=dod3-obfuscated or dod3-obfuscated-rar (it serves '$FIXTURE')" test -n "$path"
"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-rename.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
"$here/reset.sh" "$RUN"

expect "every file in the NZB has a 24-character hex name" \
  sh -c "[ \"\$(grep -c '<file ' '$NZB')\" = \"\$(grep '<file ' '$NZB' | grep -cE '&quot;[0-9a-f]{24}&quot;')\" ]"
"$here/capture.sh" rename -- "$FUSENET" download --json --config "$CONFIG" -o "$RUN/out" "$NZB"
d=$RUN/evidence/rename
out=$RUN/out/post
mapping=$(jq -Rn '[inputs | split(" ") | {key: .[0], value: .[1]}] | from_entries' "$RUN/mapping.txt")

expect "download exits 0" exit_is "$d" 0
expect "stderr is empty" test ! -s "$d/stderr.txt"
expect "first event is job, last is completed with exit_code 0" \
  jq -es '.[0].event == "job" and (.[-1] | .event == "completed" and .exit_code == 0)' "$d/stdout.txt"
expect_path "$d/stdout.txt" "$path"
expect "file_renamed events came" jq -es 'any(.[]; .event == "file_renamed")' "$d/stdout.txt"
expect "every file_renamed event is a hex name and its real name, as the fixture's mapping.txt pairs them" \
  jq -es --argjson m "$mapping" '[.[] | select(.event == "file_renamed")] | all(.[]; $m[.from] == .to)' "$d/stdout.txt"
expect "every file that is not a PAR2 file was renamed back" \
  jq -es --argjson m "$mapping" '
    [.[] | select(.event == "file_renamed") | .to] as $renamed
    | [$m[] | select(endswith(".par2") | not)] | all(.[]; . as $name | any($renamed[]; . == $name))' "$d/stdout.txt"
expect "the output holds exactly the files the fixture lists, byte-identical, under their real names" tree_equals_expected "$out"
expect "no hex name is left in the output" sh -c "! find '$out' -type f | grep -qE '/[0-9a-f]{24}\$'"
expect "no PAR2 file is in the output" sh -c "! find '$out' -name '*.par2' | grep -q ."
expect "the work directory is gone" sh -c "[ -z \"\$(ls -A '$RUN/work')\" ]"
stats_idle
cp "$RUN/stats" "$d/server-stats.txt"
expect "no article was asked for twice" sh -c "! grep '^body ' '$d/server-stats.txt' | grep -qv '=1\$'"
case "$FIXTURE" in
  dod3-obfuscated)
    expect "completed lists the three files by their real names" \
      jq -es '[.[-1].files[].name] | sort == ["alpha.bin", "beta.bin", "gamma.txt"]' "$d/stdout.txt"
    ;;
  dod3-obfuscated-rar)
    unpacked=$(find "$out" -type f -exec cat {} + | wc -c | tr -d ' ')
    expect "completed says three files, $unpacked bytes, were extracted from the renamed volumes" \
      jq -es --argjson bytes "$unpacked" '.[-1] | .extracted_files == 3 and .extracted_bytes == $bytes' "$d/stdout.txt"
    ;;
esac
"$here/reset.sh" "$RUN"
finish
