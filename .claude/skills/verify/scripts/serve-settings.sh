#!/usr/bin/env bash
# Journey: the Settings and System pages of `fusenet serve` in a real browser, against the real
# binary and a real news server (feature: serve-settings, plan M8). Headless Chrome, driven by
# crates/fusenet-cli/tests/browser/drive.mjs (Node 22, no packages), and curl for what a person
# cannot see:
#   - every page loads with its tabs and no CSP violation or script error;
#   - News servers: the test server is listed with its password as the mask; Test server logs in
#     with the stored password; a save changes config.toml and keeps the comment in it; an invalid
#     port is refused on its field and writes nothing; a hostile name is text;
#   - Categories: pp, priority and Newznab categories saved; a category added and deleted; the
#     default category cannot be deleted; a category's folder set to a full path outside the
#     finished folder (a folder that is not there is refused on its field, the card says where
#     files land, set_config still refuses a full path), a job added to it published there with
#     history's storage that path and the post byte for byte, and history delete with del_files
#     taking the job's folder and leaving the category's;
#   - Downloads: the speed limit saved and read back by the SABnzbd API; an invalid size refused
#     with the file's words;
#   - Security: a new feed key replaces the old one and the browser stays signed in; a new password
#     works for a new login and the old one does not; no password, hash or key is on any other page;
#   - System: version, folders, disks and the news server's statistics; Log (the server's own lines
#     and the line of a job's life, the level filter, Download log as a file) and Orphans;
#   - Import: a sabnzbd.ini chosen in the file picker, the two lists, Import, and the server it brought.
# A machine with no Chrome or no Node 22 says SKIP. Needs:
#   scripts/launch.sh --serve --serve-news
# Writes evidence/serve-settings/ in the run directory (result.txt, browser.txt, the screenshots
# <page>-<desktop|phone>-<light|dark>.png, problems.json) and copies the screenshots to
# target/verify-evidence/m8-settings/.
#
# usage: scripts/serve-settings.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
. "$here/browser.sh"
use_run "${1:-}"
begin serve-settings

"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-serve-settings.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
[ "$WEB_PORT" != 0 ] || { echo "launch with --serve --serve-news" >&2; exit 2; }

d=$RUN/evidence/serve-settings
mkdir -p "$d"
if ! browser_start 1280 800 light 2> "$d/browser-start.txt"; then
  echo "SKIP  there is no browser to drive: $(cat "$d/browser-start.txt")" | tee -a "$RESULT"
  finish
fi
trap browser_stop EXIT
echo "browser: $BROWSER_VERSION" > "$d/browser.txt"

config=$WEB_DIR/config.toml
password=journey-password-1
key=$(web_key)
printf '%s\n' "$password" | "$FUSENET" auth set-password --config "$config" > "$d/set-password.txt" 2>&1
expect "auth set-password sets the password of the running server" grep -q 'running server reloaded' "$d/set-password.txt"

# A comment of the user's, which every save below must keep.
sed -i '1i # my settings, kept by every save' "$config"
curl -s -m 20 -X POST -H "X-Api-Key: $key" "$WEB_URL/native/v1/reload" > /dev/null
expect "the file with a comment is read again" test "$(curl -s -m 20 -H "X-Api-Key: $key" "$WEB_URL/native/v1/status" | jq -r .engine.running)" = true

login() { # PASSWORD: a curl session, as its cookie value
  curl -si -m 20 -H "Origin: $WEB_URL" --data-urlencode "password=$1" "$WEB_URL/login" |
    sed -n 's/^set-cookie: *fusenet_session=\([0-9a-f]*\);.*/\1/Ip' | head -1
}
page() { curl -s -m 20 -b "fusenet_session=$1" "$WEB_URL$2"; } # SESSION PATH
session=$(login "$password")
expect "a curl session works" test -n "$session"

expect "the login page loads" b_goto "$WEB_URL/login"
b_eval "document.querySelector('#password').value = '$password'; document.querySelector('form').requestSubmit(); true" > /dev/null
expect "the right password lands on Home" b_wait "location.pathname === '/'" 15

# --- every page, with its tabs
for path in /settings/servers /settings/categories /settings/downloads /settings/security /settings/apps /settings/import /system/status /system/library /system/storage /system/log /system/orphans; do
  expect "$path loads in the browser" b_goto "$WEB_URL$path"
  expect "$path has its tabs, one of them the current page" \
    test "$(b_eval "document.querySelectorAll('.tabs a').length >= 3 && document.querySelectorAll('.tabs a[aria-current=page]').length === 1")" = true
