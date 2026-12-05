#!/usr/bin/env bash
# Journey: post-processing scripts through the real binary and the SABnzbd API with the full key
# (feature: serve-scripts, plan M11; the contract is docs/web-server/research/scripts.md). One
# server, one news server, the post of three files, and these in order:
#   - the file gets [downloads] scripts_dir and script_timeout, and category tv gets a script; the
#     reload takes them; get_scripts lists None and the two runnable scripts, not a file without an
#     execute bit, a hidden one, or a link that leaves the folder;
#   - change_script of a waiting job takes a listed name and None, and answers false, changing
#     nothing, for ../../bin/sh, /bin/sh, the link that leaves the folder and a name not there;
#   - a job added to tv runs probe.sh once its folder is complete: history says Completed, script
#     probe.sh, script_line its last line, and a last Script stage; the script got SABnzbd's eight
#     arguments (the folder, the NZB, the name, "", tv, "", 0, "") and an environment of SAB_* and
#     PATH, HOME, LANG, LC_ALL, TZ only, with no key, no news-server password and no variable the
#     server was started with;
#   - a job added with script=fail.sh fails, and history's fail_message is the script's
#     Exit(2): <last line>, with the folder kept whole;
#   - a job whose script hangs is killed at script_timeout and fails with Timed out after 2 s.
# Needs:
#   scripts/launch.sh --serve --serve-news
# (the default post: a.bin, b.bin and c.bin). Writes evidence/serve-scripts/ in the run directory:
# each answer, the config file after the edit, the probe's arguments and environment.
#
# usage: scripts/serve-scripts.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin serve-scripts

"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-serve-scripts.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
[ "$WEB_PORT" != 0 ] || { echo "launch with --serve --serve-news" >&2; exit 2; }

d=$RUN/evidence/serve-scripts
scripts=$RUN/scripts
probe=$d/probe
mkdir -p "$d" "$scripts" "$probe" "$RUN/elsewhere"
config=$WEB_DIR/config.toml

answer_is() { [ "$(jq -c . <<< "$1")" = "$2" ]; }
add() { # NAME QUERY: adds the post as NAME with QUERY and prints the id
  curl -s -m 20 -H "X-Api-Key: $(web_key)" -F "name=@$RUN/post.nzb;filename=$1.nzb;type=application/x-nzb" \
    "$WEB_URL/api?mode=addfile$2&output=json" | jq -r '.nzo_ids[0] // empty'
}
settled() { # ID: the job is in history, Completed or Failed
  case "$(job_state "$1")" in history:Completed | history:Failed) return 0 ;; *) return 1 ;; esac
}
script_of() { slot_of "$1" | jq -r .script; }

# --- the scripts: probe.sh writes what it got into the evidence, fail.sh and hang.sh end badly
cat > "$scripts/probe.sh" << EOF
#!/bin/sh
out='$probe'
for arg in "\$0" "\$@"; do printf '%s\n' "\$arg"; done > "\$out/args"
ls "\$1" > "\$out/folder"
echo started >> "\$out/starts"
unset PWD out arg
/usr/bin/env -0 > '$probe/env'
echo 'looking at the folder'
echo "imported \$3"
EOF
printf '#!/bin/sh\necho "calling the app"\necho "the app said no" >&2\nexit 2\n' > "$scripts/fail.sh"
printf '#!/bin/sh\necho "waiting on the app"\nexec sleep 300\n' > "$scripts/hang.sh"
printf '#!/bin/sh\nexit 0\n' > "$scripts/readme.txt"
printf '#!/bin/sh\nexit 0\n' > "$scripts/.hidden.sh"
printf '#!/bin/sh\ntouch "%s/evil-ran"\n' "$RUN/elsewhere" > "$RUN/elsewhere/evil.sh"
chmod 755 "$scripts/probe.sh" "$scripts/fail.sh" "$scripts/hang.sh" "$scripts/.hidden.sh" "$RUN/elsewhere/evil.sh"
chmod 644 "$scripts/readme.txt"
ln -s "$RUN/elsewhere/evil.sh" "$scripts/outside.sh"

