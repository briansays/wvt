#!/bin/bash
# Builds the Rust wvt on a Debian or Ubuntu computer without network access:
#
#   rust/package/offline.sh bundle FOLDER [--no-cuda ...]    with network: downloads all that is needed
#   rust/package/offline.sh build FOLDER OUTPUT              without network: installs it, then linux.sh
#
# Both computers have the same release and architecture. The packages are those of deps.manifest (in
# this folder), with all their dependencies; --no-skiq, --no-dialogs or --no-cuda leaves a group
# out. The bundle also has the Rust compiler and the source of the crates. It needs root or sudo.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
usage() { sed -n '2,9s/^# \{0,1\}//p' "$0" >&2; exit 2; }
die() { echo "offline.sh: $*" >&2; exit 2; }
[ $# -ge 2 ] || usage
if [ ! -r /etc/os-release ] || ! command -v dpkg apt-get > /dev/null; then die "this needs Debian or Ubuntu"; fi
system=$(. /etc/os-release && echo "$ID $VERSION_ID") arch=$(dpkg --print-architecture)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

as_root() {
    if [ "$(id -u)" = 0 ]; then "$@"; else sudo "$@"; fi
}
apt_get() { as_root env DEBIAN_FRONTEND=noninteractive apt-get "$@"; }

# Downloads the packages of the manifest and all below them, down to the base system: the computer
# that builds can have fewer packages than this one. Makes debs/ (a source for apt) and packages.txt.
get_packages() {
    local folder=$1 without=" $2 " group package least version top=()
    while read -r group package least _; do
        case $group in '' | '#'*) continue ;; esac
        case $without in *" $group "*) continue ;; esac
        version=$(apt-cache policy "$package" | awk '/^  Candidate:/ { print $2 }')
        case $version in '' | '(none)') die "$system has no package $package; leave the group out with --no-$group" ;; esac
        if [ "$least" != - ] && ! dpkg --compare-versions "$version" ge "$least"; then
            die "$package $version is older than $least; leave the group out with --no-$group"
        fi
        top+=("$package")
    done < "$here/deps.manifest"
    printf '%s\n' "${top[@]}" > "$folder/packages.txt"
    # Of the alternatives in the dependencies, only those that this release has.
    apt-cache depends --recurse --no-recommends --no-suggests --no-conflicts --no-breaks --no-replaces --no-enhances \
        "${top[@]}" | grep -v '^[[:space:]<]' | sort -u | xargs apt-cache policy |
        awk '/^[^ ]/ { name = $1; sub(/:$/, "", name) } /^  Candidate:/ && $2 != "(none)" { print name }' |
        sort -u > "$tmp/all"
    echo "downloading $(wc -l < "$tmp/all") packages"
    (cd "$folder/debs" && xargs apt-get download -q < "$tmp/all" && apt-ftparchive packages . > Packages && apt-ftparchive release . > Release)
    for package in "${top[@]}"; do
        compgen -G "$folder/debs/${package}_*.deb" > /dev/null || die "$package was not downloaded"
    done
}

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
    without=
    for option in "$@"; do
        group=${option#--no-}
        case $group in build | rtlsdr | uhd) die "the build needs the group $group" ;; esac
        if [ "$group" = "$option" ] || ! grep -q "^$group " "$here/deps.manifest"; then die "unknown option $option"; fi
        without+=" $group"
    done
    if [ -e "$folder" ] && [ -n "$(ls -A "$folder")" ]; then die "$folder exists and is not empty"; fi
    mkdir -p "$folder/debs" "$folder/src"
    folder=$(cd "$folder" && pwd)
    apt_get update -q
    apt_get install -y -q --no-install-recommends apt-utils curl ca-certificates xz-utils
    get_packages "$folder" "$without"
    echo "system=$system $arch" > "$folder/bundle.info"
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
    of=$(sed -n 's/^system=//p' "$folder/bundle.info")
    [ "$of" = "$system $arch" ] || die "the bundle is for $of, not $system $arch"
    # Only the bundle is a source of packages, and only for these commands.
    mkdir -p "$tmp/lists/partial" "$tmp/parts"
    chmod 755 "$tmp"
    echo "deb [trusted=yes] file:$folder/debs ./" > "$tmp/sources.list"
    apt=(-o "Dir::Etc::SourceList=$tmp/sources.list" -o "Dir::Etc::SourceParts=$tmp/parts"
         -o "Dir::State::Lists=$tmp/lists" -o "APT::Get::List-Cleanup=0")
    apt_get "${apt[@]}" update -q
    # shellcheck disable=SC2046
    apt_get "${apt[@]}" install -y -q --no-install-recommends $(cat "$folder/packages.txt")
    install_rust "$folder"
    printf '[source.crates-io]\nreplace-with = "bundle"\n[source.bundle]\ndirectory = "%s"\n[net]\noffline = true\n' \
        "$folder/crates" > "$CARGO_HOME/config.toml"
    "$here/linux.sh" "$output"
    echo "done: $output/build/wvt"
    ;;
*) usage ;;
esac
