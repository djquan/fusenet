#!/usr/bin/env bash
# Journey: RAR volumes are unpacked by fusenet itself, with no external tool on PATH, and the
# volumes and PAR2 files leave the output (feature: extract, DoD 4 and 9). Needs a RAR post:
#   FIXTURE=dod4-stored-multivolume scripts/launch.sh   (four stored RAR5 volumes, 15 recovery blocks)
#   FIXTURE=dod9-rar5-compressed    scripts/launch.sh   (three compressed RAR5 volumes)
#   FIXTURE=dod9-rar4-solid         scripts/launch.sh   (three solid RAR4 volumes)
# Every download runs with PATH set to an empty directory. Then the flags --keep, --no-unpack
# and --download-only run the same post. Writes evidence/extract/ and evidence/extract-*/.
#
# usage: scripts/extract.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin extract

case "$FIXTURE" in
  dod4-stored-multivolume | dod9-rar5-compressed | dod9-rar4-solid) known=yes ;;
  *) known=no ;;
esac
expect "this run serves a RAR fixture: dod4-stored-multivolume, dod9-rar5-compressed or dod9-rar4-solid (it serves '$FIXTURE')" \
  test "$known" = yes
"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-extract.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0

none=$(empty_path)
expect "with that PATH no unrar, rar, 7z or par2 can be found" \
  sh -c "! /usr/bin/env PATH='$none' /bin/sh -c 'command -v unrar || command -v rar || command -v 7z || command -v par2'"
run() { # label, fusenet flags...
  local label=$1
  shift
  "$here/reset.sh" "$RUN"
  "$here/capture.sh" "$label" -- /usr/bin/env PATH="$none" "$FUSENET" download --json "$@" --config "$CONFIG" -o "$RUN/out" "$NZB"
}

out=$RUN/out/post
volumes=$(ls "$RUN/payload" | grep '\.vol' || true)
fetched_files=$(ls "$RUN/payload" | grep -v '\.vol')
archives=$(ls "$RUN/payload" | grep '\.rar$')
every_file=$(ls "$RUN/payload" | jq -R . | jq -s .)
expected_count=$(wc -l < "$RUN/expected.sha256" | tr -d ' ')

run extract
d=$RUN/evidence/extract
stats_idle
cp "$RUN/stats" "$d/server-stats.txt"
unpacked=$(find "$out" -type f -exec cat {} + | wc -c | tr -d ' ')
want_bodies=0
for name in $fetched_files; do want_bodies=$((want_bodies + $(articles_of "$name"))); done

expect "download exits 0" exit_is "$d" 0
expect "stderr is empty" test ! -s "$d/stderr.txt"
expect "first event is job, last is completed with exit_code 0" \
  jq -es '.[0].event == "job" and (.[-1] | .event == "completed" and .exit_code == 0)' "$d/stdout.txt"
expect_path "$d/stdout.txt" "queued>downloading>verifying>extracting>completed"
expect "the output holds exactly the files the fixture lists, byte-identical" tree_equals_expected "$out"
expect "completed says $expected_count files and $unpacked bytes were extracted, which is what is on disk" \
  jq -es --argjson n "$expected_count" --argjson bytes "$unpacked" '.[-1] | .extracted_files == $n and .extracted_bytes == $bytes' "$d/stdout.txt"
expect "no .rar and no .par2 file is in the output" sh -c "! find '$out' -name '*.rar' -o -name '*.par2' | grep -q ."
expect "every file the server was given is either removed or left on the server" \
  jq -es --argjson all "$every_file" '[.[-1].removed[].name] + [.[-1].skipped[].name] | sort == ($all | sort)' "$d/stdout.txt"
expect "the archive volumes are among the removed" \
  jq -es --arg archives "$archives" '[.[-1].removed[].name] as $r | ($archives | split("\n")) | all(.[]; . as $a | any($r[]; . == $a))' "$d/stdout.txt"
expect "nothing was damaged and nothing was repaired" \
  jq -es '.[-1] | .damaged_files == 0 and .repair == null and (.missing | length) == 0' "$d/stdout.txt"
expect "the work directory is gone" sh -c "[ -z \"\$(ls -A '$RUN/work')\" ]"
for volume in $volumes; do
  expect "$volume was not asked for: nothing was damaged" test "$(asked_of "$volume" "$d/server-stats.txt")" = 0
done
expect "the server counted $want_bodies bodies: every article of the files that are not recovery volumes, once" \
  test "$(counter bodies "$d/server-stats.txt")" = "$want_bodies"

run extract-keep --keep
d=$RUN/evidence/extract-keep
kept_want=$( (awk '{print $2}' "$RUN/expected.sha256"; echo "$fetched_files") | grep . | LC_ALL=C sort)
expect "--keep: exit 0" exit_is "$d" 0
expect "--keep: the output holds the unpacked files and everything that was downloaded" \
  test "$(listing "$out")" = "$kept_want"
expect "--keep: the unpacked files have the fixture's hashes" sh -c "cd '$out' && shasum -a 256 -c '$RUN/expected.sha256'"
expect "--keep: the kept archives and PAR2 index are byte-identical to the served files" \
  same_as_served "$out" $fetched_files
expect "--keep: completed removed nothing" jq -es '.[-1].removed == []' "$d/stdout.txt"

run extract-no-unpack --no-unpack
d=$RUN/evidence/extract-no-unpack
expect "--no-unpack: exit 0" exit_is "$d" 0
expect_path "$d/stdout.txt" "queued>downloading>verifying>completed"
expect "--no-unpack: the output holds the archive volumes and nothing else" \
  test "$(listing "$out")" = "$(echo "$archives" | LC_ALL=C sort)"
expect "--no-unpack: the volumes are byte-identical to the served files" same_as_served "$out" $archives
expect "--no-unpack: nothing was extracted" jq -es '.[-1] | .extracted_files == 0 and .extracted_bytes == 0' "$d/stdout.txt"

run extract-download-only --download-only
d=$RUN/evidence/extract-download-only
expect "--download-only: exit 0" exit_is "$d" 0
expect_path "$d/stdout.txt" "queued>downloading>completed"
expect "--download-only: the output holds every file the server was given, volumes included" \
  test "$(listing "$out")" = "$(ls "$RUN/payload" | LC_ALL=C sort)"
expect "--download-only: every file is byte-identical to the served file" same_as_served "$out" $(ls "$RUN/payload")
expect "--download-only: nothing was extracted or removed" \
  jq -es '.[-1] | .extracted_files == 0 and .removed == []' "$d/stdout.txt"

"$here/reset.sh" "$RUN"
finish
