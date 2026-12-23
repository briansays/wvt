#!/bin/bash
# Builds the Rust wvt on a Debian or Ubuntu computer without network access:
#
#   rust/package/offline.sh bundle FOLDER [--no-cuda ...]    with network: downloads all that is needed
#   rust/package/offline.sh build FOLDER OUTPUT              without network: installs it, then linux.sh
#
# Both computers have the same release and architecture. "bundle" takes the options --no-GROUP of
# scripts/offline-bundle.sh, which gets the packages of deps.manifest (in this folder). The bundle
# also has the Rust compiler and the source of the crates. It needs root or sudo for the packages.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
usage() { sed -n '2,9s/^# \{0,1\}//p' "$0" >&2; exit 2; }
[ $# -ge 2 ] || usage
. "$root/scripts/offline-common.sh"
detectSystem
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

# The compiler of rust-toolchain.toml, from the bundle to a folder of its own.
install_rust() {
    mkdir "$tmp/unpacked"
    tar -xJf "$1"/src/rust-*.tar.xz -C "$tmp/unpacked" --strip-components=1
    "$tmp/unpacked/install.sh" --prefix="$tmp/rust" --without=rust-docs --disable-ldconfig > /dev/null
    rm -rf "$tmp/unpacked"
    export PATH=$tmp/rust/bin:$PATH CARGO_HOME=$tmp/cargo
    mkdir "$CARGO_HOME"
}

case $1 in
bundle)
    folder=$2
    shift 2
    # The script for the C++ code, with the packages of this folder. libzmq is a crate here.
    mkdir "$tmp/scripts"
    cp "$root/scripts/offline-bundle.sh" "$root/scripts/offline-common.sh" "$here/deps.manifest" "$tmp/scripts"
    "$tmp/scripts/offline-bundle.sh" -o "$folder" --no-zmq --no-protobuf --no-test "$@"
    folder=$(cd "$folder" && pwd)
    asRoot env DEBIAN_FRONTEND=noninteractive apt-get install -y -q --no-install-recommends curl ca-certificates xz-utils
    version=$(sed -n 's/^channel = "\([0-9.]*\)"/\1/p' "$root/rust/rust-toolchain.toml")
    case $version in *.*.*) ;; *) version=$version.0 ;; esac
    name=rust-$version-$(uname -m)-unknown-linux-gnu.tar.xz
    for file in "$name" "$name.sha256"; do
        curl -fsSL --retry 3 -o "$folder/src/$file" "https://static.rust-lang.org/dist/$file"
    done
    (cd "$folder/src" && sha256sum -c "$name.sha256")
    install_rust "$folder"
    (cd "$root/rust" && cargo vendor --locked "$folder/crates" > /dev/null)
    echo "done: $folder ($(du -sh "$folder" | cut -f1)); then, without network: rust/package/offline.sh build $folder OUTPUT"
    ;;
build)
    [ $# -eq 3 ] || usage
    folder=$(cd "$2" && pwd)
    mkdir -p "$3"
    output=$(cd "$3" && pwd)
    value() { sed -n "s/^$1=//p" "$folder/bundle.info"; }
    if [ "$(value id) $(value version) $(value arch)" != "$osId $osVersion $debArch" ]; then
        echo "the bundle is for $(value id) $(value version) $(value arch), not $osId $osVersion $debArch" >&2
        exit 2
    fi
    # Only the bundle is a source of packages, and only for these commands.
    mkdir -p "$tmp/lists/partial" "$tmp/parts"
    chmod 755 "$tmp"
    echo "deb [trusted=yes] file:$folder/debs ./" > "$tmp/sources.list"
    apt=(apt-get -o "Dir::Etc::SourceList=$tmp/sources.list" -o "Dir::Etc::SourceParts=$tmp/parts"
         -o "Dir::State::Lists=$tmp/lists" -o "APT::Get::List-Cleanup=0")
    asRoot "${apt[@]}" update -q
    # shellcheck disable=SC2046
    asRoot env DEBIAN_FRONTEND=noninteractive "${apt[@]}" install -y -q --no-install-recommends \
        $(awk '{ print $2 }' "$folder/packages.txt")
    install_rust "$folder"
    printf '[source.crates-io]\nreplace-with = "bundle"\n[source.bundle]\ndirectory = "%s"\n[net]\noffline = true\n' \
        "$folder/crates" > "$CARGO_HOME/config.toml"
    "$here/linux.sh" "$output"
    echo "done: $output/build/wvt"
    ;;
*) usage ;;
esac
