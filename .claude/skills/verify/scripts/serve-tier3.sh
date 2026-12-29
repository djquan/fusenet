#!/usr/bin/env bash
# Journey: the full surface of the SABnzbd API (Tier 3) through the real binary with the full key
# (feature: serve-tier3, plan M11). One server, one news server, the post of three files, and these
# in order:
#   - output=xml of version, get_cats, history, queue (a job named with <, & and a quote), an error and a
#     refused key, read by a real XML parser and compared with the JSON of the same request;
#   - get_config in full (158 keys of misc and default_pp, logging, the notification sections, no secret
#     below the full key); set_config_default of keywords set_config wrote (the file differs by exactly
#     those lines, then is what it was), and a refused keyword (complete_dir) that leaves it untouched;
#   - showlog (an attachment with no secret, the settings file with its values removed), purge_log_files
#     (a log with no old line) and create_backup (modes, and a copy of the database that lists the jobs);
#   - queue delete with value=all in a paused queue, and the three bulk words of history delete (failed
#     with del_files, completed with archive=false, all with archive=0);
#   - the orphans: work folders that a suspended job left, which fullstatus lists and add_orphan resumes
#     (the news server is asked only for what the folder lacked), delete_orphan and delete_all_orphan
#     discard, a name that is no folder discards nothing, and no folder of a job is listed or touched;
#   - browse of a tree the journey makes; test_server (success, wrong password, a private address that is
#     no news server of the settings, with a listener that sees no connection), and the modes that
#     answer what 4.5.4 answers with the feature absent;
#   - config&name=set_apikey and set_nzbkey last: the NZB key is a 403, the full key gets a new key, the
#     old key is refused at once, the session of an earlier login ends, no log line has a key.
# The modes that stop the process are in serve-tier3-process.sh. Needs:
#   scripts/launch.sh --serve --serve-news
# (the default post: a.bin, b.bin and c.bin, in articles of 100000 bytes). Writes evidence/serve-tier3/
# in the run directory.
#
# usage: scripts/serve-tier3.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin serve-tier3

"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-serve-tier3.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
[ "$WEB_PORT" != 0 ] || { echo "launch with --serve --serve-news" >&2; exit 2; }
expect "this run serves the three files of the post (a.bin, b.bin, c.bin) in articles of 100000 bytes" \
  test "$(ls "$RUN/payload" | tr '\n' ' ')" = 'a.bin b.bin c.bin ' -a "$PART_SIZE" = 100000

d=$RUN/evidence/serve-tier3
config=$WEB_DIR/config.toml
log=$WEB_DIR/logs/fusenet.log
mkdir -p "$d"
post_articles=$(( $(articles_of a.bin) + $(articles_of b.bin) + $(articles_of c.bin) ))
listener_pid=
trap '[ -z "$listener_pid" ] || kill "$listener_pid" 2> /dev/null' EXIT

answer_is() { [ "$(jq -c . <<< "$1")" = "$2" ]; }
add() { # NAME NZB [CATEGORY]: adds the NZB as NAME and prints the id
  curl -s -m 20 -H "X-Api-Key: $(web_key)" -F "name=@$2;filename=$1.nzb;type=application/x-nzb" \
    "$WEB_URL/api?mode=addfile&cat=${3:-tv}&output=json" | jq -r '.nzo_ids[0] // empty'
}
variant() { # NAME: the post with a comment of its own, so that its digest, and its work folder, are its own
  sed "s|</nzb>|<!-- tier3 $1 --></nzb>|" "$RUN/post.nzb" > "$RUN/tier3-$1.nzb"
  echo "$RUN/tier3-$1.nzb"
}
ask() { # NAME KEY QUERY: GET /api?QUERY with KEY as apikey=; the status goes to $d/NAME.status, the body to $d/NAME.body
  curl -s -m 20 -o "$d/$1.body" -w '%{http_code}' "$WEB_URL/api?$3&apikey=$2&output=json" > "$d/$1.status"
}
refused() { [ "$(cat "$d/$1.status")" = 403 ] && [ "$(cat "$d/$1.body")" = 'API Key Incorrect' ]; }
snapshot() { cp "$config" "$d/$1.toml"; }
same_file() { cmp -s "$d/$1.toml" "$config"; }
changed_lines() { diff "$d/$1.toml" "$config" | grep '^[<>]' | tr '\n' '|'; }
completed() { wait_until 60 state_is "$1" history:Completed; }
queue_status() { [ "$(slot_of "$1" | jq -r .status)" = "$2" ]; }
bodies_ge() { [ "$(counter bodies)" -ge "$1" ]; }
ids_of_answer() { jq -r '.nzo_ids | sort | join(",")' <<< "$1"; }
work_dirs() { ls "$WEB_WORK" 2> /dev/null | LC_ALL=C sort; }
folders() { sab 'mode=fullstatus&skip_dashboard=1' | jq -r '.status.folders | sort | join(",")'; }

# --- t3-xml: output=xml answers every mode, read by a real XML parser (python3's expat)
xml_read() { # FILE root | FILE texts PATH: the root's tag, or the texts at PATH (an ElementTree path) joined by |
  python3 -I -c '
import sys, xml.etree.ElementTree as E
root = E.parse(sys.argv[1]).getroot()
if sys.argv[2] == "root":
    print(root.tag)
else:
    found = root.findall(sys.argv[3])
    if not found:
        sys.exit(1)
    print("|".join(element.text or "" for element in found))' "$@"
}
fetch_xml() { # NAME QUERY: the answer of /api?QUERY&output=xml, its headers and its JSON form beside it
  curl -s -m 20 -D "$d/$1.headers" -o "$d/$1.xml" -H "X-Api-Key: $(web_key)" "$WEB_URL/api?$2&output=xml"
  sab "$2" > "$d/$1.json"
}
xml_whole() { # NAME: 200, text/xml;charset=utf-8, the prolog, and a document that parses
  head -1 "$d/$1.headers" | grep -q ' 200' && grep -qi '^content-type: text/xml;charset=utf-8' "$d/$1.headers" \
    && [ "$(head -1 "$d/$1.xml")" = '<?xml version="1.0" encoding="UTF-8" ?>' ] && xml_read "$d/$1.xml" root > /dev/null
}
xml_says() { # NAME ROOT PATH TEXT: the root is ROOT and the texts at PATH are TEXT
  [ "$(xml_read "$d/$1.xml" root)" = "$2" ] && [ "$(xml_read "$d/$1.xml" texts "$3")" = "$4" ]
}
fetch_xml xml-version mode=version
expect "t3-xml: version is a well formed 200 text/xml;charset=utf-8 document with the prolog" xml_whole xml-version
expect "t3-xml: its root is <version> and its text the JSON's version, $(jq -r .version "$d/xml-version.json")" \
  xml_says xml-version version . "$(jq -r .version "$d/xml-version.json")"
