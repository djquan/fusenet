#!/usr/bin/env bash
# Journey: a post with two RAR sets has each unpacked while the rest of it downloads, and the
# files are the files unpacking after the download would make (feature: direct-unpack). Needs a
# slow server, and a post of two sets:
#   FIXTURE=dod4-stored-multivolume ALSO_FIXTURE=dod9-rar5-compressed scripts/launch.sh --slow 40000
# (four stored RAR5 volumes with their PAR2 files, and three compressed RAR5 volumes named
# subs.part01.rar to subs.part03.rar with no PAR2 data; four connections of 40 kB/s each).
# Watches the work directory from outside while fusenet runs and takes the server's counters the
# moment each set's early directory has a file. Writes evidence/direct-unpack-sets/.
#
# usage: scripts/direct-unpack-sets.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin direct-unpack-sets

expect "this run serves dod4-stored-multivolume (it serves '$FIXTURE')" test "$FIXTURE" = dod4-stored-multivolume
expect "the run has a second set, subs.part03.rar" test -f "$RUN/payload/subs.part03.rar"
"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-direct-unpack-sets.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0

none=$(empty_path)
out=$RUN/out/post
expected_count=$(wc -l < "$RUN/expected.sha256" | tr -d ' ')
want_bodies=0
for name in $(ls "$RUN/payload" | grep -v '\.vol'); do want_bodies=$((want_bodies + $(articles_of "$name"))); done

"$here/reset.sh" "$RUN"
d=$RUN/evidence/direct-unpack-sets
mkdir -p "$d"
rm -f "$d"/early-*.seen
echo "/usr/bin/env PATH=$none $FUSENET download --json --config $CONFIG -o $RUN/out $NZB" > "$d/command.txt"
/usr/bin/env PATH="$none" "$FUSENET" download --json --config "$CONFIG" -o "$RUN/out" "$NZB" \
  > "$d/stdout.txt" 2> "$d/stderr.txt" &
pid=$!
wait_for_early "$pid" "$d" 0 1
wait "$pid"
echo $? > "$d/exit-code.txt"
cp "$RUN/stats" "$d/server-stats.txt"

for set in 0 1; do
  last=$([ "$set" = 0 ] && echo archive.part4.rar || echo subs.part03.rar)
  asked=$(asked_of "$last" "$d/server-stats-early-$set.txt")
  total=$(articles_of "$last")
  echo "set $set: fusenet still running when its directory had a file: $(cat "$d/early-$set.seen" 2> /dev/null); $asked of $total articles of $last asked for" | tee -a "$d/while-unpacking.txt"
  expect "set $set had a file in its directory while fusenet ran" test "$(cat "$d/early-$set.seen" 2> /dev/null)" = yes
  expect "set $set: the server had not been asked for every article of its last volume, $last, by then ($asked of $total)" test "$asked" -lt "$total"
done

expect "download exits 0" exit_is "$d" 0
expect "stderr is empty" test ! -s "$d/stderr.txt"
expect_path "$d/stdout.txt" "queued>downloading>verifying>extracting>completed"
expect "the output holds exactly the files both sets make, byte-identical" tree_equals_expected "$out"
expect "both sets began before the state change that ends the download, the stored one first" \
  jq -es '
    ([.[] | .event == "state" and .from == "downloading" and .to == "verifying"] | index(true)) as $ended
    | [.[:$ended][] | select(.event == "direct_unpack_started") | .archive] == ["archive.part1.rar", "subs.part01.rar"]' "$d/stdout.txt"
expect "there is no direct_unpack_discarded event" jq -es 'all(.[]; .event != "direct_unpack_discarded")' "$d/stdout.txt"
expect "completed: $expected_count files from the early unpacks, direct_unpack true" \
  jq -es --argjson n "$expected_count" '.[-1] | .extracted_files == $n and .direct_unpack == true and .damaged_files == 0 and .repair == null' "$d/stdout.txt"
expect "the work directory is gone, the early directories with it" sh -c "[ -z \"\$(ls -A '$RUN/work')\" ]"

"$here/reset.sh" "$RUN"
finish
