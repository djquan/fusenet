#!/usr/bin/env bash
# Journey: `fusenet import sabnzbd` and `fusenet import prowlarr` against a running `fusenet serve`
# (feature: serve-import, plan M14). The files are the real ones of fixtures/import/: a
# sabnzbd.ini of SABnzbd 4.5.4 and the backup zip of Prowlarr 3.1.0.5799.
#   - a dry run says what it would do and changes neither the file nor the server;
#   - an import with the config holding other keys lists what it left alone and why, and the
#     server reads the new config at once (it reloads) without losing its own keys;
#   - with --replace, SABnzbd's api_key and nzb_key are the server's, the old key is refused, the
#     categories and servers are there for a SABnzbd client to read (get_cats, get_config), and the
#     web login is SABnzbd's password, hashed;
#   - the Prowlarr import keeps the numbers of the indexers (/api/v1/indexer), makes Prowlarr's key a
#     second full key, and writes the apps with the address they had for Prowlarr;
#   - a second import of each changes neither file, and no key or password is printed or logged;
#   - a zip with a name that climbs out of its folder, and one with a member that claims to be 3 GB,
#     are refused with exit 2 and write nothing, and a dry run makes no folder.
# Needs:
#   scripts/launch.sh --serve
# Writes evidence/serve-import-*/ in the run directory. The server is stopped by cleanup.
#
# usage: scripts/serve-import.sh [run-dir]
set -uo pipefail
here=$(dirname "$0")
. "$here/common.sh"
use_run "${1:-}"
begin serve-import

"$here/doctor.sh" "$RUN" > "$RUN/evidence/doctor-before-serve-import.txt" 2>&1
expect "doctor passes before driving" test $? -eq 0
[ "$WEB_PORT" != 0 ] || { echo "launch with --serve" >&2; exit 2; }

config=$WEB_DIR/config.toml
log=$WEB_DIR/logs/fusenet.log
ini=$ROOT/fixtures/import/sabnzbd/sabnzbd.ini
zip=$ROOT/fixtures/import/prowlarr/prowlarr_backup_v3.1.0.5799_2026.12.06_21.25.36.zip
mode_of() { stat -c %a "$1" 2> /dev/null || stat -f %Lp "$1"; }
sum_of() { shasum -a 256 "$1" | cut -d' ' -f1; }
key_of() { sed -n "s/^$1 = \"\\(.*\\)\"/\\1/p" "$config" | head -1; }
status_of() { sed -n '1s/^HTTP\/[0-9.]* \([0-9]*\).*/\1/p' "$RUN/evidence/$1/stdout.txt"; }
body_of() { sed '1,/^\r\{0,1\}$/d' "$RUN/evidence/$1/stdout.txt"; }
get() { # label, curl args...
  local label=$1
  shift
  "$here/capture.sh" "serve-import-$label" -- curl -si -m 20 "$@" > /dev/null
}
run_import() { # label, args...: `fusenet import ...`, its output kept
  local label=$1
  shift
  "$here/capture.sh" "serve-import-$label" -- "$FUSENET" import "$@" > /dev/null
}
out_of() { cat "$RUN/evidence/serve-import-$1/stdout.txt"; }
err_of() { cat "$RUN/evidence/serve-import-$1/stderr.txt"; }
code_of() { cat "$RUN/evidence/serve-import-$1/exit-code.txt"; }
out_has() { out_of "$1" | grep -qF -- "$2"; }
err_has() { err_of "$1" | grep -qF -- "$2"; }

# Every secret of the two files, in the clear. None may reach any output, log or response.
secrets=(
  0123456789abcdef0123456789abcdef fedcba9876543210fedcba9876543210 hunter2 'ui pass#1'
  'p@ss"w;ord,#x\!'"'"'q' 756920706173732331 7040737322773b6f72642c23785c212771 636166e92070772331
  abcdef0123456789abcdef0123456789 fakeindexerkeyA0000000000000000a fakeindexerkeyB1111111111111111b
  sonarrkey0123456789abcdef0123456 radarrkey0123456789abcdef0123456 lidarrkey0123456789abcdef0123456
)
no_secret_in() { # label...: the stdout and stderr of these commands
  local label secret
  for label in "$@"; do
    for secret in "${secrets[@]}"; do
      cat "$RUN/evidence/serve-import-$label/stdout.txt" "$RUN/evidence/serve-import-$label/stderr.txt" | grep -qF -- "$secret" && return 1
    done
  done
  return 0
}

old_key=$(key_of api_key)
nzb_before=$(key_of nzb_key)
get queue-old-key-before "$WEB_URL/api?mode=queue&apikey=$old_key"
expect "the server's own key opens the API before the import" test "$(status_of serve-import-queue-old-key-before)" = 200

