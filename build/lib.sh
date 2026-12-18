# Sourced by the build scripts: numbered steps with times, and Node 26 from nodejs.org.
# The sourcing script sets STEPS (its step count) first.
i=0 T0=$(date +%s) TS=$T0
fmt() { if [ "$1" -ge 60 ]; then echo "$(($1 / 60))m$(($1 % 60))s"; else echo "$1s"; fi; }
step() {
    now=$(date +%s)
    [ $i -gt 0 ] && echo "      done in $(fmt $((now - TS)))"
    i=$((i + 1)) TS=$now
    echo "[$i/$STEPS] $1"
}
end_steps() { echo "      done in $(fmt $(($(date +%s) - TS)))"; }
fail() { echo "✕ Step $i failed: $1" >&2; exit 1; }
sha256() { if command -v sha256sum >/dev/null; then sha256sum "$@"; else shasum -a 256 "$@"; fi; }

# fetch_node <nodejs.org platform: darwin-arm64 | win-x64 | linux-x64 | linux-arm64> <dir>
# Downloads the newest Node 26 for it into <dir>, checks it against SHASUMS256.txt, unpacks it and
# prints the unpacked folder.
fetch_node() {
    ext=tar.gz
    [ "$1" = win-x64 ] && ext=zip
    curl -fsSL "https://nodejs.org/dist/latest-v26.x/SHASUMS256.txt" -o "$2/SHASUMS256.txt" || fail "couldn't reach nodejs.org."
    f=$(grep -o "node-v26[^ ]*-$1\.$ext\$" "$2/SHASUMS256.txt" | head -1)
    [ -n "$f" ] || fail "nodejs.org lists no Node 26 for $1."
    curl -fsSL "https://nodejs.org/dist/latest-v26.x/$f" -o "$2/$f" || fail "couldn't download $f."
    (cd "$2" && grep " $f\$" SHASUMS256.txt | sha256 -c - >/dev/null) || fail "$f doesn't match its published fingerprint."
    if [ $ext = zip ]; then
        # Windows' own tar (bsdtar) reads zip files; Git Bash on windows-latest has no unzip.
        if [ -n "${SYSTEMROOT:-}" ]; then
            "$(cygpath "$SYSTEMROOT")/System32/tar.exe" -xf "$(cygpath -w "$2/$f")" -C "$(cygpath -w "$2")" || fail "couldn't unpack $f."
        else
            unzip -q "$2/$f" -d "$2" || fail "couldn't unpack $f."
        fi
    else
        tar -xzf "$2/$f" -C "$2" || fail "couldn't unpack $f."
    fi
    echo "$2/${f%".$ext"}"
}

# fetch_postgres <Rust target triple> <dir>
# Downloads the PostgreSQL that build/POSTGRES names for it, checks its SHA-256, unpacks it and prints
# the unpacked folder.
fetch_postgres() {
    pf="$(dirname "$0")/POSTGRES"
    [ -f "$pf" ] || pf="$REPO/build/POSTGRES"
    pv=$(grep -v '^#' "$pf" | head -1)
    want=$(awk -v t="$1" '$1 == t {print $2}' "$pf")
    [ -n "$pv" ] && [ -n "$want" ] || fail "build/POSTGRES has no PostgreSQL for $1."
    f="postgresql-$pv-$1.tar.gz"
    curl -fsSL "https://github.com/theseus-rs/postgresql-binaries/releases/download/$pv/$f" -o "$2/$f" || fail "couldn't download $f."
    [ "$(sha256 "$2/$f" | cut -d' ' -f1)" = "$want" ] || fail "$f doesn't match its SHA-256 in build/POSTGRES."
    tar -xzf "$2/$f" -C "$2" || fail "couldn't unpack $f."
    echo "$2/postgresql-$pv-$1"
}