fetch_xml xml-cats mode=get_cats
expect "t3-xml: get_cats is a <categories> of <category> that are the JSON's list: $(jq -r '.categories | join(" ")' "$d/xml-cats.json")" \
  xml_says xml-cats categories category "$(jq -r '.categories | join("|")' "$d/xml-cats.json")"
fetch_xml xml-error mode=bogus
expect "t3-xml: an error is <result> with <status>False</status> and <error>not implemented</error>, as the JSON says" \
  test "$(xml_read "$d/xml-error.xml" root)" = result -a "$(xml_read "$d/xml-error.xml" texts status)" = False \
    -a "$(xml_read "$d/xml-error.xml" texts error)" = 'not implemented' \
    -a "$(jq -c . "$d/xml-error.json")" = '{"status":false,"error":"not implemented"}'
code=$(curl -s -m 20 -D "$d/xml-refused.headers" -o "$d/xml-refused.body" -w '%{http_code}' "$WEB_URL/api?mode=queue&apikey=not-the-key&output=xml")
plain_refusal() {
  [ "$code" = 403 ] && [ "$(cat "$d/xml-refused.body")" = 'API Key Incorrect' ] \
    && grep -qi '^content-type: text/html;charset=utf-8' "$d/xml-refused.headers" && ! xml_read "$d/xml-refused.body" root > /dev/null 2>&1
}
expect "t3-xml: a refused key is still a 403 text/html;charset=utf-8 whose body is the plain text API Key Incorrect, not XML" plain_refusal
job=$(add Tier.Three.XML "$RUN/post.nzb")
expect "t3-xml: a job to read in history completes" completed "$job"
fetch_xml xml-history mode=history
expect "t3-xml: history is a well formed <history> document" xml_whole xml-history
for field in name nzo_id category status; do
  expect "t3-xml: history/slots/slot/$field is the JSON's, $(jq -r ".history.slots[0].$field" "$d/xml-history.json")" \
    xml_says xml-history history "slots/slot/$field" "$(jq -r ".history.slots[0].$field" "$d/xml-history.json")"
done
expect "t3-xml: history/noofslots is the JSON's, $(jq -r .history.noofslots "$d/xml-history.json")" \
  xml_says xml-history history noofslots "$(jq -r .history.noofslots "$d/xml-history.json")"
nasty='Tier <3> & "q" it'"'"'s'
sab mode=pause > /dev/null
nasty_job=$(curl -s -m 20 -H "X-Api-Key: $(web_key)" -F "name=@$RUN/post.nzb;filename=nasty.nzb;type=application/x-nzb" \
  --form-string "nzbname=$nasty" "$WEB_URL/api?mode=addfile&cat=tv&output=json" | jq -r '.nzo_ids[0] // empty')
expect "t3-xml: a job named with <, & and quotes is added to the paused queue" wait_until 10 queue_status "$nasty_job" Queued
fetch_xml xml-queue mode=queue
expect "t3-xml: queue is a well formed <queue> document" xml_whole xml-queue
expect "t3-xml: queue/slots/slot/filename is the name a parser reads: $nasty" xml_says xml-queue queue slots/slot/filename "$nasty"
expect "t3-xml: and it is the name the JSON has" test "$(jq -r '.queue.slots[0].filename' "$d/xml-queue.json")" = "$nasty"
expect "t3-xml: the bytes write < and & escaped and leave the quote as it is: Tier &lt;3&gt; &amp; \"q\" it's" \
  grep -qF "<filename>Tier &lt;3&gt; &amp; \"q\" it's</filename>" "$d/xml-queue.xml"
for pair in nzo_id:"$nasty_job" status:Queued cat:tv; do
  expect "t3-xml: queue/slots/slot/${pair%%:*} is ${pair#*:}" xml_says xml-queue queue "slots/slot/${pair%%:*}" "${pair#*:}"
done
expect "t3-xml: queue/paused is True, where the JSON has true" xml_says xml-queue queue paused True
expect "t3-xml: the JSON has true" test "$(jq -r .queue.paused "$d/xml-queue.json")" = true
fetch_xml xml-config 'mode=get_config&section=misc&keyword=default_pp'
expect "t3-xml: get_config is a <config> of <misc> with <default_pp>3</default_pp>" xml_says xml-config config misc/default_pp 3

# --- t3-config: get_config in full, for the full key alone
sab mode=get_config > "$d/get-config.json"
expect "t3-config: misc has the 158 keys of 4.5.4 and default_pp after them" \
  test "$(jq '[.config.misc | keys_unsorted[] | select(. != "default_pp")] | length' "$d/get-config.json")" = 158 \
    -a "$(jq -r '.config.misc | keys_unsorted | last' "$d/get-config.json")" = default_pp
expect "t3-config: the sections are misc, logging, the eight notification sections, categories and servers" \
  test "$(jq -c '.config | keys | sort' "$d/get-config.json")" \
    = '["acenter","apprise","categories","logging","misc","ncenter","nscript","ntfosd","prowl","pushbullet","pushover","servers"]'
expect "t3-config: logging has log_level, max_log_size and log_backups" \
  test "$(jq -c '.config.logging | keys' "$d/get-config.json")" = '["log_backups","log_level","max_log_size"]'
expect "t3-config: the full key sees api_key, nzb_key and the file's own keys, and default_pp is 3" \
  test "$(jq -c '.config.misc | [.api_key, .nzb_key, .default_pp]' "$d/get-config.json")" = "[\"$(web_key)\",\"$(web_value nzb_key)\",3]"
expect "t3-config: the news server's password is stars and its real one is in no part of the answer" \
  test "$(jq -r '.config.servers[0].password' "$d/get-config.json")" = '**********' -a "$(grep -c "$USER_PASSWORD" "$d/get-config.json")" = 0
