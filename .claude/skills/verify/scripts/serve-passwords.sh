#!/usr/bin/env bash
# Journey: an archive password reaches the engine through `fusenet serve` in every form a client
# sends it, and a job keeps all of them in order (feature: serve-passwords). The post is a RAR set
# with encrypted data or encrypted headers (FIXTURE=dod5-password-data or -headers), served by the
# test news server. Jobs: the `password=` parameter; `{{pw}}`, `name / pw` and `name password=pw`
# in `nzbname`; `{{pw}}` in the upload's file name; a wrong `password=` and the right one in the
# name (the list `["wrong","right"]` in the database); a link whose file name carries `{{pw}}`; and
# a job whose passwords are all wrong, which fails with a message that says so. Needs:
#   FIXTURE=dod5-password-data scripts/launch.sh --serve --serve-news   (and with -headers)
# Everything is sent with the full key. Writes evidence/serve-passwords-*/ in the run directory.
#
# usage: scripts/serve-passwords.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin serve-passwords

"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-serve-passwords.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
[ "$WEB_PORT" != 0 ] || { echo "launch with --serve --serve-news" >&2; exit 2; }
[ -f "$RUN/password.txt" ] || { echo "launch with FIXTURE=dod5-password-data or dod5-password-headers" >&2; exit 2; }
key=$(web_key)
pw=$(tr -d '\n' < "$RUN/password.txt")
uri() { printf %s "$1" | jq -sRr @uri; }
expect "the server has an engine with the test server in it (launched with --serve-news)" \
  test "$(curl -s -m 20 -H "X-Api-Key: $key" "$WEB_URL/native/v1/status" | jq -c '[.engine.running, .engine.servers]')" = '[true,["127.0.0.1"]]'

# upload LABEL FILE-NAME QUERY: one addfile of the post, its answer under evidence/serve-passwords-LABEL/.
upload() {
  "$here/capture.sh" "serve-passwords-$1" -- curl -s -m 30 -H "X-Api-Key: $key" \
    -F "name=@$RUN/post.nzb;filename=$2;type=application/x-nzb" "$WEB_URL/api?mode=addfile&cat=tv&$3&output=json" > /dev/null
}
id_of() { jq -r '.nzo_ids[0] // empty' "$RUN/evidence/serve-passwords-$1/stdout.txt"; }

# --- every form unpacks the post
upload param clean.nzb "nzbname=$(uri Pw.Param)&password=$(uri "$pw")"
upload braces clean.nzb "nzbname=$(uri "Pw.Braces {{$pw}}")"
upload slash clean.nzb "nzbname=$(uri "Pw.Slash / $pw")"
upload equals clean.nzb "nzbname=$(uri "Pw.Equals password=$pw")"
upload file "$(printf 'Pw.File {{%s}}.nzb' "$pw")" "x=1"
# --- the list: a wrong password first, the right one in the name, and the other way round
upload list-wrong-first clean.nzb "nzbname=$(uri "Pw.WrongFirst {{$pw}}")&password=not-the-password"
upload list-right-first clean.nzb "nzbname=$(uri "Pw.RightFirst {{not-the-password}}")&password=$(uri "$pw")"
# --- no right password
upload none-right clean.nzb "nzbname=$(uri 'Pw.NoneRight {{wrong-in-the-name}}')&password=wrong-in-the-parameter"
for label in param braces slash equals file list-wrong-first list-right-first none-right; do
  expect "$label: the add answered one id" test -n "$(id_of "$label")"
done

names=(Pw.Param Pw.Braces Pw.Slash Pw.Equals Pw.File Pw.WrongFirst Pw.RightFirst)
labels=(param braces slash equals file list-wrong-first list-right-first)
for n in "${!labels[@]}"; do
  id=$(id_of "${labels[$n]}")
  wait_until 120 state_is "$id" history:Completed
  expect "${names[$n]}: Completed, under the name without its password, and unpacked byte for byte" \
    test "$(slot_of "$id" | jq -r '[.status, .name] | join(" ")')" = "Completed ${names[$n]}" -a -d "$WEB_COMPLETE/tv/${names[$n]}"
  expect "${names[$n]}: the folder holds exactly what the archive holds" tree_equals_expected "$WEB_COMPLETE/tv/${names[$n]}"
done

# --- what the row keeps
expect "a wrong parameter and the right password in the name are both kept, the parameter first" \
  test "$(db "SELECT passwords FROM job WHERE nzo_id = '$(id_of list-wrong-first)'")" = "[\"not-the-password\",\"$pw\"]"
expect "the right parameter and a wrong password in the name are both kept, the parameter first" \
  test "$(db "SELECT passwords FROM job WHERE nzo_id = '$(id_of list-right-first)'")" = "[\"$pw\",\"not-the-password\"]"
expect "no password is in a job's name, a folder name or a history name" \
  test "$(db "SELECT count(*) FROM job WHERE name LIKE '%{{%' OR folder LIKE '%{{%' OR name LIKE '%$pw%' OR folder LIKE '%$pw%'")" = 0

# --- no right password fails the job, with a message that says why
none=$(id_of none-right)
wait_until 120 state_is "$none" history:Failed
slot_of "$none" | jq . > "$RUN/evidence/serve-passwords-none-right.json"
expect "a job with no right password is Failed and says so" \
  test "$(jq -r '.fail_message | ascii_downcase | contains("password")' "$RUN/evidence/serve-passwords-none-right.json")" = true
expect "and unpacked nothing" test ! -e "$WEB_COMPLETE/tv/Pw.NoneRight"

# --- a link whose file name carries the password: the NZB's name brings it
mkdir -p "$RUN/links"
cp "$RUN/post.nzb" "$RUN/links/Pw.Link{{$pw}}.nzb"
links_port=$(free_port)
python3 -I -m http.server --bind 127.0.0.1 "$links_port" --directory "$RUN/links" \
  > "$RUN/links.out" 2> "$RUN/links.err" < /dev/null &
links_pid=$!
disown
echo "$links_pid" > "$RUN/links.pid"
trap 'kill "$links_pid" 2> /dev/null' EXIT
wait_until 20 curl -fs -m 2 -o /dev/null "http://127.0.0.1:$links_port/$(uri "Pw.Link{{$pw}}.nzb")"
"$here/capture.sh" serve-passwords-link -- curl -s -m 30 -X POST \
  "$WEB_URL/api?mode=addurl&name=$(uri "http://127.0.0.1:$links_port/$(uri "Pw.Link{{$pw}}.nzb")")&cat=tv&apikey=$key&output=json" > /dev/null
link=$(id_of link)
expect "the link was added: one id" test -n "$link"
wait_until 120 state_is "$link" history:Completed
expect "the link's job is named without the password and unpacked byte for byte" \
  test "$(slot_of "$link" | jq -r .name)" = Pw.Link
expect "its folder holds exactly what the archive holds" tree_equals_expected "$WEB_COMPLETE/tv/Pw.Link"
expect "its row keeps the password the file name brought" \
  test "$(db "SELECT passwords FROM job WHERE nzo_id = '$link'")" = "[\"$pw\"]"
expect "the queue is empty" test "$(sab mode=queue | jq '.queue.noofslots_total')" = 0
finish