# --- a dry run changes nothing, and says so
before=$(sum_of "$config")
run_import dry-sab sabnzbd "$ini" --config "$config" --dry-run
run_import dry-prowlarr prowlarr "$zip" --config "$config" --dry-run
expect "dry runs exit 0" test "$(code_of dry-sab)$(code_of dry-prowlarr)" = 00
expect "the sabnzbd dry run lists what it would import and what it would not" \
  sh -c "head -1 '$RUN/evidence/serve-import-dry-sab/stdout.txt' | grep -q '^Would import [0-9][0-9]*:' && grep -q '^Not imported' '$RUN/evidence/serve-import-dry-sab/stdout.txt' && tail -1 '$RUN/evidence/serve-import-dry-sab/stdout.txt' | grep -qx 'Dry run: nothing was written.'"
expect "it names a server, a category, a folder and a key, and the reason for a skipped RSS feed" \
  sh -c "grep -q 'server    Primary: news.primary.example.com:563 TLS with 30 connections' '$RUN/evidence/serve-import-dry-sab/stdout.txt' && grep -q 'category  tv' '$RUN/evidence/serve-import-dry-sab/stdout.txt' && grep -q 'setting   complete_dir: from complete_dir: /tmp/fusenet-sab-fixture/complete' '$RUN/evidence/serve-import-dry-sab/stdout.txt' && grep -q 'key       api_key' '$RUN/evidence/serve-import-dry-sab/stdout.txt' && grep -q 'rss feed nzbfeed: fusenet does not read RSS feeds' '$RUN/evidence/serve-import-dry-sab/stdout.txt'"
expect "the prowlarr dry run lists the indexers with their numbers, and says why a torrent indexer stays" \
  sh -c "grep -q 'indexer   Fake Geek: .*id 1 kept' '$RUN/evidence/serve-import-dry-prowlarr/stdout.txt' && grep -q 'indexer   Fake Other: .*id 3 kept' '$RUN/evidence/serve-import-dry-prowlarr/stdout.txt' && grep -q 'indexer   NZBgeek: .*id 4 kept' '$RUN/evidence/serve-import-dry-prowlarr/stdout.txt' && grep -q 'Fake Torznab: a torrent indexer (Torznab)' '$RUN/evidence/serve-import-dry-prowlarr/stdout.txt'"
expect "the config file is byte for byte what it was" test "$(sum_of "$config")" = "$before"
expect "the server was not asked to reload" test -z "$(err_of dry-sab)$(err_of dry-prowlarr)"
expect "no key or password is in a dry run's output" no_secret_in dry-sab dry-prowlarr
no_dir=$RUN/no-such/dir/config.toml
run_import dry-new sabnzbd "$ini" --config "$no_dir" --dry-run
expect "a dry run with no config file makes no file and no folder" test ! -e "$RUN/no-such"

# --- an import into a server that has keys of its own: what differs is left alone and listed
run_import sab-plain sabnzbd "$ini" --config "$config"
expect "the first import exits 0 and the running server reloaded" \
  sh -c "[ \$(cat '$RUN/evidence/serve-import-sab-plain/exit-code.txt') = 0 ] && grep -q 'the running server reloaded; the import is in use' '$RUN/evidence/serve-import-sab-plain/stderr.txt'"
expect "it leaves the server's api_key and says to use --replace" \
  sh -c "grep -q 'api_key: the config has another api_key, which apps may use; run with --replace' '$RUN/evidence/serve-import-sab-plain/stdout.txt'"
expect "the server's api_key is the same, and still opens the API" test "$(key_of api_key)" = "$old_key"
get queue-old-key-kept "$WEB_URL/api?mode=queue&apikey=$old_key"
expect "the old key still opens the API after the reload" test "$(status_of serve-import-queue-old-key-kept)" = 200
get cats-plain "$WEB_URL/api?mode=get_cats&apikey=$old_key&output=json"
expect "the categories SABnzbd had and the server lacked are there, and the server's own are kept" \
  sh -c "body='$RUN/evidence/serve-import-cats-plain/stdout.txt'; for c in audio software 'anime hd' movies tv music; do sed '1,/^\r\{0,1\}\$/d' \$body | jq -e --arg c \"\$c\" '.categories | index(\$c)' > /dev/null || exit 1; done"
expect "the three servers are in the config, the third turned off" \
  sh -c "[ \$(grep -c '^\[\[server\]\]' '$config') = 3 ] && grep -q '^name = \"Old (disabled)\"' '$config' && grep -A8 'Old (disabled)' '$config' | grep -q '^enabled = false'"
expect "the password of a server that SABnzbd stored as !!!encoded!!! is in the file decoded" \
  grep -qF "password = '''p@ss\"w;ord,#x\\!'q'''" "$config"
expect "the config file is still mode 600" test "$(mode_of "$config")" = 600
expect "no key or password is in the output" no_secret_in sab-plain