# --- the file: scripts_dir, script_timeout, and tv's script
downloads_set scripts_dir "\"$scripts\""
downloads_set script_timeout '"2s"'
edit=$config.edit
awk '/^\[/ { in_category = ($0 == "[[category]]") } { print } in_category && $0 == "name = \"tv\"" { print "script = \"probe.sh\"" }' \
  "$config" > "$edit" && cat "$edit" > "$config"
rm -f "$edit"
cp "$config" "$d/config.toml"
expect "the file has scripts_dir, script_timeout = 2s, and script = probe.sh in category tv" \
  test "$(table_value downloads scripts_dir)" = "$scripts" -a "$(table_value downloads script_timeout)" = 2s \
    -a "$(grep -c '^script = "probe.sh"$' "$config")" = 1
expect "the reload is accepted (200)" test "$(reload_web)" = 200

# --- scripts-list: get_scripts
answer=$(sab mode=get_scripts | tee "$d/get-scripts.json")
expect "scripts-list: get_scripts lists None, then fail.sh, hang.sh and probe.sh, and not readme.txt (no execute bit), .hidden.sh, or outside.sh (a link out of the folder)" \
  answer_is "$answer" '{"scripts":["None","fail.sh","hang.sh","probe.sh"]}'
code=$(curl -s -m 20 -o "$d/get-scripts-nzb-key.body" -w '%{http_code}' \
  "$WEB_URL/api?mode=get_scripts&apikey=$(web_value nzb_key)&output=json")
expect "scripts-list: the NZB key is refused (403)" test "$code" = 403

# --- scripts-change: change_script of a job that waits under a paused queue
expect "queue pause answers {\"status\":true}" answer_is "$(sab mode=pause)" '{"status":true}'
job=$(add Script.Waiting '&cat=movies')
expect "a job added to movies gets an id" test -n "$job"
expect "it waits with no script, as movies has none" wait_until 10 test "$(script_of "$job")" = None
answer=$(sab "mode=change_script&value=$job&value2=probe.sh" | tee "$d/change-script-probe.json")
expect "scripts-change: a listed name answers {\"status\":true}" answer_is "$answer" '{"status":true}'
expect "scripts-change: the queue says probe.sh" test "$(script_of "$job")" = probe.sh
for refused in ../../bin/sh /bin/sh outside.sh readme.txt missing.sh; do
  answer=$(sab "mode=change_script&value=$job" -G --data-urlencode "value2=$refused")
  expect "scripts-change: $refused answers {\"status\":false}" answer_is "$answer" '{"status":false}'
  expect "scripts-change: and the queue still says probe.sh" test "$(script_of "$job")" = probe.sh
done
answer=$(sab "mode=change_script&value=$job&value2=None")
expect "scripts-change: None answers {\"status\":true}" answer_is "$answer" '{"status":true}'
expect "scripts-change: and the queue says None" test "$(script_of "$job")" = None
expect "the waiting job is deleted" test "$(sab "mode=queue&name=delete&value=$job" | jq -r .status)" = true
expect "queue resume answers {\"status\":true}" answer_is "$(sab mode=resume)" '{"status":true}'

# --- scripts-run: a job in tv runs probe.sh
name=Script.Journey.S01E01
id=$(add "$name" '&cat=tv')
expect "a job added to tv gets an id" test -n "$id"
expect "its slot says script probe.sh, which tv gives it" test "$(script_of "$id")" = probe.sh
expect "scripts-run: the job ends in history" wait_until 60 settled "$id"
slot_of "$id" > "$d/run-slot.json"
folder=$WEB_COMPLETE/tv/$name
expect "scripts-run: history says Completed, script probe.sh, script_line \"imported $name\"" \
  test "$(jq -r '[.status, .script, .script_line] | join("|")' "$d/run-slot.json")" = "Completed|probe.sh|imported $name"
expect "scripts-run: the last stage is Script, with the same line" \
  test "$(jq -c '.stage_log[-1]' "$d/run-slot.json")" = "{\"name\":\"Script\",\"actions\":[\"imported $name\"]}"
expect "scripts-run: history has no script_log, as 4.5.4 keeps it out of the API" \
  test "$(jq 'has("script_log")' "$d/run-slot.json")" = false