done

# --- News servers
expect "the servers page loads" b_goto "$WEB_URL/settings/servers"
expect "the test server is listed, in use" test "$(b_eval "document.querySelector('#server-0 .chip--on').textContent")" = 'On'
expect "its password field holds the mask and not the password" \
  test "$(b_eval "document.querySelector('#s0-password').value")" = '**********'
expect "no news server password is anywhere in the page" test "$(page "$session" /settings/servers | grep -c 'verify-pw')" = 0
expect "the page is a list: the form of the server and the form to add are shut" \
  test "$(b_eval "[document.querySelector('#s0-host'), document.querySelector('#snew-host')].map((e) => e.checkVisibility()).join(' ')")" = 'false false'
expect "the row says its connections, priority and the bytes it sent" \
  test "$(b_eval "Array.from(document.querySelectorAll('#server-0 .item-facts dt')).map((e) => e.textContent).join(',')")" = 'Connections,Priority,Today,This week,In total'
b_click "#server-0 .item-edit-box > summary" > /dev/null
expect "Edit opens that server's form, and not the form to add" \
  test "$(b_eval "[document.querySelector('#s0-host'), document.querySelector('#snew-host')].map((e) => e.checkVisibility()).join(' ')")" = 'true false'
b_click "#server-0 form button[hx-post\$='/test']" > /dev/null
expect "Test connection logs in with the stored password, in place" \
  b_wait "document.querySelector('#test-s0').textContent.includes('Connected and logged in')" 20
b_eval "document.querySelector('#s0-connections').value = '2'; document.querySelector('#server-0 form[action\$=\"/save\"]').requestSubmit(); true" > /dev/null
expect "Save goes back to the page with the note" b_wait "document.querySelector('[data-done]') !== null && document.querySelector('.alert--ok') !== null" 15
expect "config.toml says connections = 2" grep -q '^connections = 2' "$config"
expect "the comment of the user is still the first line" test "$(head -1 "$config")" = '# my settings, kept by every save'
expect "the password in config.toml is as it was" grep -q 'password = "verify-pw"' "$config"
expect "the engine took the new count with no restart (the status still shows it running)" \
  test "$(curl -s -m 20 -H "X-Api-Key: $key" "$WEB_URL/native/v1/status" | jq -r .engine.running)" = true

before=$(cat "$config")
b_eval "document.querySelector('#s0-port').value = 'http'; document.querySelector('#server-0 form[action\$=\"/save\"]').requestSubmit(); true" > /dev/null
expect "a port that is no number is refused on its field" \
  b_wait "document.querySelector('#s0-port-note.field-error') !== null" 15
expect "with a sentence that says what a port is" \
  test "$(b_eval "document.querySelector('#s0-port-note').textContent")" = 'The port is a number from 1 to 65535.'
expect "nothing was written" test "$(cat "$config")" = "$before"
expect "the form that was refused comes back open, with the cursor on the port" \
  test "$(b_eval "document.querySelector('#s0-host').checkVisibility() + ' ' + document.activeElement.id")" = 'true s0-port'

# --- Categories
expect "the categories page loads" b_goto "$WEB_URL/settings/categories"
expect "the default category is first, is called Default, and has no Delete" \
  test "$(b_eval "document.querySelector('#categories .item .item-name').textContent + ' ' + document.querySelectorAll('#category-default button[hx-post]').length")" = 'Default 0'
b_eval "document.querySelector('#c0-pp').value = '2'; document.querySelector('#c0-priority').value = 'high'; document.querySelector('#c0-newznab').value = '5000, 5040'; document.querySelector('#category-0 form[action\$=\"/save\"]').requestSubmit(); true" > /dev/null
expect "the first category is saved" b_wait "document.querySelector('[data-done]') !== null" 15
expect "its pp, priority and Newznab categories are in config.toml" \
  test "$(python3 -I -c 'import sys, tomllib; c = tomllib.load(open(sys.argv[1], "rb"))["category"][0]; print(c["pp"], c["priority"], c["newznab"])' "$config")" = "2 high [5000, 5040]"
expect "the SABnzbd API lists it" test "$(sab mode=get_cats | jq -r '.categories | index("tv") != null')" = true
expect "the comment is still there" test "$(head -1 "$config")" = '# my settings, kept by every save'

