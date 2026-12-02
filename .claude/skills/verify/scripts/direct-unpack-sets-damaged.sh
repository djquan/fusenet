#!/usr/bin/env bash
# Journey: in a post of two RAR sets, a volume of the first set loses an article. That set is
# thrown away, repaired from PAR2 and unpacked after the download. The second set was unpacked
# early too, but it is thrown away and unpacked after the first, which is where it takes its
# paths, and the output is right (feature: direct-unpack). Needs a slow server and one article of
# archive.part3.rar missing:
#   FIXTURE=dod4-stored-multivolume ALSO_FIXTURE=dod9-rar5-compressed \
#     scripts/launch.sh --slow 40000 --missing 3.3@fusenet.test
# Writes evidence/direct-unpack-sets-damaged/.
#
# usage: scripts/direct-unpack-sets-damaged.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin direct-unpack-sets-damaged

expect "this run serves dod4-stored-multivolume (it serves '$FIXTURE')" test "$FIXTURE" = dod4-stored-multivolume
expect "the run has a second set, subs.part03.rar" test -f "$RUN/payload/subs.part03.rar"
"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-direct-unpack-sets-damaged.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0

none=$(empty_path)
out=$RUN/out/post
expected_count=$(wc -l < "$RUN/expected.sha256" | tr -d ' ')

"$here/reset.sh" "$RUN"
"$here/capture.sh" direct-unpack-sets-damaged -- /usr/bin/env PATH="$none" "$FUSENET" download --json --config "$CONFIG" -o "$RUN/out" "$NZB"
d=$RUN/evidence/direct-unpack-sets-damaged
expect "download exits 0" exit_is "$d" 0
expect "the output holds exactly the files both sets make, byte-identical" tree_equals_expected "$out"
expect "the lost article, the third of archive.part3.rar, was reported" \
  jq -es 'any(.[]; .event == "segment_missing" and .file == 3 and .segment == 2)' "$d/stdout.txt"
expect "the clean set began before the download ended" \
  jq -es '
    ([.[] | .event == "state" and .from == "downloading" and .to == "verifying"] | index(true)) as $ended
    | [.[:$ended][] | select(.event == "direct_unpack_started") | .archive] | index("subs.part01.rar") != null' "$d/stdout.txt"
expect "the damaged set is thrown away, and the set after it because it comes after it" \
  jq -es '[.[] | select(.event == "direct_unpack_discarded") | {archive, reason}] == [{archive: "archive.part1.rar", reason: "damaged_volume"}, {archive: "subs.part01.rar", reason: "earlier_set"}]' "$d/stdout.txt"
expect "completed: every file unpacked after the download, one file did not verify and was repaired" \
  jq -es --argjson n "$expected_count" '.[-1] | .extracted_files == $n and .direct_unpack == false and .damaged_files == 1 and .repair != null' "$d/stdout.txt"
expect "the work directory is gone" sh -c "[ -z \"\$(ls -A '$RUN/work')\" ]"

"$here/reset.sh" "$RUN"
finish
