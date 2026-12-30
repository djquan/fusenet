#!/usr/bin/env bash
# Runs every journey once, JOBS at a time (4 unless it is set): launch with the flags its row of
# the SKILL.md table names, doctor, drive, cleanup. Each has ports and directories of its own.
# Prints each journey's output, in the order below, and ends with a table of assertion counts.
# Exits 1 if any journey fails or a launch or doctor step does not work.
#
# usage: [JOBS=N] scripts/all.sh [script.sh ...]   with names, only the journeys of those scripts
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
. "$here/common.sh"

only=("$@")
jobs=${JOBS:-4}
# N.out is what the Nth journey printed, and N.row its row of the table.
logs=$(mktemp -d)
count=0
trap 'kill $(jobs -p) 2> /dev/null; wait; rm -rf "$logs"' EXIT
trap 'exit 130' INT TERM

# run SCRIPT [VAR=value ...] [-- launch.sh arguments ...]
run() {
  if [ ${#only[@]} -gt 0 ]; then
    case " ${only[*]} " in *" $1 "*) ;; *) return 0 ;; esac
  fi
  while [ "$(jobs -rp | wc -l)" -ge "$jobs" ]; do wait -n; done
  count=$((count + 1))
  journey "$logs/$count.row" "$@" > "$logs/$count.out" 2>&1 &
}

