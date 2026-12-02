#!/usr/bin/env bash
# Journey: a post whose file names are random is unpacked while it downloads. Nothing in the names
# says which files are the volumes of a set; the PAR2 data does, by what each file holds
# (feature: direct-unpack). Needs a slow server:
#   FIXTURE=dod3-obfuscated-rar scripts/launch.sh --slow 40000
# (the volumes and PAR2 files of dod4-stored-multivolume under 24-hex-digit names. The server
# lists the files in the order of their names, and the PAR2 index is the one that sorts first, so
# what the post is can be known from the start.)
# Writes evidence/direct-unpack-obfuscated/.
#
# usage: scripts/direct-unpack-obfuscated.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin direct-unpack-obfuscated

expect "this run serves dod3-obfuscated-rar (it serves '$FIXTURE')" test "$FIXTURE" = dod3-obfuscated-rar
"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-direct-unpack-obfuscated.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0

none=$(empty_path)
out=$RUN/out/post
expected_count=$(wc -l < "$RUN/expected.sha256" | tr -d ' ')
hidden_of() { awk -v real="$1" '$2 == real {print $1}' "$RUN/mapping.txt"; }
index=$(hidden_of archive.par2)
last_volume=$(hidden_of archive.part4.rar)
expect "the PAR2 index has the name that sorts first, so it is the first file fetched" \
  test "$(ls "$RUN/payload" | LC_ALL=C sort | head -1)" = "$index"
last_articles=$(articles_of "$last_volume")

"$here/reset.sh" "$RUN"
d=$RUN/evidence/direct-unpack-obfuscated
mkdir -p "$d"
rm -f "$d"/early-*.seen
echo "/usr/bin/env PATH=$none $FUSENET download --json --config $CONFIG -o $RUN/out $NZB" > "$d/command.txt"
/usr/bin/env PATH="$none" "$FUSENET" download --json --config "$CONFIG" -o "$RUN/out" "$NZB" \
  > "$d/stdout.txt" 2> "$d/stderr.txt" &
pid=$!
wait_for_early "$pid" "$d" 0
wait "$pid"
echo $? > "$d/exit-code.txt"
cp "$RUN/stats" "$d/server-stats.txt"

asked=$(asked_of "$last_volume" "$d/server-stats-early-0.txt")
echo "fusenet still running when the directory had a file: $(cat "$d/early-0.seen" 2> /dev/null); $asked of $last_articles articles of the last volume asked for" | tee "$d/while-unpacking.txt"
expect "the early directory had a file in it while fusenet ran" test "$(cat "$d/early-0.seen" 2> /dev/null)" = yes
expect "the server had not been asked for every article of the last volume by then ($asked of $last_articles)" test "$asked" -lt "$last_articles"

expect "download exits 0" exit_is "$d" 0
expect "stderr is empty" test ! -s "$d/stderr.txt"
expect_path "$d/stdout.txt" "queued>downloading>verifying>extracting>completed"
expect "the output holds exactly the files the fixture lists, byte-identical" tree_equals_expected "$out"
expect "direct_unpack_started names the set by the name PAR2 gives it, archive.part1.rar, before the download ends" \
  jq -es '
    ([.[] | .event == "state" and .from == "downloading" and .to == "verifying"] | index(true)) as $ended
    | [.[:$ended][] | select(.event == "direct_unpack_started") | .archive] == ["archive.part1.rar"]' "$d/stdout.txt"
expect "there is no direct_unpack_discarded event" jq -es 'all(.[]; .event != "direct_unpack_discarded")' "$d/stdout.txt"
expect "completed: $expected_count files from the early unpack, direct_unpack true" \
  jq -es --argjson n "$expected_count" '.[-1] | .extracted_files == $n and .direct_unpack == true and .damaged_files == 0 and .repair == null' "$d/stdout.txt"
expect "the work directory is gone" sh -c "[ -z \"\$(ls -A '$RUN/work')\" ]"

"$here/reset.sh" "$RUN"
finish
