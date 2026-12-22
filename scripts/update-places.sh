#!/bin/sh
# Keeps /places/city.mmdb (for the node) and /places/country.mmdb (for the gateway) up to date
# from DB-IP Lite, https://db-ip.com/db/lite.php, CC BY 4.0. Published on the first of a month.
# With --once it ends after one attempt.
set -u
dir=${PLACES_DIR:-/places}

update() {
  name=$1
  for month in "$(date -u +%Y-%m)" "$(date -u -d "@$(($(date +%s) - 1296000))" +%Y-%m)"; do
    [ "$(cat "$dir/$name.month" 2>/dev/null)" = "$month" ] && return 0
    if wget -q -O "$dir/$name.gz" "https://download.db-ip.com/free/dbip-$name-lite-$month.mmdb.gz" \
      && gunzip -c "$dir/$name.gz" >"$dir/$name.new"; then
      # a rename, so that nobody reads half a file
      mv "$dir/$name.new" "$dir/$name.mmdb"
      echo "$month" >"$dir/$name.month"
      rm -f "$dir/$name.gz"
      echo "$name: $month"
      return 0
    fi
    rm -f "$dir/$name.gz" "$dir/$name.new"
  done
  echo "$name: download failed, trying again tomorrow" >&2
  return 1
}

while :; do
  failed=0
  update city || failed=1
  update country || failed=1
  [ "${1:-}" = "--once" ] && exit "$failed"
  sleep 86400
done
