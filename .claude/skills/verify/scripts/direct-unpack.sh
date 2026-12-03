#!/usr/bin/env bash
# Journey: a RAR set is unpacked while its last volumes are still downloading, and the files it
# makes are the files unpacking after the download would make (feature: direct-unpack). Needs a
# slow server, so that the job is still downloading when the first volumes are unpacked:
#   FIXTURE=dod4-stored-multivolume scripts/launch.sh --slow 40000
# (four stored RAR5 volumes, 27 articles of 10000 bytes with the PAR2 index, four connections of
# 40 kB/s each).
# Every download runs with PATH set to an empty directory. The first run watches the work
# directory from outside while fusenet runs and takes the server's counters the moment the first
# file shows in the staging directory; the first volume must not be finished by then, since the
# unpacker reads a volume while it is written. The second run turns the feature off with
# --no-direct-unpack and must make the same files. Writes evidence/direct-unpack/ and
# evidence/direct-unpack-off/.
#
# usage: scripts/direct-unpack.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin direct-unpack

expect "this run serves dod4-stored-multivolume (it serves '$FIXTURE')" test "$FIXTURE" = dod4-stored-multivolume
"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-direct-unpack.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0

none=$(empty_path)
out=$RUN/out/post
archives=$(ls "$RUN/payload" | grep '\.rar$' | LC_ALL=C sort)
first_volume=$(echo "$archives" | head -1)
last_volume=$(echo "$archives" | tail -1)
fetched_files=$(ls "$RUN/payload" | grep -v '\.vol')
want_bodies=0
for name in $fetched_files; do want_bodies=$((want_bodies + $(articles_of "$name"))); done
last_articles=$(articles_of "$last_volume")
expected_count=$(wc -l < "$RUN/expected.sha256" | tr -d ' ')

"$here/reset.sh" "$RUN"
d=$RUN/evidence/direct-unpack
mkdir -p "$d"
{
  echo "/usr/bin/env PATH=$none $FUSENET download --json --config $CONFIG -o $RUN/out $NZB"
} > "$d/command.txt"
/usr/bin/env PATH="$none" "$FUSENET" download --json --config "$CONFIG" -o "$RUN/out" "$NZB" \
  > "$d/stdout.txt" 2> "$d/stderr.txt" &
pid=$!

# The staging directory is the job's own: only unpacking writes in it. Wait for its first file,
# and take what the server has been asked for a moment later (its counters refresh every 100 ms,
# so waiting makes them larger, never smaller).
seen=no
first_was_whole=unknown
for _ in $(seq 6000); do
  if compgen -G "$RUN/work/*/early-0/.partial/*" > /dev/null; then
    seen=yes
    if compgen -G "$RUN/work/*/files/$first_volume" > /dev/null; then first_was_whole=yes; else first_was_whole=no; fi
    break
  fi
  kill -0 "$pid" 2> /dev/null || break
  sleep 0.01
done
sleep 0.2
cp "$RUN/stats" "$d/server-stats-while-unpacking.txt"
still_running=no
if kill -0 "$pid" 2> /dev/null; then still_running=yes; fi
wait "$pid"
echo $? > "$d/exit-code.txt"
cp "$RUN/stats" "$d/server-stats.txt"

asked_last=$(asked_of "$last_volume" "$d/server-stats-while-unpacking.txt")
bodies_then=$(counter bodies "$d/server-stats-while-unpacking.txt")
echo "when unpacking was seen: $bodies_then of $want_bodies articles asked for, $asked_last of $last_articles of $last_volume; fusenet still running: $still_running" | tee "$d/while-unpacking.txt"

expect "the staging directory had a file in it while fusenet ran" test "$seen" = yes
expect "fusenet was still running when it was seen" test "$still_running" = yes
expect "the first volume, $first_volume, was still being downloaded when it was seen (it was read as it was written)" \
  test "$first_was_whole" = no
expect "the server had been asked for fewer than all $want_bodies articles by then ($bodies_then)" test "$bodies_then" -lt "$want_bodies"
expect "the server had not been asked for every article of the last volume, $last_volume, by then ($asked_last of $last_articles)" \
  test "$asked_last" -lt "$last_articles"

expect "download exits 0" exit_is "$d" 0
expect "stderr is empty" test ! -s "$d/stderr.txt"
expect_path "$d/stdout.txt" "queued>downloading>verifying>extracting>completed"
expect "the output holds exactly the files the fixture lists, byte-identical" tree_equals_expected "$out"
expect "direct_unpack_started names the first volume, $first_volume" \
  jq -es --arg first "$first_volume" 'any(.[]; .event == "direct_unpack_started" and .archive == $first)' "$d/stdout.txt"
expect "direct_unpack_started comes before the state change that ends the download" \
  jq -es '
    (map(.event) | index("direct_unpack_started")) as $began
    | ([.[] | .event == "state" and .from == "downloading" and .to == "verifying"] | index(true)) as $ended
    | $began != null and $ended != null and $began < $ended' "$d/stdout.txt"
expect "the last progress line before it says the download was not done" \
  jq -es '
    (map(.event) | index("direct_unpack_started")) as $began
    | [.[:$began][] | select(.event == "progress")] | last | .state == "downloading" and .bytes_done < .bytes_total' "$d/stdout.txt"
expect "there is no direct_unpack_discarded event" jq -es 'all(.[]; .event != "direct_unpack_discarded")' "$d/stdout.txt"
expect "completed says the files came from the early unpack: $expected_count files, direct_unpack true" \
  jq -es --argjson n "$expected_count" '.[-1] | .extracted_files == $n and .direct_unpack == true and .damaged_files == 0 and .repair == null' "$d/stdout.txt"
expect "the work directory is gone" sh -c "[ -z \"\$(ls -A '$RUN/work')\" ]"

"$here/reset.sh" "$RUN"
"$here/capture.sh" direct-unpack-off -- /usr/bin/env PATH="$none" "$FUSENET" download --json --no-direct-unpack --config "$CONFIG" -o "$RUN/out" "$NZB"
d=$RUN/evidence/direct-unpack-off
expect "--no-direct-unpack: exit 0" exit_is "$d" 0
expect "--no-direct-unpack: the output holds exactly the files the fixture lists, byte-identical" tree_equals_expected "$out"
expect "--no-direct-unpack: no direct_unpack event is sent" \
  jq -es 'all(.[]; (.event | startswith("direct_unpack")) | not)' "$d/stdout.txt"
expect "--no-direct-unpack: completed says direct_unpack false and the same file count" \
  jq -es --argjson n "$expected_count" '.[-1] | .extracted_files == $n and .direct_unpack == false' "$d/stdout.txt"

"$here/reset.sh" "$RUN"
finish
