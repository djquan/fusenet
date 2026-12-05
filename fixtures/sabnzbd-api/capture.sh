#!/bin/bash
# usage: capture.sh NAME URLPATH_AND_QUERY [extra curl args...]
# Saves NAME.request.txt, NAME.response.txt (status and headers) and NAME.body next to this script.
# SAB_URL is the SABnzbd under capture; the default is the throwaway instance the fixtures came from.
set -u
out=$(cd "$(dirname "$0")" && pwd)
name=$1; path=$2; shift 2
url="${SAB_URL:-http://127.0.0.1:18090}$path"
{ echo "curl $* '$url'"; } > "$out/$name.request.txt"
curl -sS -D "$out/$name.response.txt" -o "$out/$name.body" "$@" "$url"
grep -viE '^(date|server):' "$out/$name.response.txt" > "$out/$name.tmp"; mv "$out/$name.tmp" "$out/$name.response.txt"
head -c 400 "$out/$name.body"; echo
