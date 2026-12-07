#!/usr/bin/env bash
# Makes fixtures/import/sabnzbd/sabnzbd.ini with a real SABnzbd 4.5.4 (the Ubuntu `sabnzbdplus`
# package): it starts SABnzbd on a throwaway folder, sets what a person would through its own API,
# and stops it. Every key, password and address in the file is a test value.
#
#   scripts/import-fixtures/make-sabnzbd.sh fixtures/import/sabnzbd/sabnzbd.ini
#
# Two things are not SABnzbd's own work. SABnzbd writes the machine's host name into `host_whitelist`,
# so the script rewrites it to `box1`, the name the other SABnzbd fixtures use. SABnzbd 4.5.4 writes every password in the clear, though it
# still reads the `!!!encoded!!!` form that older versions wrote, so the three passwords below are
# written the old way with SABnzbd's own `sabnzbd.config.encode_password`, as an older SABnzbd's
# file would have them. Needs /usr/bin/python3 with SABnzbd's modules (`python3-cherrypy3` and the
# rest of what sabnzbdplus depends on) and `curl`.
set -euo pipefail
out=${1:?usage: make-sabnzbd.sh OUT_FILE}
out=$(cd "$(dirname "$out")" && pwd)/$(basename "$out")
work=/tmp/fusenet-sab-fixture
port=18091
api_key=0123456789abcdef0123456789abcdef
nzb_key=fedcba9876543210fedcba9876543210

rm -rf "$work"
mkdir -p "$work/scripts" "$work/watch"
printf '#!/bin/sh\nexit 0\n' > "$work/scripts/notify.sh"
chmod +x "$work/scripts/notify.sh"
sabnzbdplus -f "$work/sabnzbd.ini" -s "127.0.0.1:$port" -b 0 --disable-file-log --console > "$work/run.log" 2>&1 &
sab=$!
trap 'kill "$sab" 2> /dev/null || true; rm -rf "$work"' EXIT
for _ in $(seq 60); do
  curl -fs -m 2 "http://127.0.0.1:$port/api?mode=version" > /dev/null && break
  sleep 1
done

key=$(sed -n 's/^api_key = //p' "$work/sabnzbd.ini")
set_config() { # key=value ...: mode=set_config with these parameters, urlencoded
  local args=() kv
  for kv in "$@"; do args+=(--data-urlencode "$kv"); done
  curl -fsS -o /dev/null "http://127.0.0.1:$port/api" --data-urlencode "apikey=$key" \
    --data-urlencode output=json --data-urlencode mode=set_config "${args[@]}"
}
set_config section=misc keyword=api_key "value=$api_key"
key=$api_key
set_config section=misc keyword=nzb_key "value=$nzb_key"

for pair in script_dir="$work/scripts" "complete_dir=$work/complete" "download_dir=$work/incomplete" \
  bandwidth_max=50M download_free=10G history_retention_option=number-delete history_retention_number=500 \
  permissions=775 no_dupes=2 "dirscan_dir=$work/watch" username=webadmin 'password=ui pass#1' \
  quota_size=500G quota_period=m cache_limit=512M rss_rate=30 direct_unpack=1; do
  set_config section=misc "keyword=${pair%%=*}" "value=${pair#*=}"
done

set_config section=servers keyword=news.primary.example.com name=news.primary.example.com displayname=Primary \
  host=news.primary.example.com port=563 ssl=1 ssl_verify=3 username=sabuser password=hunter2 connections=30 \
  priority=0 enable=1
set_config section=servers keyword=backup.example.net name=backup.example.net 'displayname=Backup, Block' \
  host=backup.example.net port=119 ssl=0 username=bk "password=p@ss\"w;ord,#x\\!'q" connections=8 priority=1 \
  enable=1 optional=1 retention=3000 'notes=block account, 100GB'
set_config section=servers keyword=old.example.org name=old.example.org 'displayname=Old (disabled)' \
  host=old.example.org port=443 ssl=1 username=olduser 'password=café pw#1' connections=5 priority=2 enable=0 \
  quota=50G

set_config section=categories name=tv dir=TV pp=3 script=Default priority=-100 newzbin=5030,5040
set_config section=categories name=movies dir=Movies/Films pp=2 script=None priority=1 newzbin=2000
set_config section=categories name=audio dir=audio pp=1 script=notify.sh priority=-1 'newzbin=3000, 3010'
set_config section=categories 'name=anime hd' dir= pp=0 script=Default priority=2
set_config section=categories name=software "dir=$work/other" pp=3 script=Default priority=-2
set_config section=rss keyword=nzbfeed name=nzbfeed 'uri=https://indexer.example.com/rss?t=5030&r=FEEDKEY123' \
  cat=tv pp=3 script=Default priority=-100 enable=1

for schedule in "minute=30 hour=6 dayofweek=1234567 action=resume arguments=" \
  "minute=0 hour=1 dayofweek=1234567 action=speedlimit arguments=5M"; do
  args=()
  for kv in $schedule; do args+=(--data-urlencode "$kv"); done
  curl -fsS -o /dev/null "http://127.0.0.1:$port/config/scheduling/addSchedule" \
    --data-urlencode "apikey=$key" "${args[@]}" || true
done

curl -s -m 5 "http://127.0.0.1:$port/api?mode=shutdown&apikey=$key" > /dev/null || true
wait "$sab" 2> /dev/null || true

/usr/bin/python3 - "$work/sabnzbd.ini" << 'PY'
import re
import sys
sys.path.insert(0, "/usr/share/sabnzbdplus")
from sabnzbd.config import encode_password

path = sys.argv[1]
text = open(path, encoding="utf-8").read()
for plain in ["ui pass#1", "p@ss\"w;ord,#x\\!'q", "café pw#1"]:
    for quoted in ('"%s"' % plain, "'''%s'''" % plain):
        if quoted in text:
            text = text.replace("password = " + quoted, "password = " + encode_password(plain), 1)
            break
    else:
        sys.exit("no password line for " + repr(plain))
text = re.sub(r"^host_whitelist = .*$", "host_whitelist = box1,", text, count=1, flags=re.M)
open(path, "w", encoding="utf-8").write(text)
PY
cp "$work/sabnzbd.ini" "$out"
echo "wrote $out"