# --- A category's folder as a full path
books=$RUN/media/books
mkdir -p "$books"
expect "the categories page loads again" b_goto "$WEB_URL/settings/categories"
expect "the card of a relative folder says where its files land: below the finished folder" \
  test "$(b_eval "document.querySelector('#category-0 .item-facts code').textContent")" = "$WEB_COMPLETE/tv"
before=$(cat "$config")
b_eval "document.querySelector('#c0-dir').value = '$RUN/media/not-there'; document.querySelector('#category-0 form[action\$=\"/save\"]').requestSubmit(); true" > /dev/null
expect "a full path that is not there is refused on its field" \
  b_wait "document.querySelector('#c0-dir-note.field-error') !== null && document.querySelector('#c0-dir-note').textContent.includes('There is no folder at $RUN/media/not-there')" 15
expect "and nothing was written" test "$(cat "$config")" = "$before"
b_goto "$WEB_URL/settings/categories" > /dev/null
b_eval "document.querySelector('#c0-dir').value = '$WEB_DIR'; document.querySelector('#category-0 form[action\$=\"/save\"]').requestSubmit(); true" > /dev/null
expect "fusenet's own data directory is refused on its field" \
  b_wait "document.querySelector('#c0-dir-note.field-error') !== null && document.querySelector('#c0-dir-note').textContent.includes('data folder')" 15
b_goto "$WEB_URL/settings/categories" > /dev/null
b_eval "document.querySelector('#c0-dir').value = '$books'; document.querySelector('#category-0 form[action\$=\"/save\"]').requestSubmit(); true" > /dev/null
expect "a full path that is a folder fusenet can write to is saved" b_wait "document.querySelector('[data-done]') !== null" 15
expect "config.toml has it as the category's dir" \
  test "$(python3 -I -c 'import sys, tomllib; print(tomllib.load(open(sys.argv[1], "rb"))["category"][0]["dir"])' "$config")" = "$books"
expect "the write probe left nothing in the folder" test -z "$(ls -A "$books")"
expect "the card says the files land there" \
  test "$(b_eval "document.querySelector('#category-0 .item-facts code').textContent")" = "$books"
expect "set_config still refuses a full path, and the file is as it was" \
  test "$(sab 'mode=set_config&section=categories&name=tv&dir=/tmp' | jq -c .)" = '{"status":false,"error":"invalid value"}' -a "$(grep -c "^dir = \"$books\"" "$config")" = 1

name=Landed.In.Books
curl -s -m 30 -H "X-Api-Key: $key" -F "name=@$RUN/post.nzb;filename=$name.nzb;type=application/x-nzb" \
  "$WEB_URL/api?mode=addfile&cat=tv&nzbname=$name&output=json" > "$d/add-in-books.json"
id=$(jq -r '.nzo_ids[0] // empty' "$d/add-in-books.json")
expect "a job is added to the category" test -n "$id"
expect "it completes" wait_until 90 state_is "$id" history:Completed
slot_of "$id" > "$d/slot-in-books.json"
expect "history's storage is the full path of the category's folder and the job's name" \
  test "$(jq -r .storage "$d/slot-in-books.json")" = "$books/$name" -a "$(jq -r .name "$d/slot-in-books.json")" = "$name"
expect "the folder is the post, byte for byte" tree_equals_expected "$books/$name"
expect "nothing went below the finished folder, and no work directory is left" \
  test ! -e "$WEB_COMPLETE/tv/$name" -a -z "$(ls -A "$WEB_WORK")"
sab "mode=history&name=delete&value=$id&del_files=1" > "$d/delete-in-books.json"
expect "history delete with del_files takes the job's folder and not the category's" \
  test "$(jq -c . "$d/delete-in-books.json")" = '{"status":true}' -a ! -e "$books/$name" -a -d "$books"

expect "the categories page loads for the folder to go back" b_goto "$WEB_URL/settings/categories"
b_eval "document.querySelector('#c0-dir').value = 'tv'; document.querySelector('#category-0 form[action\$=\"/save\"]').requestSubmit(); true" > /dev/null
expect "a relative folder is saved again" b_wait "document.querySelector('[data-done]') !== null" 15
expect "and it is below the finished folder" \
  test "$(b_eval "document.querySelector('#category-0 .item-facts code').textContent")" = "$WEB_COMPLETE/tv"

