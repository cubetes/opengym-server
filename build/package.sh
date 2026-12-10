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
    macos-arm64) PLAT=darwin-arm64 SPLAT=darwin-arm64 TRIPLE=aarch64-apple-darwin TOP="openGym Server.app" STEPS=8 ;;
    windows-x64) PLAT=win-x64 SPLAT=win32-x64 TRIPLE=x86_64-pc-windows-msvc TOP="openGym Server" STEPS=7 ;;
    linux-x64) PLAT=linux-x64 SPLAT=linux-x64 TRIPLE=x86_64-unknown-linux-gnu TOP=opengym-server STEPS=7 ;;
    linux-arm64) PLAT=linux-arm64 SPLAT=linux-arm64 TRIPLE=aarch64-unknown-linux-gnu TOP=opengym-server STEPS=7 ;;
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
NUT="$PREP/nutrition"
[ -f "$NUT/server/server.js" ] && [ -f "$NUT/catalogue.dump" ] || fail "$PREP has no openNutrition; make it with build/prepare-nutrition.sh."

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
[ ! -f "$PREP/claude-runtime.json" ] || cp "$PREP/claude-runtime.json" "$R/"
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

step "Adding PostgreSQL and openNutrition"
PG=$(fetch_postgres "$TRIPLE" "$TMP")
mkdir -p "$R/postgres/bin"
for t in postgres initdb pg_ctl pg_dump pg_restore psql; do cp "$PG/bin/$t$EXE" "$R/postgres/bin/" || fail "this PostgreSQL has no $t."; done
# Windows keeps the libraries next to the programs.
[ "$TARGET" != windows-x64 ] || cp "$PG"/bin/*.dll "$R/postgres/bin/"
# Left out: JIT (LLVM, and jit is off), PL/Python and static libraries; together most of the size.
(cd "$PG" && find lib share \( -type f -o -type l \) | grep -v -i -E 'llvm|bitcode|python|\.a$|\.lib$') | while read -r f; do
    mkdir -p "$R/postgres/$(dirname "$f")" && cp -P "$PG/$f" "$R/postgres/$f"
done
# PostgreSQL's licence and those of the libraries it ships with (OpenSSL, ICU, zstd, ...).
cp "$PG/LICENSE" "$R/postgres/LICENSE"
[ -d "$PG/dependency-notices" ] || fail "this PostgreSQL has no dependency-notices."
cp -R "$PG/dependency-notices" "$R/postgres/dependency-notices"
cp -R "$NUT/server" "$R/server/nutrition"
cp "$NUT/catalogue.dump" "$R/nutrition-catalogue.dump"
cp "$NUT/VERSION" "$R/NUTRITION_VERSION"
cp "$NUT/SOURCE.txt" "$R/SOURCE-openNutrition.txt" && cp "$NUT/LICENSE" "$R/LICENSE-openNutrition"
# The image library (photo analysis) for this system, as openNutrition's lockfile pins it.
IMG="$R/server/nutrition/node_modules/@img"
[ -d "$R/server/nutrition/node_modules/sharp" ] || fail "openNutrition's server has no sharp."
# Only the per-system packages go; @img also holds sharp's own helpers.
rm -rf "$IMG"/sharp-* && mkdir -p "$IMG"
"$NODE" -e 'const l = require(process.argv[1]).packages; for (const [k, v] of Object.entries(l)) if (k.startsWith("node_modules/@img/") && k.endsWith("-" + process.argv[2])) console.log(k.slice(18), v.resolved, v.integrity)' \
    "$NUT/package-lock.json" "$SPLAT" > "$TMP/img.txt"
[ -s "$TMP/img.txt" ] || fail "openNutrition's lockfile has no image library for $SPLAT."
while read -r name url integrity; do
    curl -fsSL "$url" -o "$TMP/img.tgz" || fail "couldn't download $url."
    [ "sha512-$(openssl dgst -sha512 -binary "$TMP/img.tgz" | openssl base64 -A)" = "$integrity" ] || fail "$name doesn't match openNutrition's lockfile."
    rm -rf "$TMP/package" && tar -xzf "$TMP/img.tgz" -C "$TMP" && mv "$TMP/package" "$IMG/$name"
done < "$TMP/img.txt"
if [ "$TARGET" = macos-arm64 ]; then
    # Loaded by PostgreSQL and node, which the hardened runtime only lets load libraries signed like them.
    find "$R/postgres/lib" "$R/server/nutrition/node_modules" -type f \( -name '*.dylib' -o -name '*.node' -o -name '*.so' \) \
        -exec codesign --force --options runtime --timestamp=none -s - {} \;
    for t in postgres initdb pg_ctl pg_dump pg_restore psql; do
        codesign --force --options runtime --timestamp=none --entitlements "$REPO/build/postgres-entitlements.plist" -s - "$R/postgres/bin/$t"
    done
    codesign --force --options runtime --timestamp=none --entitlements "$REPO/build/entitlements.plist" -s - "$NODE"
fi

step "Checking PostgreSQL, the food catalogue and the image library"
"$R/postgres/bin/postgres$EXE" --version | grep -q ' 17\.' || fail "the packaged PostgreSQL isn't 17."
# A path with a space, like the real data folders (Application Support, AppData).
CHK="$TMP/pg check"
mkdir -p "$CHK" && printf 'check%s\n' "$$" > "$CHK/pw"
"$R/postgres/bin/initdb$EXE" -D "$CHK/db" -U opennutrition --pwfile="$CHK/pw" -A scram-sha-256 -E UTF8 --locale=C >"$TMP/initdb.log" 2>&1 \
    || fail "initdb failed: $(tail -3 "$TMP/initdb.log")"
PGPORT=$("$NODE" -e "const s=require('net').createServer().listen(0,'127.0.0.1',()=>{console.log(s.address().port);s.close()})")
# Started through pg_ctl, as the app's supervisor does (on Windows only pg_ctl may start it as an administrator).
OPTS="-p $PGPORT -c listen_addresses=127.0.0.1 -c jit=off"
[ "$TARGET" = windows-x64 ] || OPTS="$OPTS -c unix_socket_directories=''"
"$R/postgres/bin/pg_ctl$EXE" -D "$CHK/db" -l "$TMP/pgcheck.log" -w -t 120 -o "$OPTS" start >/dev/null 2>&1 || fail "PostgreSQL didn't start: $(tail -5 "$TMP/pgcheck.log")"
export PGPASSWORD="check$$"
psql() { "$R/postgres/bin/psql$EXE" -h 127.0.0.1 -p "$PGPORT" -U opennutrition -qAt "$@"; }
up=0; for _ in $(seq 60); do psql -d postgres -c 'select 1' >/dev/null 2>&1 && up=1 && break; sleep 0.5; done
[ $up = 1 ] || fail "PostgreSQL didn't start: $(tail -5 "$TMP/pgcheck.log")"
psql -d postgres -c 'create database opennutrition' >/dev/null || fail "couldn't create a database."
"$R/postgres/bin/pg_restore$EXE" -h 127.0.0.1 -p "$PGPORT" -U opennutrition --no-owner -d opennutrition "$R/nutrition-catalogue.dump" 2>"$TMP/restore.log" \
    || fail "the catalogue didn't restore: $(tail -3 "$TMP/restore.log")"
FOODS=$(psql -d opennutrition -c 'select count(*) from foods')
[ "$FOODS" -ge 13000 ] || fail "the restored catalogue has $FOODS foods."
psql -d opennutrition -c "select similarity('banana','bananna')" >/dev/null || fail "pg_trgm doesn't work."
"$R/postgres/bin/pg_dump$EXE" -h 127.0.0.1 -p "$PGPORT" -U opennutrition -Fc -f "$TMP/check.dump" opennutrition || fail "pg_dump failed."
"$R/postgres/bin/pg_ctl$EXE" -D "$CHK/db" -m fast -w stop >/dev/null || fail "PostgreSQL didn't stop."
unset PGPASSWORD
(cd "$R/server/nutrition" && "$NODE" -e "require('sharp')({create:{width:2,height:2,channels:3,background:'#fff'}}).resize(1).png().toBuffer().then(b=>process.exit(b.length?0:1),e=>{console.error(e.message);process.exit(1)})") \
    || fail "the image library (sharp) doesn't work here."

PKG="$REPO/out/openGym-Server-$APP_VERSION-$N-$TARGET"
mkdir -p "$REPO/out"
if [ "$TARGET" = macos-arm64 ]; then
    step "Signing (ad hoc)"
    # Inside out: node and PostgreSQL are signed above (before their checks), then our binaries, then the app.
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
echo "✓ $PKG ($(du -h "$PKG" | cut -f1)), openGym Server $APP_VERSION, openGym $VERSION, openNutrition $(cat "$NUT/VERSION") ($FOODS foods), PostgreSQL $("$R/postgres/bin/postgres$EXE" --version | sed 's/.* //'), Node $NODE_VERSION, total $(fmt $(($(date +%s) - T0)))"
[ "$TARGET" = macos-arm64 ] && echo "  Signed ad hoc: users allow it once in System Settings › Privacy & Security."
exit 0