ask get-config-nzb "$(web_value nzb_key)" mode=get_config
ask get-config-feed "$(feed_key)" mode=get_config
curl -s -m 20 -o "$d/get-config-none.body" -w '%{http_code}' "$WEB_URL/api?mode=get_config&output=json" > "$d/get-config-none.status"
expect "t3-config: the NZB key, the feed key and no key get no config: 403, and no api_key, nzb_key or password in the body" \
  test "$(cat "$d/get-config-nzb.status")$(cat "$d/get-config-feed.status")$(cat "$d/get-config-none.status")" = 403403403 \
    -a "$(cat "$d/get-config-nzb.body" "$d/get-config-feed.body" "$d/get-config-none.body" | grep -cE 'api_key|nzb_key|password')" = 0 \
    -a "$(cat "$d/get-config-none.body")" = 'API Key Required'

# --- t3-default: set_config_default puts what set_config wrote back
snapshot config-0-before
sab 'mode=set_config&section=misc&keyword=no_dupes&value=2' > /dev/null
sab 'mode=set_config&section=misc&keyword=download_free&value=1G' > /dev/null
expect "t3-default: set_config of no_dupes and download_free changed exactly two lines of the file" \
  test "$(changed_lines config-0-before)" = '> no_dupes = "pause"|> download_free = "1073741824"|'
answer=$(sab 'mode=set_config_default&keyword=no_dupes&keyword=download_free' | tee "$d/set-config-default.json")
expect "t3-default: set_config_default of both answers {\"status\":true}" answer_is "$answer" '{"status":true}'
expect "t3-default: the file is what it was before, byte for byte" same_file config-0-before
expect "t3-default: and get_config says no_dupes 0 and no download_free" \
  test "$(sab mode=get_config | jq -c '.config.misc | [.no_dupes, .download_free]')" = '[0,""]'
answer=$(sab 'mode=set_config_default&keyword=complete_dir' | tee "$d/set-config-default-refused.json")
expect "t3-default: complete_dir is {\"status\":false,\"error\":\"not allowed\"}" answer_is "$answer" '{"status":false,"error":"not allowed"}'
expect "t3-default: and so is one refused keyword among allowed ones, with nothing written" \
  answer_is "$(sab 'mode=set_config_default&keyword=no_dupes&keyword=complete_dir')" '{"status":false,"error":"not allowed"}'
expect "t3-default: the file is untouched, byte for byte" same_file config-0-before
expect "t3-default: a keyword that has no setting here is taken and changes nothing" \
  answer_is "$(sab 'mode=set_config_default&keyword=quota_size')" '{"status":true}'
ask set-config-default-nzb "$(web_value nzb_key)" 'mode=set_config_default&keyword=no_dupes'
expect "t3-default: the NZB key is a 403, API Key Incorrect" refused set-config-default-nzb

# --- t3-log: showlog, purge_log_files and create_backup
password=tier-three-password-1
"$here/capture.sh" serve-tier3-set-password -- sh -c "printf '%s\n' '$password' | '$FUSENET' auth set-password --config '$config'"
expect "a password is set (and the running server reloaded), so that this journey can log in" \
  sh -c "[ \$(cat '$RUN/evidence/serve-tier3-set-password/exit-code.txt') = 0 ] && grep -q 'the running server reloaded' '$RUN/evidence/serve-tier3-set-password/stderr.txt'"
session=$(curl -si -m 20 -d "password=$password" "$WEB_URL/login" | sed -n 's/^set-cookie: *fusenet_session=\([0-9a-f]*\);.*/\1/Ip' | head -1)
session_open() { [ "$(curl -s -m 20 -o /dev/null -w '%{http_code}' -b "fusenet_session=$session" "$WEB_URL/")" = 200 ]; }
expect "a login made now gets a session that opens the UI (it is checked again after the rotation)" session_open
token=$(sed -n 's/^fusenet: setup token: \([0-9a-f]\{32\}\)$/\1/p' "$WEB_OUT")
expect "the log file holds the setup token on a line of its own, so its absence from showlog means something" \
  test -n "$token" -a "$(grep -cx "fusenet: setup token: $token" "$log")" = 1
curl -s -m 20 -D "$d/showlog.headers" -o "$d/showlog.txt" -H "X-Api-Key: $(web_key)" "$WEB_URL/api?mode=showlog"
attachment() {
  local headers=$d/showlog.headers
  head -1 "$headers" | grep -q ' 200' && grep -qi '^content-type: application/x-download;charset=utf-8' "$headers" \
    && grep -qi '^content-disposition: attachment;filename="fusenet.log"' "$headers" && grep -qi '^cache-control: no-store' "$headers"
}
expect "t3-log: showlog is a 200 attachment: application/x-download;charset=utf-8, fusenet.log, no-store" attachment
expect "t3-log: it says that the config copy has all usernames, passwords and keys removed" grep -q 'all usernames, passwords and keys removed' "$d/showlog.txt"
expect "t3-log: and shows the log, from the start of the server" grep -q 'fusenet_server::serve: starting' "$d/showlog.txt"
secrets=("$(web_key)" "$(web_value nzb_key)" "$(feed_key)" "$USER_PASSWORD" "$token" "$password" "$(web_value password_hash)")
expect "t3-log: none of the three keys, the news server's password, the setup token, the UI password or its hash is in the answer" \
  test -n "$(web_value password_hash)" -a "$(for secret in "${secrets[@]}"; do grep -cF "$secret" "$d/showlog.txt"; done | grep -vc '^0$')" = 0
expect "t3-log: the settings file is there with its values removed: api_key, nzb_key, feed_key, password_hash and the server's username and password are <REMOVED>" \
  test "$(grep -cE '^(api_key|nzb_key|feed_key|password_hash|username|password) = "<REMOVED>"$' "$d/showlog.txt")" = 6
expect "t3-log: and what is no secret stays: a category's name and the server's connections" \
  test "$(grep -cxE 'name = "tv"|connections = 4' "$d/showlog.txt")" = 2