HOSTILE='<img src=x onerror="window.__xss=1">'
expect "the form to add a category is shut until its button" \
  test "$(b_eval "document.querySelector('#cnew-name').checkVisibility()")" = false
b_click "#category-new > summary" > /dev/null
expect "the button opens it" test "$(b_eval "document.querySelector('#cnew-name').checkVisibility()")" = true
b_eval "document.querySelector('#cnew-name').value = $(jq -nc --arg n "$HOSTILE" '$n'); document.querySelector('#cnew-newznab').value = '2000'; document.querySelector('#category-new form').requestSubmit(); true" > /dev/null
expect "a category named with markup is added" b_wait "document.querySelector('[data-done]') !== null" 15
expect "its name is the heading's text and no element" \
  test "$(b_eval "Array.from(document.querySelectorAll('#categories .item-name')).map((e) => e.textContent).includes($(jq -nc --arg n "$HOSTILE" '$n')) && document.querySelectorAll('img').length === 0 && window.__xss === undefined")" = true
last=$(python3 -I -c 'import sys, tomllib; print(len(tomllib.load(open(sys.argv[1], "rb"))["category"]) - 1)' "$config")
b_click "#category-$last button[hx-post\$='/delete']" > /dev/null
b_confirm
expect "Delete (the page's dialog says yes) takes it away" \
  b_wait "document.querySelectorAll('#categories .item').length === $((last + 1))" 15

# --- Downloads
expect "the downloads page loads" b_goto "$WEB_URL/settings/downloads"
b_eval "document.querySelector('#d-rate_limit').value = '50MB/s'; document.querySelector('#d-download_free').value = '10GB'; document.querySelector('form[action\$=\"/downloads/save\"]').requestSubmit(); true" > /dev/null
expect "the downloads form is saved" b_wait "document.querySelector('[data-done]') !== null" 15
expect "rate_limit and download_free are in config.toml" \
  test "$(grep -c -E '^(rate_limit = "50MB/s"|download_free = "10GB")' "$config")" = 2
expect "the SABnzbd API reads the speed limit the page wrote" \
  test "$(sab mode=queue | jq -r '.queue.speedlimit_abs')" = 50000000
before_untouched=$(cat "$config")
b_goto "$WEB_URL/settings/downloads" > /dev/null
b_eval "document.querySelector('form[action\$=\"/downloads/save\"]').requestSubmit(); true" > /dev/null
expect "a save of the form nobody touched is saved" b_wait "document.querySelector('[data-done]') !== null" 15
expect "and leaves config.toml byte for byte as it was" test "$(cat "$config")" = "$before_untouched"
b_eval "document.querySelector('#d-download_free').value = 'lots'; document.querySelector('form[action\$=\"/downloads/save\"]').requestSubmit(); true" > /dev/null
expect "a size that is none is refused on its field in words, with no backtick" \
  b_wait "document.querySelector('#d-download_free-note.field-error')?.textContent === 'Write a size like 10GB.'" 15
expect "and config.toml still says 10GB" grep -q '^download_free = "10GB"' "$config"
b_goto "$WEB_URL/settings/downloads" > /dev/null
b_eval "document.querySelector('#d-rate_limit').value = ''; document.querySelector('#d-download_free').value = ''; document.querySelector('form[action\$=\"/downloads/save\"]').requestSubmit(); true" > /dev/null
expect "emptied fields take their keys out" b_wait "document.querySelector('[data-done]') !== null" 15
expect "config.toml has neither" test "$(grep -c -E '^(rate_limit|download_free)' "$config")" = 0

# --- Security
expect "the security page loads" b_goto "$WEB_URL/settings/security"
feed=$(web_value feed_key)
expect "the page shows the feed key" test "$(b_eval "document.querySelector('#keys').textContent.includes('$feed')")" = true
expect "no other page shows a key, the password or its hash" \
  test "$(for p in /settings/servers /settings/categories /settings/downloads /system/status; do page "$session" "$p"; done | grep -c -E "$feed|$key|verify-pw|$password|pbkdf2-sha256")" = 0
b_click "#keys form[action\$='/rotate/feed'] button" > /dev/null
b_confirm
expect "a new feed key (the page's dialog says yes) is shown, and the browser is still signed in" \
  b_wait "!document.querySelector('#keys').textContent.includes('$feed') && location.pathname === '/settings/security'" 15
