#!/bin/sh
# Builds the openGym Server package for one target, on that target's own OS (CI has a runner each),
# from a folder made by prepare-server.sh.
# Usage: build/package.sh macos-arm64|windows-x64|linux-x64|linux-arm64 <prepared> <build number>
#   → out/openGym-Server-<app version>-<n>-<target>.dmg (Mac) | .zip (Windows) | .tar.gz (Linux)
set -eu
usage() { echo "usage: build/package.sh macos-arm64|windows-x64|linux-x64|linux-arm64 <prepared folder> <build number>" >&2; exit 2; }
[ $# -eq 3 ] || usage
TARGET=$1 PREP=$2 N=$3
case $TARGET in
    macos-arm64) PLAT=darwin-arm64 TRIPLE=aarch64-apple-darwin TOP="openGym Server.app" STEPS=6 ;;
    windows-x64) PLAT=win-x64 TRIPLE=x86_64-pc-windows-msvc TOP="openGym Server" STEPS=5 ;;
    linux-x64) PLAT=linux-x64 TRIPLE=x86_64-unknown-linux-gnu TOP=opengym-server STEPS=5 ;;
    linux-arm64) PLAT=linux-arm64 TRIPLE=aarch64-unknown-linux-gnu TOP=opengym-server STEPS=5 ;;
    *) usage ;;
esac
REPO="$(cd "$(dirname "$0")/.." && pwd)"
. "$REPO/build/lib.sh"
TMP=$(mktemp -d "${TMPDIR:-/tmp}/opengym-package.XXXXXX")
trap 'rm -rf "$TMP"' EXIT
trap 'exit 1' INT TERM
EXE=
[ "$TARGET" = windows-x64 ] && EXE=.exe

step "Checking this repo, the build tools and the prepared server"
[ -z "$(git -C "$REPO" status --porcelain --untracked-files=no)" ] || fail "this repo has uncommitted changes; commit them so the build matches a commit."
# Built natively: the package's node must run here for the last check, and no cross C toolchain is needed.
HOST=$(rustc -vV | sed -n 's/^host: //p')
[ "$HOST" = "$TRIPLE" ] || fail "build $TARGET on a $TRIPLE machine (this one is $HOST)."
VERSION=$(cat "$PREP/VERSION") || fail "$PREP has no VERSION; make it with build/prepare-server.sh."
# This app's own version (openGym's is VERSION): names the package, build.txt and the release.
APP_VERSION=$(sed -n 's/^version = "\([0-9]*\.[0-9]*\.[0-9]*\)"$/\1/p' "$REPO/app/Cargo.toml" | head -1)
[ -n "$APP_VERSION" ] || fail "couldn't read this app's version from app/Cargo.toml."
[ -d "$PREP/server/api" ] && [ -d "$PREP/server/dist" ] || fail "$PREP isn't a prepared server folder."

step "Downloading Node 26 for $TARGET and checking its fingerprint"
NODE_DIR=$(fetch_node "$PLAT" "$TMP")

step "Building openGym Server"
BINS=opengym-server
# The tray is built only once its source is there (the no-screen binary never needs it).
[ -f "$REPO/app/src/bin/opengym-server-tray.rs" ] && BINS="$BINS opengym-server-tray"
FEATURES=
case $BINS in *tray*) FEATURES="--features tray" ;; esac
cargo build --quiet --release --manifest-path "$REPO/app/Cargo.toml" $FEATURES 2>"$TMP/cargo.log" \
    || fail "cargo build failed: $(grep -m3 error "$TMP/cargo.log")"

step "Putting the package together"
mkdir "$TMP/pkg"
if [ "$TARGET" = macos-arm64 ]; then
    C="$TMP/pkg/$TOP/Contents" R="$TMP/pkg/$TOP/Contents/Resources" B="$TMP/pkg/$TOP/Contents/MacOS"
    mkdir -p "$R" "$B"
    sed -e "s/>VERSION</>$APP_VERSION</" -e "s/>BUILD</>$N</" "$REPO/build/Info.plist" > "$C/Info.plist"
    swift "$REPO/build/icon.swift" "$TMP/icon.png" || fail "couldn't draw the icon."
    mkdir "$TMP/AppIcon.iconset"
    for sz in 16 32 128 256 512; do
        sips -z $sz $sz "$TMP/icon.png" --out "$TMP/AppIcon.iconset/icon_${sz}x${sz}.png" >/dev/null
        sips -z $((sz * 2)) $((sz * 2)) "$TMP/icon.png" --out "$TMP/AppIcon.iconset/icon_${sz}x${sz}@2x.png" >/dev/null
    done
    iconutil -c icns "$TMP/AppIcon.iconset" -o "$R/AppIcon.icns"