ask showlog-nzb "$(web_value nzb_key)" mode=showlog
expect "t3-log: showlog with the NZB key is a 403 and shows no log" test "$(cat "$d/showlog-nzb.status")" = 403 -a "$(cat "$d/showlog-nzb.body")" = 'API Key Incorrect'
ask purge-nzb "$(web_value nzb_key)" 'mode=config&name=purge_log_files'
expect "t3-log: purge_log_files with the NZB key is a 403 and the log still holds its first lines" \
  test "$(cat "$d/purge-nzb.status")" = 403 -a "$(grep -c 'fusenet_server::serve: starting' "$log")" = 1
answer=$(sab 'mode=config&name=purge_log_files' | tee "$d/purge-log-files.json")
expect "t3-log: purge_log_files answers {\"status\":true}" answer_is "$answer" '{"status":true}'
expect "t3-log: the log holds no line of before it: not the start, not the setup token" \
  test "$(grep -c 'fusenet_server::serve: starting' "$log")" = 0 -a "$(grep -c "$token" "$log")" = 0
expect "t3-log: it is still the same file at mode 600, and the server writes on into it: the purge is its first line" \
  test "$(stat -c %a "$log")" = 600 -a "$(head -1 "$log" | grep -c 'the log files were purged')" = 1
backups=$WEB_DIR/backups
db_before=$(db 'SELECT nzo_id, name FROM job ORDER BY nzo_id')
answer=$(sab 'mode=config&name=create_backup' | tee "$d/create-backup.json")
backup=$(jq -r '.value.message' <<< "$answer")
expect "t3-backup: create_backup answers {\"value\":{\"result\":true,\"message\":<a directory under backups/>}}" \
  test "$(jq -r '.value.result' <<< "$answer")" = true -a -d "$backup" -a "$(dirname "$backup")" = "$backups" \
    -a "$(basename "$backup" | grep -cE '^fusenet-[0-9.]+-[0-9]{4}\.[0-9]{2}\.[0-9]{2}_[0-9]{2}\.[0-9]{2}\.[0-9]{2}$')" = 1
expect "t3-backup: the directories are private and the checksums, database and settings are 600" \
  test "$(stat -c %a "$backups" "$backup")" = "$(printf '700\n700')" -a "$(stat -c '%a %n' "$backup"/* | sed "s|$backup/||" | LC_ALL=C sort | tr '\n' ' ')" = '600 SHA256SUMS 600 config.toml 600 fusenet.db 700 nzb '
queued=$(db_at "$backup/fusenet.db" "SELECT DISTINCT lower(hex(content)) || '.nzb' FROM job WHERE phase != 'finished' AND content IS NOT NULL ORDER BY 1")
expect "t3-backup: the snapshot includes exactly the NZBs its queue references" \
  test -n "$queued" -a "$(ls "$backup/nzb")" = "$queued"