expect "config.toml has another feed key" test "$(web_value feed_key)" != "$feed"
expect "the old session of curl ended with it" test "$(curl -s -m 20 -o /dev/null -w '%{http_code}' -b "fusenet_session=$session" "$WEB_URL/queue")" = 303
# The key rotation already shows Saved. Only the new page has a blank password field.
new_password='a brand new password 7'
b_eval "document.querySelector('#pw-current').value = '$password'; document.querySelector('#pw-new').value = '$new_password'; document.querySelector('#pw-confirm').value = '$new_password'; document.querySelector('#password form').requestSubmit(); true" > /dev/null
expect "the password form is saved and the browser stays in" b_wait "document.querySelector('[data-done]') !== null && document.querySelector('#pw-new')?.value === ''" 20
expect "the old password no longer logs in" test -z "$(login "$password")"
session=$(login "$new_password")
expect "the new password does" test -n "$session"
expect "config.toml holds a hash and not the password" \
  test "$(grep -c "$new_password" "$config")" = 0 -a "$(grep -c '^password_hash = "pbkdf2-sha256' "$config")" = 1

# --- System
expect "the system page loads" b_goto "$WEB_URL/system/status"
expect "it says the version of the server" \
  test "$(b_eval "document.querySelector('.readout dd').textContent")" = "$(curl -s -m 20 -H "X-Api-Key: $(web_key)" "$WEB_URL/native/v1/status" | jq -r .version)"
expect "it says where the data folder and the config file are" \
  test "$(b_eval "document.querySelector('#status').textContent.includes('$WEB_DIR') && document.querySelector('#status').textContent.includes('$config')")" = true
expect "it shows both disks" test "$(b_eval "document.querySelectorAll('#status progress').length")" = 2
expect "it lists the news server once in usage" \
  test "$(b_eval "document.querySelectorAll('#servers > .table-wrap tbody tr').length")" = 1
expect "article delivery lists the same server once" \
  test "$(b_eval "(() => {
    const server = document.querySelector('#servers > .table-wrap tbody th').firstChild.textContent.trim();
    const names = document.querySelectorAll('#delivery tbody th');
    return server.length > 0 && names.length === 1 && names[0].textContent.trim() === server;
  })()")" = true

# --- Library health
library="$RUN/health-library"
mkdir -p "$library/Unmatched"
printf 'local video' > "$library/Unmatched/mystery.mkv"
expect "the library root form loads" b_goto "$WEB_URL/settings/import"
b_eval "const form = document.querySelector('.library-roots form'); form.elements.path.value = $(jq -Rn --arg path "$library" '$path'); form.requestSubmit(); true" > /dev/null
expect "the library root is registered" b_wait "document.querySelector('.library-root .root-path')?.textContent.includes('health-library')" 15
expect "library health opens" b_goto "$WEB_URL/system/library"
b_click ".library-root a[href*='root=']" > /dev/null
expect "the selected root has one unrecognized video and an import preview" \
  b_wait "document.querySelector('#check')?.innerText.includes('Unrecognized') && document.querySelector('#check')?.innerText.includes('mystery.mkv') && !!document.querySelector('#check form[action$=\"/settings/library/preview\"]')" 15
expect "checking the library leaves the video alone" test "$(cat "$library/Unmatched/mystery.mkv")" = 'local video'

# --- Storage
expect "storage opens" b_goto "$WEB_URL/system/storage"
expect "the forecast shows disk space and no leftover after the completed job" \
  test "$(b_eval "!!document.querySelector('#forecast') && !!document.querySelector('#disk-space progress') && document.querySelector('#cleanup data')?.value === '0'")" = true
b_click "#folders a[href*='folders=1']" > /dev/null
expect "the folder sizes include the new library" \
  b_wait "Array.from(document.querySelectorAll('#folders dd')).some(row => row.innerText.includes('health-library') && !!row.querySelector('data') && !!row.querySelector('a[href*=root]'))" 15

# --- Log, Orphans and Import
expect "the log page loads" b_goto "$WEB_URL/system/log"
expect "it shows the server's own start line" \
  test "$(b_eval "document.querySelector('#log-lines').textContent.includes('listening')")" = true
expect "it shows a job's life: the lines the dispatcher wrote for a job that completed" \
  test "$(b_eval "document.querySelector('#log-lines').textContent.includes('job completed')")" = true