else
    R="$TMP/pkg/$TOP" B="$TMP/pkg/$TOP"
    mkdir -p "$R"
fi
for b in $BINS; do cp "$REPO/app/target/release/$b$EXE" "$B/"; done
cp -R "$PREP/server" "$R/server"
cp "$REPO/server/web.mjs" "$REPO/server/bind-local.cjs" "$R/server/"
cp "$PREP/media-source.txt" "$PREP/SOURCE.txt" "$PREP/LICENSE" "$PREP/NOTICE.md" "$R/"
printf '%s-%s\n' "$APP_VERSION" "$N" > "$R/build.txt"
if [ "$TARGET" = windows-x64 ]; then
    NODE="$R/node/node.exe"
    mkdir -p "$R/node" && cp "$NODE_DIR/node.exe" "$R/node/"
else
    NODE="$R/node/bin/node"
    mkdir -p "$R/node/bin" && cp "$NODE_DIR/bin/node" "$R/node/bin/"
fi
cp "$NODE_DIR/LICENSE" "$R/node/"
[ ! -e "$R/server/dist/exercise-media" ] || fail "the package holds openGym's exercise pictures; they must not be shipped."
NODE_VERSION=$("$NODE" --version) || fail "the packaged node doesn't start."
case $NODE_VERSION in v26.*) ;; *) fail "the packaged node is $NODE_VERSION, not 26." ;; esac

PKG="$REPO/out/openGym-Server-$APP_VERSION-$N-$TARGET"
mkdir -p "$REPO/out"
if [ "$TARGET" = macos-arm64 ]; then
    step "Signing (ad hoc)"
    # Inside out: node first (it needs the JIT entitlements), then our binaries, then the app.
    codesign --force --options runtime --timestamp=none --entitlements "$REPO/build/entitlements.plist" -s - "$NODE"
    for b in $BINS; do codesign --force --options runtime --timestamp=none -s - "$B/$b"; done
    codesign --force --options runtime --timestamp=none -s - "$TMP/pkg/$TOP"
    codesign --verify --deep --strict "$TMP/pkg/$TOP" 2>"$TMP/verify.log" || fail "signature check: $(cat "$TMP/verify.log")"

    step "Making the disk image"
    PKG="$PKG.dmg"
    ln -s /Applications "$TMP/pkg/Applications"
    cp "$REPO/README.md" "$TMP/pkg/Read me.md" && cp "$PREP/LICENSE" "$TMP/pkg/LICENSE (openGym, AGPL-3.0).txt"
    # `diskutil image` is the current tool; hdiutil (deprecated since macOS 27) for older Macs.
    # Disk images now and then fail with "Resource busy" on a busy machine: three tries.
    for try in 1 2 3; do
        rm -f "$PKG"
        if diskutil image create from --format ULFO --volumeName "openGym Server" "$TMP/pkg" "$PKG" >"$TMP/hdiutil.log" 2>&1; then break; fi
        rm -f "$PKG"
        hdiutil create -quiet -volname "openGym Server" -srcfolder "$TMP/pkg" -format ULFO "$PKG" 2>>"$TMP/hdiutil.log" && break
        [ "$try" = 3 ] && fail "hdiutil couldn't make the dmg: $(cat "$TMP/hdiutil.log")"
        sleep 10
    done
elif [ "$TARGET" = windows-x64 ]; then
    step "Making the zip"
    PKG="$PKG.zip"
    rm -f "$PKG"
    # Windows' own tar (bsdtar) writes zip files; Git Bash has no zip command.
    (cd "$TMP/pkg" && "$(cygpath "$SYSTEMROOT")/System32/tar.exe" -a -c -f "$(cygpath -w "$PKG")" "$TOP") || fail "couldn't make the zip."
else
    step "Making the archive"
    PKG="$PKG.tar.gz"
    tar -czf "$PKG" -C "$TMP/pkg" "$TOP" || fail "couldn't make the archive."
fi
end_steps
echo "✓ $PKG ($(du -h "$PKG" | cut -f1)), openGym Server $APP_VERSION, openGym $VERSION, Node $NODE_VERSION, total $(fmt $(($(date +%s) - T0)))"
[ "$TARGET" = macos-arm64 ] && echo "  Signed ad hoc: users allow it once in System Settings › Privacy & Security."
exit 0
