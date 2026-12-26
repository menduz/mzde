#!/usr/bin/env bash
# Copy the icons of Olo into this directory: update.sh CHECKOUT-OF-OLO
# It takes the table of names from Olo, and only the drawings in that table.
set -euo pipefail
olo=$(realpath "$1")
cd "$(dirname "$0")"

# freedesktop name, context, drawing. "start-here" is the logo of Olo.
sed -nE 's/^    \("([^"]+)", "([^"]+)", "([^"]+)"\),$/\1\t\2\t\3/p' \
  "$olo/crates/app_server/src/icon_theme.rs" | grep -v '^start-here' >names.tsv
[ -s names.tsv ]

rm -rf svg
mkdir svg
cut -f3 names.tsv | sort -u | while read -r name; do
  cp "$olo/data/icons/svg/$name.svg" svg/
done
cp "$olo/LICENSE" LICENSE
git -C "$olo" rev-parse HEAD >REVISION
