#!/bin/sh
# Prepares openGym's server folder from a release tag. It is the same on every OS (no native modules),
# so CI makes it once. Needs Node 26 on PATH.
# Usage: build/prepare-server.sh v1.4.5 <out>
#   → <out>/server/{api/,dist/,csp.txt}, media-source.txt, SOURCE.txt, LICENSE, NOTICE.md, VERSION
#
# openGym is downloaded fresh from its official GitHub repo into a temp folder that is deleted when
# this script ends, even on failure. Nothing from openGym is kept in this repo.
# What goes in mirrors upstream's own api/Dockerfile and web/Dockerfile.
set -eu
[ $# -eq 2 ] || { echo "usage: build/prepare-server.sh <tag, e.g. v1.4.5> <out folder>" >&2; exit 2; }
UPSTREAM=https://github.com/DuarteSantos8/openGym
TAG=$1 OUT=$2
STEPS=6
. "$(dirname "$0")/lib.sh"
TMP=$(mktemp -d "${TMPDIR:-/tmp}/opengym-prepare.XXXXXX")
trap 'rm -rf "$TMP"' EXIT
trap 'exit 1' INT TERM

step "Checking Node and the openGym tag $TAG"
case $(node --version 2>/dev/null) in v26.*) ;; *) fail "put Node 26 on PATH (found: $(node --version 2>/dev/null || echo none))." ;; esac
[ ! -e "$OUT" ] || [ -z "$(ls -A "$OUT")" ] || fail "$OUT isn't empty."
SHA=$(git ls-remote "$UPSTREAM" "refs/tags/$TAG^{}" | cut -f1)
[ -n "$SHA" ] || SHA=$(git ls-remote "$UPSTREAM" "refs/tags/$TAG" | cut -f1)
[ -n "$SHA" ] || fail "openGym has no tag $TAG on GitHub."

step "Downloading openGym $TAG from GitHub"
git -c advice.detachedHead=false clone --quiet --depth 1 --branch "$TAG" "$UPSTREAM" "$TMP/src" 2>"$TMP/clone.log" \
    || fail "download failed: $(tail -1 "$TMP/clone.log")"
SRC="$TMP/src"
[ "$(git -C "$SRC" rev-parse HEAD)" = "$SHA" ] || fail "the download doesn't match GitHub's record of $TAG."
VERSION=$(sed -n 's/.*"version": *"\([^"]*\)".*/\1/p' "$SRC/api/package.json" | head -1)
[ -n "$VERSION" ] || fail "couldn't read the version from api/package.json."
NODE_MAJOR=$(sed -n 's/^FROM node:\([0-9]*\).*/\1/p' "$SRC/api/Dockerfile" | head -1)
[ "$NODE_MAJOR" = 26 ] || fail "openGym now wants Node $NODE_MAJOR; update the build scripts (Node 26 expected)."

step "Installing the server's packages"
(cd "$SRC/api" && npm ci --omit=dev --omit=optional --no-audit --no-fund --loglevel=error) >"$TMP/api-npm.log" 2>&1 \
    || fail "npm ci failed for the server: $(tail -3 "$TMP/api-npm.log")"

step "Building the web page (takes a few minutes)"
# APP_BUILD shows in openGym's version ("1.4.5+opengym-server"), so a bug report says it came from this package.
(cd "$SRC/frontend" && npm ci --ignore-scripts --no-audit --no-fund --loglevel=error && APP_BUILD=opengym-server npm run build) \
    >"$TMP/web.log" 2>&1 || fail "the web build failed: $(tail -5 "$TMP/web.log")"

step "Noting which exercise pictures this version needs"
# Not shipped: catalogue/media/NOTICE.md licenses them for use within openGym only. The app downloads
# them from openGym's GitHub at this commit, and again after an update only if this tree changed.
MEDIA_TREE=$(git -C "$SRC" rev-parse "HEAD:catalogue/media") || fail "openGym $TAG has no catalogue/media."
rm -rf "$SRC/frontend/dist/exercise-media"

step "Putting the server folder together"
mkdir -p "$OUT/server/api"
# Exactly the files api/Dockerfile copies into its image (an explicit list that can change per release).
COPIES=$(awk '/^FROM base AS/ {exit} /^COPY / && !/package/ {print}' "$SRC/api/Dockerfile")
[ -n "$COPIES" ] || fail "found no COPY lines in api/Dockerfile."
echo "$COPIES" | while read -r _ rest; do
    dest=${rest##* } srcs=${rest% *}
    for s in $srcs; do
        case "$dest" in ./|"./$s") cp -R "$SRC/api/$s" "$OUT/server/api/" ;; *) fail "unexpected COPY destination $dest" ;; esac
    done
done
cp "$SRC/api/package.json" "$OUT/server/api/" && cp -R "$SRC/api/node_modules" "$OUT/server/api/"
cp -R "$SRC/frontend/dist" "$OUT/server/dist"
CSP=$(sed -n 's/^ENV CONTENT_SECURITY_POLICY="\(.*\)"$/\1/p' "$SRC/web/Dockerfile")
[ -n "$CSP" ] || fail "couldn't read CONTENT_SECURITY_POLICY from web/Dockerfile."
printf '%s\n' "$CSP" > "$OUT/server/csp.txt"
cp "$SRC/LICENSE" "$SRC/NOTICE.md" "$OUT/"
printf 'openGym %s, unmodified, built from %s\ntag %s, commit %s\nSource: %s/tree/%s\nThe exercise pictures are not included; the app downloads them from openGym at that commit.\n' \
    "$VERSION" "$UPSTREAM" "$TAG" "$SHA" "$UPSTREAM" "$TAG" > "$OUT/SOURCE.txt"
printf 'commit=%s\ntree=%s\n' "$SHA" "$MEDIA_TREE" > "$OUT/media-source.txt"
node -e '
const fs = require("node:fs");
const lock = JSON.parse(fs.readFileSync(process.argv[1], "utf8")).packages || {};
const sdk = lock["node_modules/@anthropic-ai/claude-agent-sdk"];
if (!sdk) process.exit(0);
const fail = m => { console.error(m); process.exit(1); };
if (!sdk.version || !sdk.resolved || !sdk.integrity) fail("claude-agent-sdk entry in package-lock.json is incomplete.");
const platforms = {};
for (const p of ["darwin-arm64", "win32-x64", "linux-x64", "linux-arm64"]) {
  const name = `@anthropic-ai/claude-agent-sdk-${p}`;
  const e = lock[`node_modules/${name}`];
  if (!e || !e.resolved || !e.integrity) fail(`missing ${name} in package-lock.json.`);
  platforms[p] = { name, url: e.resolved, integrity: e.integrity };
}
fs.writeFileSync(process.argv[2], JSON.stringify({
  version: sdk.version,
  sdk: { name: "@anthropic-ai/claude-agent-sdk", url: sdk.resolved, integrity: sdk.integrity },
  platforms,
}, null, 2) + "\n");
' "$SRC/api/package-lock.json" "$OUT/claude-runtime.json" || fail "couldn't read Claude runtime metadata from package-lock.json."
printf '%s\n' "$VERSION" > "$OUT/VERSION"
end_steps
echo "✓ openGym $VERSION ($SHA) prepared in $OUT, total $(fmt $(($(date +%s) - T0)))"
