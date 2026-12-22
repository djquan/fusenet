#!/bin/sh
# Captures the TVmaze answers of fixtures/tv/ byte for byte, one request a second (TVmaze allows
# 20 calls per 10 seconds). Run from the repository root:
#
#     sh fixtures/scripts/tv/capture.sh
#
# The shows are live data, so a rerun gives newer answers than the ones checked in, and the tests
# of crates/fusenet-tv/tests/tvmaze.rs, which hold the snapshot's exact numbers, then need new
# numbers. fixtures/README.md has the date of the snapshot.
set -eu

api=https://api.tvmaze.com
out=fixtures/tv

fetch() {
  case=$1 file=$2 path=$3 want=$4
  mkdir -p "$out/$case"
  status=$(curl -sS -m 60 -o "$out/$case/$file" -w '%{http_code}' "$api$path")
  if [ "$status" != "$want" ]; then
    echo "$case: $path answered $status, not $want" >&2
    exit 1
  fi
  sleep 1
}

fetch search-the-office search.json '/search/shows?q=the+office' 200
fetch search-no-hits search.json '/search/shows?q=zzqqxxvv' 200
fetch show-the-office show.json '/shows/526?embed=episodes' 200
fetch show-sherlock show.json '/shows/335?embed=episodes' 200
fetch show-sherlock-specials episodes.json '/shows/335/episodes?specials=1' 200
fetch show-severance show.json '/shows/44933?embed=episodes' 200
fetch show-the-last-of-us show.json '/shows/46562?embed=episodes' 200
fetch show-chez-dean show.json '/shows/96273?embed=episodes' 200
fetch show-in-development show.json '/shows/66058?embed=episodes' 200
fetch show-the-daily-show show.json '/shows/66198' 200
fetch show-jeopardy show.json '/shows/2193' 200
fetch show-frieren show.json '/shows/69956?embed=episodes' 200
fetch show-one-piece show.json '/shows/1505' 200
fetch titles-frieren akas.json '/shows/69956/akas' 200
fetch titles-game-of-thrones akas.json '/shows/82/akas' 200
fetch titles-overlord akas.json '/shows/4270/akas' 200
fetch show-not-found show.json '/shows/99999999?embed=episodes' 404