# --- --replace: SABnzbd's keys and login are the server's
run_import sab-replace sabnzbd "$ini" --config "$config" --replace
sab_key=0123456789abcdef0123456789abcdef
sab_nzb=fedcba9876543210fedcba9876543210
expect "the replacing import exits 0 and reloads the server" \
  sh -c "[ \$(cat '$RUN/evidence/serve-import-sab-replace/exit-code.txt') = 0 ] && grep -q 'the running server reloaded' '$RUN/evidence/serve-import-sab-replace/stderr.txt'"
expect "the config holds SABnzbd's two keys" test "$(key_of api_key)" = "$sab_key" -a "$(key_of nzb_key)" = "$sab_nzb"
expect "the server's feed key is untouched" test -n "$(key_of feed_key)"
get queue-sab-key "$WEB_URL/api?mode=queue&apikey=$sab_key"
get queue-old-key-after "$WEB_URL/api?mode=queue&apikey=$old_key"
get addurl-sab-nzb-key "$WEB_URL/api?mode=addurl&apikey=$sab_nzb"
get queue-sab-nzb-key "$WEB_URL/api?mode=queue&apikey=$sab_nzb"
expect "SABnzbd's api_key opens the API: Sonarr and Radarr keep working unchanged" \
  test "$(status_of serve-import-queue-sab-key)" = 200
expect "the key it replaced is refused at once" test "$(body_of serve-import-queue-old-key-after)" = 'API Key Incorrect'
expect "SABnzbd's nzb_key is level 1: it opens addurl and not queue" \
  test "$(status_of serve-import-addurl-sab-nzb-key)" = 200 -a "$(body_of serve-import-queue-sab-nzb-key)" = 'API Key Incorrect'
get config-servers "$WEB_URL/api?mode=get_config&section=servers&apikey=$sab_key&output=json"
expect "get_config lists the three servers, and no password in the clear" \
  sh -c "b='$RUN/evidence/serve-import-config-servers/stdout.txt'; sed '1,/^\r\{0,1\}\$/d' \$b > /tmp/serve-import-servers.json; [ \$(jq '.config.servers | length' /tmp/serve-import-servers.json) = 3 ] && ! grep -q -e hunter2 -e 'p@ss' /tmp/serve-import-servers.json; r=\$?; rm -f /tmp/serve-import-servers.json; exit \$r"
get login-sab-password --data-urlencode "password=ui pass#1" "$WEB_URL/login"
get login-wrong-password --data-urlencode "password=not the password" "$WEB_URL/login"
expect "SABnzbd's web password logs in to fusenet" test "$(status_of serve-import-login-sab-password)" = 303
expect "a wrong one does not" test "$(status_of serve-import-login-wrong-password)" = 401
expect "the config holds a hash of it, not the password" \
  sh -c "grep -qF 'password_hash = \"pbkdf2-sha256\$600000\$' '$config' && ! grep -q 'ui pass' '$config'"
expect "the folders and limits are in the config" \
  sh -c "grep -q '^complete_dir = \"/tmp/fusenet-sab-fixture/complete\"' '$config' && grep -q '^download_free = \"10GiB\"' '$config' && grep -q '^bandwidth_max = \"50MiB/s\"' '$config' && grep -q '^history_retention = \"number:500\"' '$config'"
expect "no key or password is in the output" no_secret_in sab-replace

# --- the Prowlarr backup
run_import prowlarr prowlarr "$zip" --config "$config"
prowlarr_key=abcdef0123456789abcdef0123456789
expect "the Prowlarr import exits 0 and the server reloaded" \
  sh -c "[ \$(cat '$RUN/evidence/serve-import-prowlarr/exit-code.txt') = 0 ] && grep -q 'the running server reloaded' '$RUN/evidence/serve-import-prowlarr/stderr.txt'"
get v1-indexers -H "X-Api-Key: $sab_key" "$WEB_URL/api/v1/indexer"
expect "/api/v1/indexer lists the indexers with the numbers Prowlarr gave them" \
  sh -c "sed '1,/^\r\{0,1\}\$/d' '$RUN/evidence/serve-import-v1-indexers/stdout.txt' | jq -c '[.[] | [.id, .name]] | sort' | grep -qx '\[\[1,\"Fake Geek\"\],\[3,\"Fake Other\"\],\[4,\"NZBgeek\"\]\]'"
