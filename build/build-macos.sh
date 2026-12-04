#!/bin/sh
# Builds the Mac package on this Mac: prepare-server.sh, then package.sh macos-arm64.
# Usage: build/build-macos.sh v1.4.5 [build number]   → out/openGym-Server-<app version>-<n>-macos-arm64.dmg
set -eu
[ $# -ge 1 ] && [ $# -le 2 ] || { echo "usage: build/build-macos.sh <tag, e.g. v1.4.5> [build number]" >&2; exit 2; }
HERE="$(cd "$(dirname "$0")" && pwd)"
STEPS=1
. "$HERE/lib.sh"
TMP=$(mktemp -d "${TMPDIR:-/tmp}/opengym-build.XXXXXX")
trap 'rm -rf "$TMP"' EXIT
trap 'exit 1' INT TERM

# prepare-server.sh runs with whatever Node is on PATH; this Mac's may not be 26.
step "Downloading Node 26 to build the server with"
NODE_DIR=$(fetch_node darwin-arm64 "$TMP")
end_steps
PATH="$NODE_DIR/bin:$PATH" "$HERE/prepare-server.sh" "$1" "$TMP/prepared"
"$HERE/package.sh" macos-arm64 "$TMP/prepared" "${2:-1}"
echo "Built in $(fmt $(($(date +%s) - T0)))"