for nzb in "$backup"/nzb/*.nzb; do
  expect "t3-backup: each NZB is private and matches its id" \
    test "$(stat -c %a "$nzb")" = 600 -a "$(sha256sum "$nzb" | cut -d' ' -f1)" = "$(basename "$nzb" .nzb)"
done
expect "t3-backup: the copy of the database lists the same $(wc -l <<< "$db_before") jobs, ids and names, as the server's" \
  test "$(wc -l <<< "$db_before")" -ge 2 -a "$(db_at "$backup/fusenet.db" 'SELECT nzo_id, name FROM job ORDER BY nzo_id')" = "$db_before"
expect "t3-backup: the copy of the settings holds the full key (a backup holds every secret, and nothing says so but its mode)" \
  grep -qF "api_key = \"$(web_key)\"" "$backup/config.toml"
expect "t3-backup: the log has the line that says a backup was made, after the purge" \
  test "$(grep -c 'a backup was made' "$log")" = 1 -a "$(grep -c "$(web_key)" "$log")" = 0
ask backup-nzb "$(web_value nzb_key)" 'mode=config&name=create_backup'
expect "t3-backup: the NZB key is a 403 and makes no backup" refused backup-nzb
expect "t3-backup: there is one backup" test "$(ls "$backups" | wc -l | tr -d ' ')" = 1

# Check a relocated copy before introducing damage into that copy only.
copy=$(mktemp -d "$d/offline-copy.XXXXXXXX") || exit 1
[ -n "$queued" ] && [ -d "$backup" ] && cp -R "$backup/." "$copy/" || exit 1
check_copy() {
  local label=$1 status=0
  printf '%q ' "$FUSENET" backup verify --json "$copy" > "$d/$label.command"
  "$FUSENET" backup verify --json "$copy" > "$d/$label.json" 2> "$d/$label.stderr" || status=$?
  echo "$status" > "$d/$label.exit"
}
check_copy verified
expect "t3-backup: the offline check verifies every distinct queued NZB" \
  test "$(cat "$d/verified.exit")" = 0 -a ! -s "$d/verified.stderr" \
    -a "$(jq -r .valid "$d/verified.json")" = true \
    -a "$(jq -r .checksums "$d/verified.json")" = true \
    -a "$(jq -r .queued_nzbs "$d/verified.json")" = "$(wc -l <<< "$queued")"
printf 'damaged' >> "$copy/nzb/${queued%%$'\n'*}"
check_copy damaged
expect "t3-backup: the offline check rejects a changed NZB without printing a key" \
  test "$(cat "$d/damaged.exit")" = 2 -a ! -s "$d/damaged.stderr" \
    -a "$(jq -r .error "$d/damaged.json")" = queue \
    -a "$(cat "$d"/{verified,damaged}.json | grep -c "$(web_key)")" = 0

# --- t3-bulk: queue delete with value=all, and the three words of history delete
add Tier.Three.Q2 "$(variant q2)" > /dev/null
add Tier.Three.Q3 "$(variant q3)" > /dev/null
queue_ids=$(sab mode=queue | jq -r '[.queue.slots[].nzo_id] | sort | join(",")')
expect "t3-bulk: the paused queue holds three jobs, all Queued, and no work folder was made for any" \
  test "$(echo "$queue_ids" | tr ',' '\n' | wc -l | tr -d ' ')" = 3 -a -z "$(work_dirs)" \
    -a "$(sab mode=queue | jq -r '[.queue.slots[].status] | unique | join(",")')" = Queued
answer=$(sab 'mode=queue&name=delete&value=all' | tee "$d/queue-delete-all.json")
expect "t3-bulk: queue delete value=all answers {\"status\":true,\"nzo_ids\":[the three ids]}" \
  test "$(jq -r .status <<< "$answer")" = true -a "$(ids_of_answer "$answer")" = "$queue_ids"
stats_fresh
expect "t3-bulk: the queue is empty and the news server has been asked for the one post it downloaded, and no more" \
  test "$(sab mode=queue | jq '.queue.slots | length')" = 0 -a "$(counter bodies)" = "$post_articles"
ask queue-delete-nzb "$(web_value nzb_key)" 'mode=queue&name=delete&value=all'
expect "t3-bulk: the NZB key is a 403" refused queue-delete-nzb
sab mode=resume > /dev/null
done2=$(add Tier.Three.Done2 "$RUN/post.nzb")
expect "t3-bulk: a second completed job" completed "$done2"
sed 's|\.\([0-9]\)@fusenet\.test|.\1@missing.test|g; s|</nzb>|<!-- fail --></nzb>|' "$RUN/post.nzb" > "$RUN/tier3-fail.nzb"
failing=$(add Tier.Three.Fail "$RUN/tier3-fail.nzb")
expect "t3-bulk: a job whose articles the news server lacks fails" wait_until 30 state_is "$failing" history:Failed
failed_storage=$(slot_of "$failing" | jq -r .storage)
history_names() { sab 'mode=history&limit=0' | jq -r '[.history.slots[].name] | sort | join(",")'; }
archived_names() { sab 'mode=history&limit=0&archive=1' | jq -r '[.history.slots[].name] | sort | join(",")'; }
expect "t3-bulk: history has two completed rows and the failed one, whose storage is its work folder, which is there" \
  test "$(history_names)" = Tier.Three.Done2,Tier.Three.Fail,Tier.Three.XML -a -d "$failed_storage" -a "$(archived_names)" = ""
answer=$(sab 'mode=history&name=delete&value=failed&del_files=1' | tee "$d/history-delete-failed.json")
expect "t3-bulk: history delete value=failed&del_files=1 answers {\"status\":true}" answer_is "$answer" '{"status":true}'
expect "t3-bulk: the failed row is archived (in the archive, out of the list) and its work folder is gone" \
  test "$(history_names)" = Tier.Three.Done2,Tier.Three.XML -a "$(archived_names)" = Tier.Three.Fail -a ! -e "$failed_storage"
completed_folders_whole() {
  tree_equals_expected "$WEB_COMPLETE/tv/Tier.Three.XML" && tree_equals_expected "$WEB_COMPLETE/tv/Tier.Three.Done2"
}
expect "t3-bulk: the two completed rows' folders were left, byte for byte" completed_folders_whole
sab 'mode=history&name=delete&value=completed&archive=false' > "$d/history-delete-archive-false.json"
expect "t3-bulk: archive=false is an archive, not a delete: the list is empty and the archive holds all three" \
  test "$(history_names)" = "" -a "$(archived_names)" = Tier.Three.Done2,Tier.Three.Fail,Tier.Three.XML
sab 'mode=history&name=delete&value=all&archive=0' > "$d/history-delete-all.json"
expect "t3-bulk: value=all&archive=0 deletes the rest for good: the archive is empty and the database has no row" \
  test "$(archived_names)" = "" -a "$(history_names)" = "" -a "$(db 'SELECT count(*) FROM job')" = 0
expect "t3-bulk: no completed folder was touched by any of the three" completed_folders_whole
ask history-delete-nzb "$(web_value nzb_key)" 'mode=history&name=delete&value=all'
expect "t3-bulk: the NZB key is a 403" refused history-delete-nzb

# --- t3-orphans: the work folders that a suspended job left
speed=$(sab 'mode=config&name=speedlimit&value=100K')
expect "a speed limit of 100K slows the engine, so that a job can be caught half way" answer_is "$speed" '{"status":true}'
grown() { [ "$(work_dirs)" != "$1" ]; }
park() { # NAME [BODIES]: adds the job, waits until the engine is on it and has asked for BODIES more articles, and
         # pauses it, so that it is suspended with its folder kept. Sets parked_id, parked_dir and parked_asked.
  local before base
  before=$(work_dirs)
  stats_fresh
  base=$(counter bodies)
  parked_id=$(add "$1" "$(variant "$1")")
  wait_until 30 queue_status "$parked_id" Downloading && wait_until 30 grown "$before" && wait_until 30 bodies_ge $((base + ${2:-0}))
  sab "mode=queue&name=pause&value=$parked_id" > /dev/null
  wait_until 30 queue_status "$parked_id" Paused
  stats_idle
  parked_asked=$(( $(counter bodies) - base ))
  parked_dir=$(comm -13 <(echo "$before") <(work_dirs))
}
park Orphan.A 2
orphan_a=$parked_dir first_asked=$parked_asked
expect "t3-orphans: a job suspended after $first_asked of $post_articles articles has a work folder named for an id of 64 hex digits" \
  test "$(grep -cE '^[0-9a-f]{64}$' <<< "$orphan_a")" = 1 -a "$first_asked" -ge 2 -a "$first_asked" -lt "$post_articles"
answer=$(sab "mode=queue&name=delete&value=$parked_id" | tee "$d/queue-delete-orphan-a.json")
expect "t3-orphans: queue delete of it, files kept, answers its id and leaves the folder, which fullstatus lists" \
  test "$(ids_of_answer "$answer")" = "$parked_id" -a -d "$WEB_WORK/$orphan_a" -a "$(folders)" = "$orphan_a"
park Orphan.B
orphan_b=$parked_dir
answer=$(sab 'mode=queue&name=delete&value=all' | tee "$d/queue-delete-all-orphan-b.json")
expect "t3-orphans: queue delete value=all without del_files names the suspended job and keeps its folder" \
  test "$(ids_of_answer "$answer")" = "$parked_id" -a -d "$WEB_WORK/$orphan_b"
park Orphan.C
orphan_c=$parked_dir
sab "mode=queue&name=delete&value=$parked_id" > /dev/null
park Orphan.D
orphan_d=$parked_dir
sab "mode=queue&name=delete&value=$parked_id" > /dev/null
park Orphan.S
sab 'mode=queue&name=delete&value=all&del_files=1' > "$d/queue-delete-all-files.json"
expect "t3-orphans: with del_files=1 the folder of a suspended job goes with it" test "$(work_dirs | wc -l | tr -d ' ')" = 4 -a ! -e "$WEB_WORK/$parked_dir"
orphans=$(printf '%s\n' "$orphan_a" "$orphan_b" "$orphan_c" "$orphan_d" | LC_ALL=C sort | paste -sd, -)
expect "t3-orphans: fullstatus lists the four folders, and the answer of status says the same" \
  test "$(folders)" = "$orphans" -a "$(sab mode=status | jq -r '.status.folders | sort | join(",")')" = "$orphans"
curl -s -m 20 -H "X-Api-Key: $(web_key)" "$WEB_URL/api?mode=fullstatus&skip_dashboard=1&output=xml" > "$d/fullstatus-folders.xml"
expect "t3-orphans: in XML the <status> of fullstatus has <folders> with the four folders as <item>s, from a parser" \
  test "$(xml_read "$d/fullstatus-folders.xml" texts folders/item | tr '|' '\n' | LC_ALL=C sort | paste -sd, -)" = "$orphans"
park Orphan.P
suspended=$parked_dir suspended_id=$parked_id
expect "t3-orphans: a job that is suspended and stays in the queue has a folder that fullstatus does not list" \
  test "$(folders)" = "$orphans" -a -d "$WEB_WORK/$suspended" -a "$(slot_of "$suspended_id" | jq -r .status)" = Paused
ask add-orphan-nzb "$(web_value nzb_key)" "mode=status&name=add_orphan&value=$orphan_a"
expect "t3-orphans: add_orphan with the NZB key is a 403" refused add-orphan-nzb
expect "t3-orphans: and adds no job: the only one in the queue is the suspended one" \
  test "$(sab mode=queue | jq -r '[.queue.slots[].nzo_id] | join(",")')" = "$suspended_id"
stats_idle
before_resume=$(counter bodies)
answer=$(sab "mode=status&name=add_orphan&value=$orphan_a" | tee "$d/add-orphan.json")
expect "t3-orphans: add_orphan of the first folder answers {\"status\":true}" answer_is "$answer" '{"status":true}'
resumed=$(sab mode=queue | jq -r --arg name "job-${orphan_a:0:12}" '.queue.slots[] | select(.filename == $name) | .nzo_id')
expect "t3-orphans: a job named job-<the first 12 digits> is in the queue, in the default category, and has less left than the whole post" \
  test -n "$resumed" -a "$(slot_of "$resumed" | jq -r '[.cat, (.mbleft | tonumber) < (.mb | tonumber)] | join(" ")')" = '* true'
expect "t3-orphans: while it runs, its folder, the suspended job's and none other is not an orphan: fullstatus lists the other three" \
  test "$(folders)" = "$(printf '%s\n' "$orphan_b" "$orphan_c" "$orphan_d" | LC_ALL=C sort | paste -sd, -)"
before_dirs=$(work_dirs)
mkdir -p "$RUN/x"
echo keep > "$RUN/x/keep"
for value in "$orphan_a" "$suspended" "../x" "$RUN/x" "a/b" "$(tr a-f A-F <<< "$orphan_b")" "$orphan_b/." "/nonexistent" ""; do
  answer=$(sab "mode=status&name=delete_orphan&value=$value")
  echo "delete_orphan value=$value -> $answer" >> "$d/delete-orphan-names.txt"
done
expect "t3-orphans: delete_orphan of a running job's id, a suspended job's id, ../x, an absolute path, a/b, an id in upper case, an id with /. after it and a path that is nothing removes nothing" \
  test "$(work_dirs)" = "$before_dirs" -a "$(cat "$RUN/x/keep")" = keep -a "$(grep -c -- '-> {"status":true}$' "$d/delete-orphan-names.txt")" = 8
expect "t3-orphans: and with no value it is item does not exist" \
  test "$(tail -1 "$d/delete-orphan-names.txt")" = 'delete_orphan value= -> {"status":false,"error":"item does not exist"}'
expect "t3-orphans: the running job went on, and the suspended one is still Paused" \
  test "$(slot_of "$suspended_id" | jq -r .status)" = Paused -a -d "$WEB_WORK/$orphan_a"
expect "t3-orphans: the resumed job completes" completed "$resumed"
stats_idle
second_asked=$(( $(counter bodies) - before_resume ))
echo "first run asked $first_asked articles, the second $second_asked, the post has $post_articles" > "$d/resume-counts.txt"
expect "t3-orphans: it asked the news server for $second_asked articles, at most the $((post_articles - first_asked)) the folder lacked and one in flight when it stopped" \
  test "$second_asked" -ge 1 -a "$second_asked" -le $((post_articles - first_asked + 1))
expect "t3-orphans: its folder, named for the job, holds the post's three files byte for byte" tree_equals_expected "$WEB_COMPLETE/job-${orphan_a:0:12}"
expect "t3-orphans: and its work folder is gone" test ! -e "$WEB_WORK/$orphan_a"
answer=$(sab "mode=status&name=delete_orphan&value=$orphan_b" | tee "$d/delete-orphan.json")
expect "t3-orphans: delete_orphan of the second folder answers {\"status\":true} and takes it, and no other" \
  test "$(jq -c . <<< "$answer")" = '{"status":true}' -a ! -e "$WEB_WORK/$orphan_b" -a -d "$WEB_WORK/$orphan_c" -a -d "$WEB_WORK/$orphan_d"
answer=$(sab 'mode=status&name=delete_all_orphan' | tee "$d/delete-all-orphan.json")
expect "t3-orphans: delete_all_orphan takes the other two, and leaves the suspended job's folder" \
  test "$(jq -c . <<< "$answer")" = '{"status":true}' -a ! -e "$WEB_WORK/$orphan_c" -a ! -e "$WEB_WORK/$orphan_d" -a -d "$WEB_WORK/$suspended" \
    -a "$(folders)" = ""
answer=$(sab 'mode=queue&name=delete&value=all&del_files=1')
expect "t3-orphans: queue delete value=all&del_files=1 takes the suspended job and its folder, and the work directory is empty" \
  test "$(ids_of_answer "$answer")" = "$suspended_id" -a -z "$(work_dirs)"
sab 'mode=config&name=speedlimit&value=0' > /dev/null
expect "the speed limit is lifted again, and the file has no rate_limit" test "$(grep -c '^rate_limit' "$config")" = 0

# --- t3-browse: a tree the journey makes
tree=$RUN/browse-tree
mkdir -p "$tree/alpha" "$tree/beta" "$tree/.hidden"
echo text > "$tree/readme.txt"
browse() { sab "mode=browse&name=$1${2:+&$2}"; }
answer=$(browse "$tree" | tee "$d/browse.json")
expect "t3-browse: the answer is paths: the folder, .. above it, and the folders alpha and beta, in that order" \
  test "$(jq -c '.paths | map(.current_path // .name)' <<< "$answer")" = '["'"$tree"'","..","alpha","beta"]'
expect "t3-browse: current_path is the folder, .. is its parent, each folder is {name, path, dir} with dir true" \
  test "$(jq -c '[.paths[0], .paths[1], .paths[2]]' <<< "$answer")" \
    = '[{"current_path":"'"$tree"'"},{"name":"..","path":"'"$RUN"'","dir":true},{"name":"alpha","path":"'"$tree"'/alpha","dir":true}]'
expect "t3-browse: the hidden folder and the file are not listed" test "$(grep -c -e hidden -e readme "$d/browse.json")" = 0
answer=$(browse "$tree" show_files=1 | tee "$d/browse-files.json")
expect "t3-browse: show_files=1 adds the file, after the folders, with dir false" \
  test "$(jq -c '.paths[-1]' <<< "$answer")" = '{"name":"readme.txt","path":"'"$tree"'/readme.txt","dir":false}'
answer=$(browse "$tree" 'show_files=1&show_hidden_folders=1' | tee "$d/browse-hidden.json")
expect "t3-browse: show_hidden_folders=1 adds .hidden, first of the folders" \
  test "$(jq -c '.paths[2:] | map(.name)' <<< "$answer")" = '[".hidden","alpha","beta","readme.txt"]'
answer=$(browse "$tree/" 'compact=1&show_files=1' | tee "$d/browse-compact.json")
expect "t3-browse: compact=1 is a list of paths: the folder above, then the entries of the folder" \
  test "$(jq -c . <<< "$answer")" = '{"paths":["'"$RUN"'","'"$tree"'/alpha","'"$tree"'/beta","'"$tree"'/readme.txt"]}'
expect "t3-browse: a name that is no folder lists the nearest one above it" \
  test "$(browse "$tree/nothing/here" | jq -r '.paths[0].current_path')" = "$tree"
curl -s -m 20 -H "X-Api-Key: $(web_key)" "$WEB_URL/api?mode=browse&name=$tree&output=xml" > "$d/browse.xml"
expect "t3-browse: in XML the root is <paths> and the names are .., alpha and beta" \
  test "$(xml_read "$d/browse.xml" root)" = paths -a "$(xml_read "$d/browse.xml" texts 'slot/name')" = '..|alpha|beta'
ask browse-nzb "$(web_value nzb_key)" "mode=browse&name=$tree"
expect "t3-browse: the NZB key is a 403 and lists nothing" refused browse-nzb

# --- t3-test-server: test_server against the news server, and what it refuses to reach
: > "$d/listener.connections"
python3 -I -c '
import socket, sys
server = socket.socket()
server.bind(("127.0.0.1", 0))
server.listen(8)
print(server.getsockname()[1], flush=True)
while True:
    connection, _ = server.accept()
    open(sys.argv[1], "a").write("connected\n")
    connection.close()' "$d/listener.connections" > "$d/listener.port" &
listener_pid=$!
expect "a listener waits on a loopback port that is no server of the settings" wait_until 10 test -s "$d/listener.port"
listener=$(cat "$d/listener.port")
test_server() { sab "mode=config&name=test_server&host=127.0.0.1&port=${2:-$PORT}&username=$USER_NAME&password=${1:-$USER_PASSWORD}&connections=1${3:+&$3}"; }
stats_idle
logins=$(counter auth_successes)
answer=$(test_server | tee "$d/test-server-ok.json")
expect "t3-server: test_server of the run's news server answers {\"value\":{\"result\":true,\"message\":\"Connection Successful!\"}}" \
  answer_is "$answer" '{"value":{"result":true,"message":"Connection Successful!"}}'
stats_idle
expect "t3-server: the news server counted the login" test "$(( $(counter auth_successes) - logins ))" -ge 1
expect "t3-server: a password of stars with the name of the server is its stored password, and succeeds" \
  answer_is "$(test_server '**********' "$PORT" 'server=127.0.0.1' | tee "$d/test-server-masked.json")" '{"value":{"result":true,"message":"Connection Successful!"}}'
answer=$(test_server wrong-password-for-the-test | tee "$d/test-server-wrong-password.json")
expect "t3-server: a wrong password answers result false and Authentication failed, check username/password." \
  answer_is "$answer" '{"value":{"result":false,"message":"Authentication failed, check username/password."}}'
answer=$(test_server "$USER_PASSWORD" "$listener" | tee "$d/test-server-private.json")
expect "t3-server: a loopback address that is no server of the settings is not tested, and says so" \
  answer_is "$answer" "{\"value\":{\"result\":false,\"message\":\"Server address \\\"127.0.0.1:$listener\\\" is not a public address and not a news server of the settings, so it was not tested.\"}}"
expect "t3-server: nothing connected to it, though the listener was waiting" test "$(lines_of "$d/listener.connections")" = 0
expect "t3-server: no host is The hostname is not set." \
  answer_is "$(sab 'mode=config&name=test_server')" '{"value":{"result":false,"message":"The hostname is not set."}}'
expect "t3-server: neither the password the request gave nor the stored one is in an answer or in the log" \
  test "$(cat "$d"/test-server-*.json "$log" | grep -c -e wrong-password-for-the-test -e "$USER_PASSWORD")" = 0
ask test-server-nzb "$(web_value nzb_key)" "mode=config&name=test_server&host=127.0.0.1&port=$PORT"
expect "t3-server: the NZB key is a 403" refused test-server-nzb

# --- t3-inert: the modes of features fusenet does not have answer what 4.5.4 answers without them
for row in \
  'mode=test_email|{"status":false,"error":"Cannot send, missing required data"}' \
  "mode=test_email&server=127.0.0.1&port=$listener&email_to=a@b.example&email_from=c@d.example|{\"status\":false,\"error\":\"Cannot send, missing required data\"}" \
  'mode=rss_now|{"status":true}' \
  'mode=reset_quota|{"status":true}' \
  'mode=gc_stats|{"value":[]}' \
  'mode=eval_sort&name=%25t&value=Show.S01E02|{"status":false,"error":"not implemented"}' \
  'mode=config&name=regenerate_certs|{"value":false}' \
  'mode=config&name=rss_now|{"status":false,"error":"not implemented"}' \
  'mode=disconnect|{"status":true}' \
  'mode=watched_now|{"status":true}' \
  'mode=status&name=unblock_server&value=x|{"status":true}' \
  'mode=pause_pp|{"status":false,"error":"not implemented"}' \
  'mode=resume_pp|{"status":false,"error":"not implemented"}' \
  'mode=cancel_pp&value=SABnzbd_nzo_nonesuch|{"status":false,"error":"item does not exist"}' \
  'mode=queue&name=delete_nzf&value=SABnzbd_nzo_nonesuch&value2=SABnzbd_nzf_nonesuch|{"status":false,"nzf_ids":[]}'; do
  answer=$(sab "${row%%|*}")
  echo "${row%%|*} -> $answer" >> "$d/modes.txt"
  expect "t3-inert: ${row%%|*} answers ${row#*|}" answer_is "$answer" "${row#*|}"
done
expect "t3-inert: test_email with a server named in the request connected to nothing" test "$(lines_of "$d/listener.connections")" = 0
ask rss-now-nzb "$(web_value nzb_key)" mode=rss_now
expect "t3-inert: the NZB key is a 403 even for a mode that does nothing" refused rss-now-nzb

# --- t3-rotate: set_apikey and set_nzbkey, the last thing this journey does
old_full=$(web_key)
old_nzb=$(web_value nzb_key)
snapshot config-1-before-rotation
expect "the session of the earlier login still opens the UI" session_open
ask set-apikey-nzb "$old_nzb" 'mode=config&name=set_apikey'
expect "t3-rotate: set_apikey with the NZB key is a 403, API Key Incorrect" refused set-apikey-nzb
ask old-full-still "$old_full" mode=queue
expect "t3-rotate: and changed nothing: the file is as it was and the old key opens the API" \
  test "$(cat "$d/old-full-still.status")" = 200 -a "$(cmp "$d/config-1-before-rotation.toml" "$config" && echo same)" = same
expect "t3-rotate: and the session of the earlier login is still open" session_open
answer=$(sab 'mode=config&name=set_apikey' | tee "$d/set-apikey.json")
new_full=$(jq -r .apikey <<< "$answer")
expect "t3-rotate: set_apikey with the full key answers {\"apikey\":<32 hex digits>}, a key that is not the old one" \
  test "$(jq -c 'keys' <<< "$answer")" = '["apikey"]' -a "$(grep -cE '^[0-9a-f]{32}$' <<< "$new_full")" = 1 -a "$new_full" != "$old_full"
expect "t3-rotate: the old key is refused at once, 403 API Key Incorrect" \
  test "$(ask old-full "$old_full" mode=queue; cat "$d/old-full.status")" = 403 -a "$(cat "$d/old-full.body")" = 'API Key Incorrect'
expect "t3-rotate: the new key works, and it is the api_key of the file" \
  test "$(ask new-full "$new_full" mode=queue; cat "$d/new-full.status")" = 200 -a "$(web_key)" = "$new_full" \
    -a "$(sab mode=get_config | jq -r .config.misc.api_key)" = "$new_full"
expect "t3-rotate: the session of the login made before ended: / goes to /login" \
  test "$(curl -s -m 20 -o /dev/null -w '%{http_code} %{redirect_url}' -b "fusenet_session=$session" "$WEB_URL/")" = "303 $WEB_URL/login"
expect "t3-rotate: the password is the same, and logs in again" \
  test "$(curl -s -m 20 -o /dev/null -w '%{http_code}' -d "password=$password" "$WEB_URL/login")" = 303
session=$(curl -si -m 20 -d "password=$password" "$WEB_URL/login" | sed -n 's/^set-cookie: *fusenet_session=\([0-9a-f]*\);.*/\1/Ip' | head -1)
expect "t3-rotate: a login after it gets a session that opens the UI" session_open
ask set-nzbkey-nzb "$old_nzb" 'mode=config&name=set_nzbkey'
expect "t3-rotate: set_nzbkey with the NZB key is a 403" refused set-nzbkey-nzb
answer=$(sab 'mode=config&name=set_nzbkey' | tee "$d/set-nzbkey.json")
new_nzb=$(jq -r .nzbkey <<< "$answer")
expect "t3-rotate: set_nzbkey answers {\"nzbkey\":<32 hex digits>}, new, and it is the nzb_key of the file" \
  test "$(jq -c 'keys' <<< "$answer")" = '["nzbkey"]' -a "$(grep -cE '^[0-9a-f]{32}$' <<< "$new_nzb")" = 1 \
    -a "$new_nzb" != "$old_nzb" -a "$(web_value nzb_key)" = "$new_nzb"
expect "t3-rotate: mode=auth says nzbkey for the new NZB key and badkey for the old one" \
  test "$(curl -s -m 20 "$WEB_URL/api?mode=auth&key=$new_nzb&output=json")$(curl -s -m 20 "$WEB_URL/api?mode=auth&key=$old_nzb&output=json")" \
    = '{"auth":"nzbkey"}{"auth":"badkey"}'
expect "t3-rotate: the full key is the one it was, and the session of the second login ended too" \
  test "$(web_key)" = "$new_full" -a "$(curl -s -m 20 -o /dev/null -w '%{http_code}' -b "fusenet_session=$session" "$WEB_URL/")" = 303
sab mode=warnings > "$d/warnings.json"
expect "t3-rotate: no log line, no line of the server's output and no warning holds a key of the two rotations, old or new" \
  test "$(cat "$log" "$WEB_OUT" "$WEB_ERR" "$d/warnings.json" | grep -cF -e "$old_full" -e "$new_full" -e "$old_nzb" -e "$new_nzb")" = 0
expect "the queue is empty at the end" test "$(sab mode=queue | jq '.queue.slots | length')" = 0
finish
