#!/bin/sh
# Prepares openNutrition's server and its food catalogue from a release tag. Runs once in CI, on Linux
# x64 (the per-system parts, PostgreSQL and sharp, are added by package.sh). Needs Node 26 on PATH.
# Usage: build/prepare-nutrition.sh v0.3.0 <out>
#   → <out>/nutrition/{server/,catalogue.dump,VERSION,SOURCE.txt,LICENSE,NOTICE.md}
#
# openNutrition is downloaded fresh from its official GitHub repo into a temp folder that is deleted
# when this script ends. The catalogue is openNutrition's own seed plus USDA SR Legacy and FNDDS
# (public domain, pinned in build/USDA), loaded into a throwaway PostgreSQL and dumped.
set -eu
[ $# -eq 2 ] || { echo "usage: build/prepare-nutrition.sh <tag, e.g. v0.3.0> <out folder>" >&2; exit 2; }
UPSTREAM=https://github.com/DuarteSantos8/openNutrition
TAG=$1 OUT=$2
STEPS=7
REPO="$(cd "$(dirname "$0")/.." && pwd)"
. "$REPO/build/lib.sh"
TMP=$(mktemp -d "${TMPDIR:-/tmp}/opennutrition-prepare.XXXXXX")
PGD=""
cleanup() { [ -z "$PGD" ] || "$PGD/bin/pg_ctl" -D "$TMP/db" -m immediate -w stop >/dev/null 2>&1 || true; rm -rf "$TMP"; }
trap cleanup EXIT
trap 'exit 1' INT TERM

step "Checking Node and the openNutrition tag $TAG"
case $(node --version 2>/dev/null) in v26.*) ;; *) fail "put Node 26 on PATH (found: $(node --version 2>/dev/null || echo none))." ;; esac
[ ! -e "$OUT/nutrition" ] || fail "$OUT/nutrition already exists."
SHA=$(git ls-remote "$UPSTREAM" "refs/tags/$TAG^{}" | cut -f1)
[ -n "$SHA" ] || SHA=$(git ls-remote "$UPSTREAM" "refs/tags/$TAG" | cut -f1)
[ -n "$SHA" ] || fail "openNutrition has no tag $TAG on GitHub."

step "Downloading openNutrition $TAG from GitHub"
git -c advice.detachedHead=false clone --quiet --depth 1 --branch "$TAG" "$UPSTREAM" "$TMP/src" 2>"$TMP/clone.log" \
    || fail "download failed: $(tail -1 "$TMP/clone.log")"
SRC="$TMP/src"
[ "$(git -C "$SRC" rev-parse HEAD)" = "$SHA" ] || fail "the download doesn't match GitHub's record of $TAG."
VERSION=$(node -p "require('$SRC/package.json').version") || fail "couldn't read the version from package.json."

step "Installing its packages and building the server (takes a few minutes)"
(cd "$SRC" && npm ci --no-audit --no-fund --loglevel=error && NEXT_TELEMETRY_DISABLED=1 npm run build) >"$TMP/build.log" 2>&1 \
    || fail "the build failed: $(tail -5 "$TMP/build.log")"
[ -f "$SRC/.next/standalone/server.js" ] || fail "the build made no standalone server."

step "Starting a throwaway PostgreSQL for the catalogue"
PGD=$(fetch_postgres x86_64-unknown-linux-gnu "$TMP")
PW=$(od -An -N16 -tx1 /dev/urandom | tr -d ' \n')
printf '%s\n' "$PW" > "$TMP/pw"
"$PGD/bin/initdb" -D "$TMP/db" -U opennutrition --pwfile="$TMP/pw" -A scram-sha-256 -E UTF8 --locale=C >"$TMP/initdb.log" 2>&1 \
    || fail "initdb failed: $(tail -3 "$TMP/initdb.log")"
PORT=$(node -e "const s=require('net').createServer().listen(0,'127.0.0.1',()=>{console.log(s.address().port);s.close()})")
"$PGD/bin/pg_ctl" -D "$TMP/db" -l "$TMP/pg.log" -w -o "-p $PORT -c listen_addresses=127.0.0.1 -c unix_socket_directories='' -c jit=off" start >/dev/null \
    || fail "PostgreSQL didn't start: $(tail -3 "$TMP/pg.log")"
