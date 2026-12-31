#!/bin/sh
# Puts what an operator of virtax with plugins needs on this computer, which is
# one that reaches the servers and is none of them: vx and virtax-install in
# VIRTAX_INSTALL_DIR, which is ~/.local/bin when it is not given, and the five
# example plugins in VIRTAX_PLUGINS_DIR, ./virtax-plugins when not given. Each
# file is held against the release's SHA256SUMS. It wants no root, and changes
# nothing else. The servers get the rest from virtax-install.
set -eu

version=${VIRTAX_VERSION:-@VERSION@}
from=${VIRTAX_BASE_URL:-https://github.com/Zeddli/control-plane-plugins-virtax/releases/download}
from=${from%/}/releases/$version
programs=${VIRTAX_INSTALL_DIR:-$HOME/.local/bin}
plugins=${VIRTAX_PLUGINS_DIR:-virtax-plugins}

die() {
    echo "install.sh: $*" >&2
    exit 1
}

for tool in curl tar awk; do
    command -v "$tool" >/dev/null 2>&1 || die "this needs $tool"
done
if command -v sha256sum >/dev/null 2>&1; then
    sum() { sha256sum "$1" | awk '{ print $1 }'; }
elif command -v shasum >/dev/null 2>&1; then
    sum() { shasum -a 256 "$1" | awk '{ print $1 }'; }
else
    die "this needs sha256sum or shasum"
fi

system=$(uname -s | tr '[:upper:]' '[:lower:]')
machine=$(uname -m)
case "$system:$machine" in
linux:x86_64 | linux:amd64) computer=linux-x86_64 ;;
linux:aarch64 | linux:arm64) computer=linux-aarch64 ;;
darwin:arm64 | darwin:aarch64) computer=darwin-arm64 ;;
*) die "there is no vx for $system on $machine in this release" ;;
esac
# Linux's programs need the GNU C library 2.34 or later: Ubuntu 22.04, Debian
# 12 and later.
if [ "$system" = linux ]; then
    has=$(getconf GNU_LIBC_VERSION 2>/dev/null | awk '{ print $2 }')
    if [ -z "$has" ] || [ "$(printf '%s\n' 2.34 "$has" | sort -V | head -n 1)" != 2.34 ]; then
        die "vx needs the GNU C library 2.34 or later, and this computer has ${has:-another}"
    fi
fi

got=$(mktemp -d)
trap 'rm -rf "$got"' EXIT
curl -fsSL --retry 3 -o "$got/SHA256SUMS" "$from/SHA256SUMS" || die "there is no release at $from"

fetch() {
    said=$(awk -v file="$1" '$2 == file || $2 == "*" file { print $1; exit }' "$got/SHA256SUMS")
    [ -n "$said" ] || die "release $version has no $1"
    curl -fsSL --retry 3 -o "$got/$1" "$from/$1"
    [ "$(sum "$got/$1")" = "$said" ] || die "$1 is not the file that the release's SHA256SUMS names"
}

# All of it is here and is right before anything is put anywhere.
fetch "vx-$computer.tar.gz"
fetch "virtax-install-$computer"
for plugin in near quota meter spread guard; do fetch "$plugin.wasm"; done
tar -xzf "$got/vx-$computer.tar.gz" -C "$got" ./vx 2>/dev/null || tar -xzf "$got/vx-$computer.tar.gz" -C "$got" vx
mv "$got/virtax-install-$computer" "$got/virtax-install"

mkdir -p "$programs" "$plugins"
for program in vx virtax-install; do
    # In one step, as the one there may be running.
    cp "$got/$program" "$programs/$program.new"
    chmod 0755 "$programs/$program.new"
    mv -f "$programs/$program.new" "$programs/$program"
done
for plugin in near quota meter spread guard; do cp "$got/$plugin.wasm" "$plugins/"; done

echo "virtax with plugins $version:"
echo "  $programs/vx and $programs/virtax-install"
echo "  $plugins/{near,quota,meter,spread,guard}.wasm"
case ":${PATH:-}:" in
*":$programs:"*) ;;
*)
    echo
    echo "Your PATH does not have $programs:"
    echo "  export PATH=\"$programs:\$PATH\""
    ;;
esac
echo
echo "A new cluster: virtax-install init writes cluster.toml, which says the rest."
echo "A cluster that runs virtax's own release goes over to this one once its cluster.toml has:"
echo "  [release]"
echo "  url = \"${from%/releases/*}\""
echo "  version = \"$version\""
