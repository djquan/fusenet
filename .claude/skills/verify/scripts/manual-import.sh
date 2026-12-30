#!/usr/bin/env bash
# Journey: import the correct video from a job that completed with two
# unexpected episode numbers. See features/series.md for the launch flags.
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin manual-import

d=$RUN/evidence/manual-import
mkdir -p "$d"
"$here/doctor.sh" "$RUN" > "$d/doctor.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
password=journey-password-manual
printf '%s\n' "$password" | "$FUSENET" auth set-password --config "$WEB_DIR/config.toml" > "$d/set-password.txt" 2>&1
expect "the server reloads the password" grep -q 'running server reloaded' "$d/set-password.txt"
session=$(curl -si -m 20 -H "Origin: $WEB_URL" --data-urlencode "password=$password" "$WEB_URL/login" |
  sed -n 's/^set-cookie: *fusenet_session=\([0-9a-f]*\);.*/\1/Ip' | head -1)
expect "a session signs in" test -n "$session"
page() { curl -s -m 30 -b "fusenet_session=$session" "$WEB_URL$1"; }
post() {
  local path=$1 args=() field
  shift
  for field in "$@"; do args+=(--data-urlencode "$field"); done
  curl -s -m 60 -o /dev/null -w '%{http_code}' -b "fusenet_session=$session" -H "Origin: $WEB_URL" \
    --data-urlencode "csrf=$token" "${args[@]}" "$WEB_URL$path"
}
token=$(page /settings/series | sed -n 's/.*name="csrf" value="\([0-9a-f]*\)".*/\1/p' | head -1)
expect "the show is added" test "$(post /series/add/1001 resolution=1080p monitor=all)" = 303
unmatched() {
  [ "$(db "SELECT count(*) FROM job j JOIN series_grab g USING(nzo_id)
    WHERE j.outcome='completed' AND g.outcome LIKE 'no video for %'")" = 1 ]
}
expect "a download completes but neither video matches" wait_until 100 unmatched
job=$(db "SELECT nzo_id FROM series_grab")
folder=$(db "SELECT storage FROM job WHERE outcome='completed'")
episode=$(db "SELECT id FROM episode WHERE season=1 AND number=1")
page /system/status > "$d/status.html"
open="/system/recover?job=$job"
expect "Needs attention links directly to the job" grep -qF "href=\"$open\"" "$d/status.html"
page "$open" > "$d/choose.html"
expect "the first video is a choice" grep -qF "Show.S01E07.mkv" "$d/choose.html"
expect "the second video is a choice" grep -qF "Show.S01E08.mp4" "$d/choose.html"
page "$open&video=1&target=episode-$episode" > "$d/preview.html"
name='Show (2013)/Season 01/Show (2013) - S01E01 - Episode 1 [1080p WEB-DL].mp4'
expect "the preview names the episode in its season" grep -qF "$name" "$d/preview.html"
expect "the preview includes one subtitle" grep -qF "Subtitles · 1" "$d/preview.html"
expect "the preview leaves the subtitle in place" cmp -s "$RUN/payload/Show.S01E08.en.forced.srt" "$folder/Show.S01E08.en.forced.srt"
expect "the source is unchanged" cmp -s "$RUN/payload/Show.S01E08.mp4" "$folder/Show.S01E08.mp4"
expect "no destination was made" test ! -e "$WEB_COMPLETE/series/$name"
check=$(sed -n 's/.*name="check" value="\([0-9a-f]*\)".*/\1/p' "$d/preview.html")
confirm() { post /system/recover "job=$job" "video=$1" "target=episode-$episode" "check=$check"; }
expect "the other file cannot be submitted with this preview" test "$(confirm 0)" = 409
expect "confirmation takes the viewer back to the show" test "$(confirm 1)" = 303
expect "the episode owns the video that was chosen" test "$(db "SELECT file FROM episode WHERE season=1 AND number=1")" = "$name"
expect "the bytes match the original post" cmp -s "$RUN/payload/Show.S01E08.mp4" "$WEB_COMPLETE/series/$name"
expect "the forced subtitle takes the video name and keeps its bytes" cmp -s "$RUN/payload/Show.S01E08.en.forced.srt" "$WEB_COMPLETE/series/${name%.mp4}.en.forced.srt"
expect "the chosen subtitle has moved" test ! -e "$folder/Show.S01E08.en.forced.srt"
expect "the other subtitle stays with its video" cmp -s "$RUN/payload/Show.S01E07.es.srt" "$folder/Show.S01E07.es.srt"
expect "the first video stays in the job" cmp -s "$RUN/payload/Show.S01E07.mkv" "$folder/Show.S01E07.mkv"
expect "the same confirmation cannot run twice" test "$(confirm 1)" = 409
page /system/status > "$d/after.html"
expect "the alert is resolved" test "$(grep -cF "$open" "$d/after.html")" = 0
finish