export PGPASSWORD="$PW"
"$PGD/bin/psql" -h 127.0.0.1 -p "$PORT" -U opennutrition -d postgres -qAt -c "create database opennutrition" >/dev/null || fail "couldn't create the database."
export DATABASE_URL="postgres://opennutrition:$PW@127.0.0.1:$PORT/opennutrition"

step "Loading openNutrition's seed and the USDA foods"
(cd "$SRC" && npx tsx scripts/migrate.ts && npx tsx scripts/seed.ts) >"$TMP/seed.log" 2>&1 || fail "the seed failed: $(tail -5 "$TMP/seed.log")"
mkdir "$TMP/usda"
grep -v '^#' "$REPO/build/USDA" | while read -r url want; do
    f="$TMP/usda/$(basename "$url")"
    curl -fsSL "$url" -o "$f" || fail "couldn't download $url."
    [ "$(sha256 "$f" | cut -d' ' -f1)" = "$want" ] || fail "$(basename "$url") doesn't match its SHA-256 in build/USDA."
    unzip -q -o "$f" -d "$TMP/usda" || fail "couldn't unpack $(basename "$url")."
done
for j in "$TMP"/usda/*.json; do
    (cd "$SRC" && npx tsx scripts/import/usda.ts "$j") >>"$TMP/seed.log" 2>&1 || fail "importing $(basename "$j") failed: $(tail -5 "$TMP/seed.log")"
done
q() { "$PGD/bin/psql" -h 127.0.0.1 -p "$PORT" -U opennutrition -d opennutrition -qAt -c "$1"; }
FOODS=$(q "select count(*) from foods") USERS=$(q "select count(*) from users")
[ "$USERS" = 0 ] || fail "the catalogue database has $USERS accounts in it."
[ "$FOODS" -ge 13000 ] || fail "only $FOODS foods were loaded (expected about 13,600)."

step "Dumping the catalogue"
mkdir -p "$OUT/nutrition"
"$PGD/bin/pg_dump" -h 127.0.0.1 -p "$PORT" -U opennutrition -Fc -f "$OUT/nutrition/catalogue.dump" opennutrition || fail "pg_dump failed."
"$PGD/bin/pg_ctl" -D "$TMP/db" -m fast -w stop >/dev/null && PGD=""

step "Putting the server folder together"
# What scripts/start.sh puts next to Next's standalone server.
S="$SRC/.next/standalone"
cp -R "$SRC/.next/static" "$S/.next/static" && cp -R "$SRC/public" "$S/public" && cp -R "$SRC/drizzle" "$S/drizzle"
cp -R "$S" "$OUT/nutrition/server"
cp "$SRC/LICENSE" "$OUT/nutrition/"
# The lockfile pins the per-system image packages (sharp) that package.sh puts in.
cp "$SRC/package-lock.json" "$OUT/nutrition/"
[ ! -f "$SRC/NOTICE.md" ] || cp "$SRC/NOTICE.md" "$OUT/nutrition/"
printf 'openNutrition %s, unmodified, built from %s\ntag %s, commit %s\nSource: %s/tree/%s\nFood catalogue: its seed plus USDA FoodData Central SR Legacy and FNDDS (public domain), %s foods.\n' \
    "$VERSION" "$UPSTREAM" "$TAG" "$SHA" "$UPSTREAM" "$TAG" "$FOODS" > "$OUT/nutrition/SOURCE.txt"
printf '%s\n' "$VERSION" > "$OUT/nutrition/VERSION"
end_steps
echo "✓ openNutrition $VERSION ($SHA) prepared in $OUT/nutrition: $FOODS foods, catalogue $(du -h "$OUT/nutrition/catalogue.dump" | cut -f1), server $(du -sh "$OUT/nutrition/server" | cut -f1), total $(fmt $(($(date +%s) - T0)))"