expect "scripts-run: the folder holds the post's files, byte for byte" tree_equals_expected "$folder"
expect "scripts-run: the script ran once, and saw the folder with the post's three files in it" \
  test "$(lines_of "$probe/starts")" = 1 -a "$(tr '\n' ' ' < "$probe/folder")" = 'a.bin b.bin c.bin '
expect "scripts-run: its arguments are SABnzbd's eight: the folder, the NZB, the name, \"\", tv, \"\", 0, \"\"" \
  test "$(tail -n +2 "$probe/args" | tr '\n' '|')" = "$folder|$name.nzb|$name||tv||0||"
expect "scripts-run: argv[0] is the script in scripts_dir" test "$(head -1 "$probe/args")" = "$(cd "$scripts" && pwd -P)/probe.sh"
tr '\0' '\n' < "$probe/env" > "$d/probe-env.txt"
names=$(cut -d= -f1 "$d/probe-env.txt" | grep -v '^SAB_' | LC_ALL=C sort | tr '\n' ' ')
expect "scripts-run: besides SAB_* it got only names of PATH HOME LANG LC_ALL TZ ($names)" \
  sh -c 'for n in $1; do case " PATH HOME LANG LC_ALL TZ " in *" $n "*) ;; *) exit 1 ;; esac; done' _ "$names"
expect "scripts-run: SAB_NZO_ID, SAB_CAT, SAB_COMPLETE_DIR and SAB_SCRIPT say the job" \
  test "$(grep -E '^SAB_(NZO_ID|CAT|COMPLETE_DIR|SCRIPT)=' "$d/probe-env.txt" | LC_ALL=C sort | tr '\n' '|')" \
    = "SAB_CAT=tv|SAB_COMPLETE_DIR=$folder|SAB_NZO_ID=$id|SAB_SCRIPT=probe.sh|"
secrets_in() { # FILE: how many of the server's keys and the news server's password it holds
  grep -cF -e "$(web_key)" -e "$(web_value nzb_key)" -e "$(web_value feed_key)" -e verify-pw "$1"
}
expect "scripts-run: no key and no news-server password is in its environment or its arguments" \
  test "$(secrets_in "$d/probe-env.txt")" = 0 -a "$(secrets_in "$probe/args")" = 0
expect "scripts-run: the server's log has the script's line and no environment" \
  sh -c "grep -q 'a script ended' '$WEB_DIR/logs/fusenet.log' && ! grep -q SAB_COMPLETE_DIR '$WEB_DIR/logs/fusenet.log'"

# --- scripts-fail: a script that exits 2 fails the job
id=$(add Script.Fails '&cat=movies&script=fail.sh')
expect "a job added with script=fail.sh gets an id" test -n "$id"
expect "scripts-fail: the job ends in history" wait_until 60 settled "$id"
slot_of "$id" > "$d/fail-slot.json"
expect "scripts-fail: history says Failed, fail_message and script_line \"Exit(2): the app said no\"" \
  test "$(jq -r '[.status, .fail_message, .script_line] | join("|")' "$d/fail-slot.json")" = "Failed|Exit(2): the app said no|Exit(2): the app said no"
expect "scripts-fail: its storage is the job's folder in movies" \
  test "$(jq -r .storage "$d/fail-slot.json")" = "$WEB_COMPLETE/movies/Script.Fails"
expect "scripts-fail: the folder holds the post's files, byte for byte" tree_equals_expected "$WEB_COMPLETE/movies/Script.Fails"

# --- scripts-timeout: a script that hangs is killed at script_timeout
id=$(add Script.Hangs '&cat=movies&script=hang.sh')
expect "a job added with script=hang.sh gets an id" test -n "$id"
expect "scripts-timeout: the job ends in history" wait_until 60 settled "$id"
slot_of "$id" > "$d/hang-slot.json"
expect "scripts-timeout: history says Failed, \"Timed out after 2 s: waiting on the app\"" \
  test "$(jq -r '[.status, .fail_message] | join("|")' "$d/hang-slot.json")" = "Failed|Timed out after 2 s: waiting on the app"
expect "the link out of the folder never ran" test ! -e "$RUN/elsewhere/evil-ran"

finish