get v1-prowlarr-key -H "X-Api-Key: $prowlarr_key" "$WEB_URL/api/v1/system/status"
get queue-prowlarr-key "$WEB_URL/api?mode=queue&apikey=$prowlarr_key"
expect "Prowlarr's key opens /api/v1 as a second full key" test "$(status_of serve-import-v1-prowlarr-key)" = 200
expect "and the SABnzbd API too" test "$(status_of serve-import-queue-prowlarr-key)" = 200
expect "the three apps are in the config with the address they had for Prowlarr" \
  sh -c "grep -c '^\[\[app\]\]' '$config' | grep -qx 3 && grep -A7 'name = \"Sonarr\"' '$config' | grep -q 'fusenet_url = \"http://127.0.0.1:19696\"' && grep -A7 'name = \"Lidarr\"' '$config' | grep -q 'sync = \"off\"' && grep -A7 'name = \"Radarr 4K\"' '$config' | grep -q 'category = \"movies\"'"
expect "the report says why NZBIndex, the Torznab indexer and Mylar stayed" \
  sh -c "o='$RUN/evidence/serve-import-prowlarr/stdout.txt'; grep -q 'NZBIndex: a NzbIndex indexer, which is not Newznab' \$o && grep -q 'Fake Torznab: a torrent indexer' \$o && grep -q 'Mylar: fusenet connects to Sonarr, Radarr and Lidarr, not to Mylar' \$o"
expect "no key or password is in the output" no_secret_in prowlarr

# --- the same imports again change nothing
after_both=$(sum_of "$config")
run_import again-sab sabnzbd "$ini" --config "$config"
run_import again-prowlarr prowlarr "$zip" --config "$config"
expect "a second import of each exits 0 and says nothing changed" \
  sh -c "[ \$(cat '$RUN/evidence/serve-import-again-sab/exit-code.txt')\$(cat '$RUN/evidence/serve-import-again-prowlarr/exit-code.txt') = 00 ] && head -1 '$RUN/evidence/serve-import-again-sab/stdout.txt' | grep -qx 'Imported 0:' && head -1 '$RUN/evidence/serve-import-again-prowlarr/stdout.txt' | grep -qx 'Imported 0:' && grep -q 'nothing changed in the config file' '$RUN/evidence/serve-import-again-sab/stderr.txt'"
expect "the config file is byte for byte what it was" test "$(sum_of "$config")" = "$after_both"
expect "no secrets.toml was made" test ! -e "$WEB_DIR/secrets.toml"

# --- hostile backups
python3 -I - "$RUN/evil.zip" "$RUN/huge.zip" << 'PY'
import struct, sys, zlib

def stored(entries):
    out, directory = b"", b""
    for name, data, claim in entries:
        crc = zlib.crc32(data) & 0xFFFFFFFF
        size = len(data)
        claimed = claim if claim is not None else size
        n = name.encode()
        offset = len(out)
        out += struct.pack("<IHHHHHIIIHH", 0x04034B50, 20, 0, 0, 0, 0x21, crc, size, claimed, len(n), 0) + n + data
        directory += struct.pack("<IHHHHHHIIIHHHHHII", 0x02014B50, 20, 20, 0, 0, 0, 0x21, crc, size, claimed, len(n), 0, 0, 0, 0, 0, offset) + n
    end = struct.pack("<IHHHHIIH", 0x06054B50, 0, 0, len(entries), len(entries), len(directory), len(out), 0)
    return out + directory + end

open(sys.argv[1], "wb").write(stored([("prowlarr.db", b"x", None), ("../../escaped.txt", b"pwned", None)]))
open(sys.argv[2], "wb").write(stored([("prowlarr.db", b"x", 3_000_000_000)]))
PY
run_import evil prowlarr "$RUN/evil.zip" --config "$config"
run_import huge prowlarr "$RUN/huge.zip" --config "$config"
expect "a zip with a name that climbs out of its folder is refused with exit 2 and the reason" \
  sh -c "[ \$(cat '$RUN/evidence/serve-import-evil/exit-code.txt') = 2 ] && grep -qF 'could be written outside a folder; refusing it' '$RUN/evidence/serve-import-evil/stderr.txt'"
expect "nothing was written outside, and the config is as it was" \
  test ! -e "$RUN/escaped.txt" -a ! -e "$(dirname "$RUN")/escaped.txt" -a "$(sum_of "$config")" = "$after_both"
expect "a member that claims to be 3 GB is refused with exit 2, unread" \
  sh -c "[ \$(cat '$RUN/evidence/serve-import-huge/exit-code.txt') = 2 ] && grep -q 'prowlarr.db in the zip claims to be 3000000000 bytes' '$RUN/evidence/serve-import-huge/stderr.txt'"
expect "no fusenet-import folder is left in the temporary folder by any of these" \
  test -z "$(find "${TMPDIR:-/tmp}" -maxdepth 1 -name 'fusenet-import-*' -newer "$RUN/env.sh" 2> /dev/null)"

# --- the log and the output never held a secret
for secret in "${secrets[@]}"; do
  expect "the server log has no ${secret:0:6}..." sh -c "! grep -qF -- \"\$1\" '$log' '$WEB_OUT' '$WEB_ERR'" _ "$secret"
done
finish