b_eval "const s = document.getElementById('log-level'); s.value = 'error'; s.dispatchEvent(new Event('change', { bubbles: true })); true" > /dev/null
expect "the level filter hides every line that is not an error" \
  test "$(b_eval "Array.from(document.querySelectorAll('#log-lines li:not([hidden])')).every((li) => li.dataset.level === 'error')")" = true
curl -s -m 20 -D "$d/log-download.headers" -o "$d/log-download.txt" -b "fusenet_session=$session" "$WEB_URL/system/log/download"
expect "Download log is the file fusenet.log" grep -qi '^content-disposition: attachment; filename="fusenet.log"' "$d/log-download.headers"
expect "the download holds no key or password" \
  test "$(grep -c -E "$feed|$key|$password|$new_password|pbkdf2-sha256" "$d/log-download.txt")" = 0
expect "the orphans page says there is none" b_goto "$WEB_URL/system/orphans"
expect "no folder is left over after the jobs of this journey" \
  test "$(b_eval "document.querySelector('#orphans').textContent.includes('0 leftover folders')")" = true

expect "the import page loads" b_goto "$WEB_URL/settings/import"
b_files "#import-file" "[\"$ROOT/fixtures/import/sabnzbd/sabnzbd.ini\"]" > /dev/null
b_click "#import-form button[type=submit]" > /dev/null
expect "the ini is read and its two lists are shown" \
  b_wait "document.querySelector('#import-preview h3 ~ h3') !== null && document.querySelector('#import-preview').textContent.includes('Would import')" 20
expect "nothing is written by the preview" test "$(grep -c 'news.primary.example.com' "$config")" = 0
b_shot "$d/import-preview.png" > /dev/null
b_click "#import-preview button.btn--primary" > /dev/null
expect "Import says what it brought" \
  b_wait "document.querySelector('#import-done h3')?.textContent.startsWith('Imported ')" 30
expect "the server of the ini is in config.toml and the upload is gone" \
  test "$(grep -c 'news.primary.example.com' "$config")" = 1 -a "$(ls "$WEB_DIR/import" | wc -l)" = 0

# --- the screenshots: every page, desktop and phone, light and dark
shots=$d
for scheme in light dark; do
  b_scheme "$scheme" > /dev/null
  for size in "desktop 1280 800 false" "phone 390 844 true"; do
    read -r label w h mobile <<< "$size"
    b_viewport "$w" "$h" "$mobile" > /dev/null
    for page in servers categories downloads security; do
      b_goto "$WEB_URL/settings/$page" > /dev/null
      b_shot "$shots/settings-$page-$label-$scheme.png" > /dev/null
    done
    b_goto "$WEB_URL/system/status" > /dev/null
    b_shot "$shots/system-$label-$scheme.png" > /dev/null
  done
done
b_viewport 1280 800 false > /dev/null
expect "the twenty screenshots were written" test "$(ls "$shots"/settings-*.png "$shots"/system-*.png | wc -l)" = 20
mkdir -p "$ROOT/target/verify-evidence/m8-settings"
cp "$shots"/settings-*.png "$shots"/system-*.png "$ROOT/target/verify-evidence/m8-settings/"
list_shots servers "$WEB_URL/settings/servers" "#server-0 .item-edit-box" "#server-new" "$ROOT/target/verify-evidence/settings-lists"
list_shots categories "$WEB_URL/settings/categories" "#category-0 .item-edit-box" "#category-new" "$ROOT/target/verify-evidence/settings-lists"
expect "the twenty-four screenshots of the Servers and Categories lists were written" \
  test "$(ls "$ROOT/target/verify-evidence/settings-lists"/servers-*.png "$ROOT/target/verify-evidence/settings-lists"/categories-*.png | wc -l)" = 24

# --- nothing went wrong in the page
b_problems > "$d/problems.json"
expect "no CSP violation in any page of the journey" test "$(jq -c .csp "$d/problems.json")" = '[]'
expect "no script error in any page of the journey" test "$(jq -c .errors "$d/problems.json")" = '[]'
expect "no native alert, confirm or prompt opened: the page asks in its own dialog" test "$(jq -c .dialogs "$d/problems.json")" = '[]'
expect "the only console errors are the refusals of a form with a wrong value (422)" \
  test "$(jq -r '[.console[] | select(contains("status of 422") | not)] | length' "$d/problems.json")" = 0
finish