# journey ROW-FILE SCRIPT ...: one journey, in a shell of its own.
journey() (
  summary=$1
  shift
  current=
  trap '[ -z "$current" ] || "$here/cleanup.sh" "$current" > /dev/null 2>&1' EXIT
  trap 'exit 130' INT TERM
  local script=$1 envs=() out status pass fail
  shift
  while [ $# -gt 0 ] && [ "$1" != -- ]; do
    envs+=("$1")
    shift
  done
  if [ "${1:-}" = -- ]; then shift; fi
  echo
  echo "=== $script ${envs[*]:-} -- $*"
  out=$(mktemp)
  if ! env ${envs[@]+"${envs[@]}"} "$here/launch.sh" "$@" > "$out" 2>&1; then
    cat "$out"
    rm -f "$out"
    echo "RESULT: FAIL (launch)"
    echo "$script ${envs[*]:-}|launch failed|-|-" > "$summary"
    return 1
  fi
  current=$(sed -n 's/^RUN=//p' "$out")
  rm -f "$out"
  echo "RUN=$current"
  if "$here/doctor.sh" "$current"; then
    "$here/$script" "$current" | tee "$current/evidence/all-$script.txt"
    status=${PIPESTATUS[0]}
  else
    echo "RESULT: FAIL (doctor)"
    status=1
  fi
  pass=$(grep -c '^PASS' "$current/evidence/all-$script.txt" 2> /dev/null)
  fail=$(grep -c '^FAIL' "$current/evidence/all-$script.txt" 2> /dev/null)
  echo "$script ${envs[*]:-}|$([ "$status" = 0 ] && echo PASS || echo FAIL)|${pass:-0}|${fail:-0}" > "$summary"
  "$here/cleanup.sh" "$current" || {
    echo "$script ${envs[*]:-}|cleanup failed|${pass:-0}|${fail:-0}" > "$summary"
  }
  current=
)

lost_alpha=()
for article in $(seq 15); do lost_alpha+=(--missing "0.$article@fusenet.test"); done

run clean-download.sh
run exit-codes.sh -- --missing 0.2@fusenet.test
run interrupt.sh PAYLOAD="big.bin:6000000" -- --slow 800000 --part-size 100000
run tls.sh -- --tls
run resume.sh PAYLOAD="big.bin:6000000" -- --slow 800000 --part-size 100000
run failover.sh PAYLOAD="a.bin:300000 b.bin:150000" -- --backup --missing 0.2@fusenet.test --missing 1.1@fusenet.test
run failover-auth.sh -- --backup --auth-fail
run rate-limit.sh PAYLOAD="big.bin:4194304" -- --part-size 524288
run pipeline.sh PAYLOAD="big.bin:8000000" -- --latency-ms 100 --part-size 100000
run repair.sh FIXTURE=dod2-repair -- --missing 0.3@fusenet.test --missing 1.2@fusenet.test
run lost-index.sh FIXTURE=dod4-stored-multivolume -- --missing 0.1@fusenet.test --missing 2.3@fusenet.test
run uncounted.sh FIXTURE=dod2-repair -- --missing 0.3@fusenet.test
run rename.sh FIXTURE=dod3-obfuscated
run rename.sh FIXTURE=dod3-obfuscated-rar
run rename-lost-index.sh FIXTURE=dod3-obfuscated -- --missing 4.1@fusenet.test
run rename-lost-heads.sh FIXTURE=dod3-obfuscated-rar -- --missing 1.1@fusenet.test --missing 5.1@fusenet.test
run extract.sh FIXTURE=dod4-stored-multivolume
run extract.sh FIXTURE=dod9-rar5-compressed
run extract.sh FIXTURE=dod9-rar4-solid
run direct-unpack.sh FIXTURE=dod4-stored-multivolume -- --slow 40000
run direct-unpack-damaged.sh FIXTURE=dod4-stored-multivolume -- --slow 40000 --missing 3.3@fusenet.test
run direct-unpack-sets.sh FIXTURE=dod4-stored-multivolume ALSO_FIXTURE=dod9-rar5-compressed -- --slow 40000
run direct-unpack-sets-damaged.sh FIXTURE=dod4-stored-multivolume ALSO_FIXTURE=dod9-rar5-compressed -- --slow 40000 --missing 3.3@fusenet.test
run direct-unpack-obfuscated.sh FIXTURE=dod3-obfuscated-rar -- --slow 40000
run direct-unpack-obfuscated-damaged.sh FIXTURE=dod3-obfuscated-rar -- --slow 40000 --missing 2.3@fusenet.test
run archives.sh FIXTURE=archives
run passthrough.sh PAYLOAD="post.7z:300000 post.zip:150000 locked.7z:60000 locked.zip:60000 c.bin:12345"
run password.sh FIXTURE=dod5-password-data
run password.sh FIXTURE=dod5-password-headers
run unrepairable.sh FIXTURE=dod2-repair PAYLOAD="tail.bin:800000" -- --slow 2000000 "${lost_alpha[@]}"
run config-check.sh
run config-check-auth.sh -- --backup --auth-fail
run calendar.sh -- --serve --serve-news --serve-tvmaze
run serve-auth.sh -- --serve
run serve-https.sh -- --serve
run serve-add.sh -- --serve --serve-news
run serve-watch.sh -- --serve --serve-news
run serve-dupes.sh -- --serve --serve-news
run serve-passwords.sh FIXTURE=dod5-password-data -- --serve --serve-news
run serve-passwords.sh FIXTURE=dod5-password-headers -- --serve --serve-news
run serve-history-handoff.sh FIXTURE=dod3-obfuscated-rar PAYLOAD="9f2c4a7e1b3d5f60a8c1e7d2b4f6a0c3.mkv:2000000 9f2c4a7e1b3d5f60a8c1e7d2b4f6a0c3.srt:30000" -- --serve --serve-news --slow 150000
run serve-restart.sh PAYLOAD="9f2c4a7e1b3d5f60a8c1e7d2b4f6a0c3.bin:900000 9f2c4a7e1b3d5f60a8c1e7d2b4f6a0c3.nfo:300000 c.bin:12345" -- --serve --serve-news --serve-crash-points --slow 300000
run serve-hold.sh -- --serve --serve-news --serve-crash-points
run serve-queue-control.sh PAYLOAD="a-big.bin:6000000 b-mid.bin:1000000 c-mid.bin:1000000" -- --part-size 100000 --serve --serve-news --slow 300000
run serve-queue-suspend.sh PAYLOAD="a-big.bin:60000000 b-mid.bin:1000000 c-mid.bin:1000000" -- --part-size 100000 --serve --serve-news --slow 100000
run serve-speedlimit.sh PAYLOAD="big.bin:40000000" -- --part-size 50000 --serve --serve-news
run serve-newznab-feed.sh -- --serve --serve-news --serve-indexer
run serve-newznab-grab.sh -- --serve --serve-news --serve-indexer
run serve-newznab-aggregate.sh -- --serve --serve-news --serve-indexer
run serve-api-search.sh -- --serve --serve-news --serve-indexer
run serve-ui.sh PAYLOAD="a-big.bin:6000000 b-mid.bin:1000000 c-mid.bin:1000000" -- --part-size 100000 --serve --serve-news --slow 100000
run serve-search-grab.sh PAYLOAD="a.bin:2000000" -- --part-size 100000 --serve --serve-news --serve-indexer --slow 100000
run serve-settings.sh -- --serve --serve-news
run serve-tier2.sh -- --serve --serve-news
run serve-tier3.sh -- --serve --serve-news
run serve-tier3-process.sh PAYLOAD="big.bin:3000000" -- --serve --serve-news --slow 150000
run serve-scripts.sh -- --serve --serve-news
run serve-prowlarr-reads.sh -- --serve --serve-news --serve-indexer
run serve-connect-app.sh FIXTURE=sonarr-import-video -- --serve --serve-news --serve-indexer
run serve-seerr.sh PAYLOAD="film.mkv:3000000 one.mkv:200000 two.mkv:210000 three.mkv:220000 four.mkv:230000" -- --serve --serve-news --serve-indexer --serve-tvmaze --serve-tmdb
run serve-import.sh -- --serve
run movie-upgrades.sh PAYLOAD="a.720p.mkv:200000 b.1080p.mkv:300000 c.1080p.mkv:310000" -- --serve --serve-news --serve-tmdb --serve-pushover
run movies.sh PAYLOAD="Film.2020.1080p.WEB-DL.H264-FUSE.mkv:300000" -- --serve --serve-news --serve-tmdb
run notifications.sh PAYLOAD="Show.S01E01.1080p.WEB.h264-FUSE.mkv:300000" -- --serve --serve-news --serve-indexer --serve-tvmaze --serve-pushover
run numbering.sh PAYLOAD="desk.mkv:200000 kitchen.mkv:300000 tea.mkv:250000 wrong.mkv:100000" -- --serve --serve-news --serve-indexer --serve-tvmaze
run series.sh PAYLOAD="Show.S01E01.1080p.WEB.h264-FUSE.mkv:300000" -- --serve --serve-news --serve-indexer --serve-tvmaze
run manual-import.sh PAYLOAD="Show.S01E07.mkv:300000 Show.S01E08.mp4:250000 Show.S01E07.es.srt:1024 Show.S01E08.en.forced.srt:2048" -- --serve --serve-news --serve-indexer --serve-tvmaze
run upgrades.sh PAYLOAD="a.720p.mkv:200000 b.1080p.mkv:300000 c.1080p.mkv:310000" -- --serve --serve-news --serve-indexer --serve-tvmaze

wait
overall=0
for n in $(seq "$count"); do
  cat "$logs/$n.out"
  grep -q '|PASS|' "$logs/$n.row" 2> /dev/null || overall=1
done
echo
echo "journey|result|assertions passed|assertions failed"
for n in $(seq "$count"); do cat "$logs/$n.row" 2> /dev/null || echo "journey $n|did not end|-|-"; done
echo "all journeys: $([ "$overall" = 0 ] && echo pass || echo FAIL)"
exit "$overall"
