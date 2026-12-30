#!/bin/sh
set -eu
target=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)/target
out=
while [ "$#" -gt 0 ]; do
    case "$1" in
        --target-dir|-TargetDir) target=$2 ;;
        --out-dir|-OutDir) out=$2 ;;
        *) echo "usage: $0 [--target-dir DIR] [--out-dir DIR]" >&2; exit 2 ;;
    esac
    shift 2
done

version=0.15.14
revision=6675f020fad3fd9405a172041dbc7b03ee7797e2
repo=https://github.com/Myriad-Dreamin/tinymist.git
src=$target/tinymist-src
build=$target/tinymist-build
dist=$target/sidecar
binary=$dist/tinymist
manifest=$dist/tinymist.version
identity() {
    if command -v sha256sum >/dev/null; then
        digest=$(sha256sum < "$binary") || return 1
    else
        digest=$(shasum -a 256 < "$binary") || return 1
    fi
    printf 'version=%s\ncommit=%s\nsha256=%s\n' "$version" "$revision" "${digest%% *}"
}
if [ ! -f "$manifest" ] || [ ! -x "$binary" ] || [ "$(cat "$manifest")" != "$(identity)" ]; then
    if [ ! -d "$src" ]; then
        git clone --depth 1 --single-branch --branch "v$version" "$repo" "$src"
    fi
    status=$(git -C "$src" status --porcelain --untracked-files=all)
    if [ "$(git -C "$src" rev-parse HEAD)" != "$revision" ] ||
       [ "$(git -C "$src" rev-parse "v$version^{commit}")" != "$revision" ] ||
       [ "$(git -C "$src" remote get-url origin)" != "$repo" ] || [ -n "$status" ]; then
        echo "Expected clean upstream v$version at $revision in $src" >&2
        exit 1
    fi
    cargo build --release --locked --manifest-path "$src/Cargo.toml" \
        --target-dir "$build" -p tinymist-cli --bin tinymist
    info=$("$build/release/tinymist" --version)
    if [ "$(printf '%s\n' "$info" | head -n 1)" != "tinymist v$version" ]; then
        echo "Expected tinymist v$version" >&2
        exit 1
    fi
    mkdir -p "$dist"
    cp "$build/release/tinymist" "$binary"
    identity > "$manifest"
fi
if [ -n "$out" ]; then
    mkdir -p "$out"
    cp "$binary" "$manifest" "$out/"
fi
cat "$manifest"
