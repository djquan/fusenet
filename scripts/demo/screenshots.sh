#!/usr/bin/env bash
# Photographs pages of the running demo for a pull request: signs in with the demo password, opens
# each path in headless Chrome (the tests' own driver, crates/fusenet-cli/tests/browser/drive.mjs)
# at 1280x900, dark, at twice the pixels, and writes one PNG a path. With --publish it commits the
# PNGs to the branch pr-screenshots, under the current branch's name, and prints the Markdown that
# shows them in the pull request's body. main never holds them.
#
# A page that shows where this machine is (shows-place.js) is named, and nothing is published.
# With --phone the pages are 390x844, in files that end in -phone, beside the others.
#
# usage: scripts/demo/screenshots.sh [--phone] [--publish] PATH...
#   scripts/demo/screenshots.sh --publish /series /settings/series '/series/add?q=lantern'
set -euo pipefail
. "$(dirname "$0")/common.sh"
repo=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)

publish=0 width=1280 height=900 suffix=
while :; do
  case "${1:-}" in
    --publish) publish=1 ;;
    --phone) width=390 height=844 suffix=-phone ;;
    *) break ;;
  esac
  shift
done
[ "$#" -gt 0 ] || { echo "usage: scripts/demo/screenshots.sh [--phone] [--publish] PATH..." >&2; exit 2; }

url=${URL%/}
branch=$(git -C "$repo" branch --show-current)
out=$DEMO_HOME/screenshots/$branch
mkdir -p "$out"

cookie=$(curl -si -m 20 -H "Origin: $url" --data-urlencode "password=$PASSWORD" "$url/login" |
  sed -n 's/^set-cookie: *fusenet_session=\([0-9a-f]*\);.*/\1/Ip' | head -1)
[ -n "$cookie" ] || { echo "cannot sign in to the demo at $url: run scripts/demo/up.sh" >&2; exit 1; }

# A path's file name: its letters and digits, the rest as dashes.
name_of() { local name; name=$(printf '%s' "${1#/}" | tr -c 'A-Za-z0-9' '-'); echo "${name:-root}$suffix.png"; }

commands() {
  jq -cn --arg url "$url" --arg value "$cookie" '{cmd: "cookie", name: "fusenet_session", value: $value, url: $url}'
  jq -cn --argjson w "$width" --argjson h "$height" '{cmd: "viewport", width: $w, height: $h, scale: 2}'
  jq -cn '{cmd: "scheme", value: "dark"}'
  for path in "$@"; do
    jq -cn --arg url "$url$path" '{cmd: "goto", url: $url}'
    jq -cn --rawfile shows "$(dirname "$0")/shows-place.js" --arg name "$LISTEN_NAME" --arg page "$path" \
      '{cmd: "eval", expr: "(\($shows | sub("^(//[^\n]*\n)+"; "") | rtrimstr("\n")))(\($name | tojson)) ? \("PLACE " + $page | tojson) : true"}'
    jq -cn --arg path "$out/$(name_of "$path")" '{cmd: "screenshot", path: $path}'
  done
}
config=$(jq -cn --arg chrome "${FUSENET_CHROME:-google-chrome}" '{chrome: $chrome, port: 9339, width: 1280, height: 900}')
answers=$(commands "$@" | node "$repo/crates/fusenet-cli/tests/browser/drive.mjs" "$config")
if printf '%s\n' "$answers" | grep -q '"ok":false'; then
  printf '%s\n' "$answers" | grep '"ok":false' >&2
  exit 1
fi

places=$(printf '%s\n' "$answers" | sed -n 's/.*"PLACE \([^"]*\)".*/\1/p')
if [ -n "$places" ]; then
  echo "shows where this machine is, so not for publishing: $(echo $places)" >&2
  [ "$publish" = 0 ] || exit 1
fi

if [ "$publish" = 0 ]; then
  for path in "$@"; do echo "$out/$(name_of "$path")"; done
  exit 0
fi

# Each file goes to pr-screenshots:<branch>/<name> through the object database, so neither the
# working tree nor the index of this checkout changes.
git -C "$repo" fetch -q origin pr-screenshots 2> /dev/null || true
parent=$(git -C "$repo" rev-parse -q --verify origin/pr-screenshots || true)
index=$(mktemp)
trap 'rm -f "$index"' EXIT
export GIT_INDEX_FILE=$index
if [ -n "$parent" ]; then git -C "$repo" read-tree "$parent"; else git -C "$repo" read-tree --empty; fi
for path in "$@"; do
  file=$(name_of "$path")
  blob=$(git -C "$repo" hash-object -w "$out/$file")
  git -C "$repo" update-index --add --cacheinfo "100644,$blob,$branch/$file"
done
tree=$(git -C "$repo" write-tree)
commit=$(git -C "$repo" commit-tree "$tree" ${parent:+-p "$parent"} -m "Screenshots of $branch")
git -C "$repo" push -q origin "$commit:refs/heads/pr-screenshots" 2> /dev/null ||
  { echo "the push to pr-screenshots failed" >&2; exit 1; }
unset GIT_INDEX_FILE

slug=$(git -C "$repo" remote get-url origin | sed -E 's#(git@github.com:|https://github.com/)##; s#\.git$##')
for path in "$@"; do
  echo "**\`$path\`**"
  echo
  echo "![$path](https://raw.githubusercontent.com/$slug/$commit/$branch/$(name_of "$path"))"
  echo
done
