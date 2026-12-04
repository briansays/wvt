#!/usr/bin/env bash
# Downloads what wvt needs to build, for a computer without network access
# (issue #123): the packages of scripts/deps.manifest with all of their
# dependencies, and the libzmq source. Run it on a Debian or Ubuntu computer
# (or container) with network access, of the same release and architecture as
# the computer that will build. Then copy the folder there and run
#
#   scripts/build.sh --offline-install FOLDER
#
# Run scripts/offline-bundle.sh --help for the options.
set -Eeuo pipefail
# A command that fails without its own message: say where.
trap 'echo "offline-bundle.sh: line $LINENO: a command failed (exit $?)" >&2' ERR

root=$(cd "$(dirname "$0")/.." && pwd)
# shellcheck source=offline-common.sh
. "$root/scripts/offline-common.sh"

usage() {
    cat <<'EOF'
usage: scripts/offline-bundle.sh [options]

Downloads the packages of scripts/deps.manifest, with all of their dependencies,
and the libzmq source, into a folder for scripts/build.sh --offline-install.
Run it on Debian or Ubuntu with network access, of the same release and
architecture as the computer that will build. It needs root (or sudo) for
apt-get update, and to install apt-utils and curl when they are missing.

  -o, --output DIR    the folder to make (default: wvt-offline-<id>-<version>-<arch>);
                      it must not exist, or be empty
      --no-GROUP      leave out a group: protobuf, zmq, rtlsdr, uhd, skiq, dialogs,
                      cuda or test (build is always in)
      --no-devices    same as --no-rtlsdr --no-uhd --no-skiq
  -h, --help          show this help

The groups (scripts/deps.manifest):
  build      compiler, CMake, X11, OpenGL, ALSA         protobuf  libprotobuf (.proto names)
  zmq        the libzmq source (draft API)              rtlsdr    librtlsdr
  uhd        UHD (USRP) and boost                       skiq      the libraries of the Sidekiq SDK
  dialogs    zenity (file dialogs)                      cuda      the CUDA toolkit (several GB)
  test       Xvfb for the self-checks that need a window

examples:
  scripts/offline-bundle.sh                       # everything
  scripts/offline-bundle.sh --no-cuda             # without the CUDA toolkit
  docker run --rm -v "$PWD:/src" -w /src ubuntu:24.04 scripts/offline-bundle.sh -o wvt-offline
EOF
}

die() {
    echo "offline-bundle.sh: $*" >&2
    exit 2
}

out=""
skip=""
while [ $# -gt 0 ]; do
    case "$1" in
        -o | --output) [ $# -ge 2 ] || die "$1 needs a value"; out=$2; shift ;;
        --no-devices) skip="$skip rtlsdr uhd skiq" ;;
        --no-build) die "the build group cannot be left out" ;;
        --no-*)
            g=${1#--no-}
            groupKnown "$g" || die "unknown option '$1' (try --help)"
            skip="$skip $g" ;;
        -h | --help) usage; exit 0 ;;
        *) die "unknown option '$1' (try --help)" ;;
    esac
    shift
done

detectSystem || exit 2
groups=""
for g in $WVT_DEP_GROUPS; do inList "$g" "$skip" || groups="$groups $g"; done
groups=${groups# }
[ -n "$out" ] || out="wvt-offline-$osId-$osVersion-$debArch"
if [ -e "$out" ] && [ -n "$(ls -A "$out" 2>/dev/null)" ]; then die "$out exists and is not empty"; fi
mkdir -p "$out/debs" "$out/src"
out=$(cd "$out" && pwd)
manifest="$root/scripts/deps.manifest"
echo "offline-bundle.sh: $osId $osVersion ($osCodename) $debArch; groups: $groups"

# The tools of this script.
needTools=""
command -v apt-ftparchive >/dev/null 2>&1 || needTools="$needTools apt-utils"
if inList zmq "$groups" && ! command -v curl >/dev/null 2>&1; then needTools="$needTools curl ca-certificates"; fi
asRoot apt-get update -q
if [ -n "$needTools" ]; then
    echo "offline-bundle.sh: installing the tools of this script:$needTools"
    # shellcheck disable=SC2086
    asRoot env DEBIAN_FRONTEND=noninteractive apt-get install -y -q --no-install-recommends $needTools
fi

# The packages: the first alternative that this release has, at the
# version of the manifest or later.
candidate() {
    apt-cache policy "$1" 2>/dev/null | awk '/^  Candidate:/ { print $2; exit }'
}
top=""
: > "$out/packages.txt"
while read -r g pkg min; do
    inList "$g" "$groups" || continue
    [ "$g" = zmq ] && continue
    chosen=""
    for alt in ${pkg//|/ }; do
        c=$(candidate "$alt")
        if [ -n "$c" ] && [ "$c" != "(none)" ]; then
            chosen=$alt
            break
        fi
    done
    [ -n "$chosen" ] || die "$osId $osVersion has no package $pkg (group $g); leave the group out with --no-$g"
    versionOk "$c" "$min" || die "$chosen $c is older than $min (group $g); leave the group out with --no-$g"
    echo "$g $chosen $min $c" >> "$out/packages.txt"
    top="$top $chosen"
done < <(manifestRows "$manifest")

# All their dependencies, down to the base system: the computer that builds
# can have fewer packages than this one. Recommended packages are left out, as
# build.sh --offline-install installs without them.
echo "offline-bundle.sh: resolving the dependencies of $(echo "$top" | wc -w | tr -d ' ') packages"
# shellcheck disable=SC2086
all=$(apt-cache depends --recurse --no-recommends --no-suggests --no-conflicts --no-breaks --no-replaces \
          --no-enhances $top | grep -v '^[[:space:]<]' | sort -u)
# Only the ones with a candidate (a dependency can have alternatives that this release lacks).
# shellcheck disable=SC2086
get=$(apt-cache policy $all 2>/dev/null | awk '
    /^[^ ]/ { name = $1; sub(/:$/, "", name) }
    /^  Candidate:/ && $2 != "(none)" { print name }' | sort -u)
echo "offline-bundle.sh: downloading $(echo "$get" | wc -w | tr -d ' ') packages into $out/debs"
# shellcheck disable=SC2086
(cd "$out/debs" && apt-get download -q $get)
for p in $top; do
    ls "$out/debs/${p}_"*.deb >/dev/null 2>&1 || die "$p was not downloaded"
done
(cd "$out/debs" && apt-ftparchive packages . > Packages && apt-ftparchive release . > Release)

# The libzmq source, as CMake downloads it (URL and SHA-256 from CMakeLists.txt).
if inList zmq "$groups"; then
    cm="$root/CMakeLists.txt"
    zver=$(sed -n 's/^set(WVT_ZMQ_VERSION \([^)]*\))$/\1/p' "$cm")
    zsha=$(sed -n 's/^set(WVT_ZMQ_SHA256 \([0-9a-f]*\))$/\1/p' "$cm")
    zurl=$(sed -n 's/^set(WVT_ZMQ_URL "\([^"]*\)")$/\1/p' "$cm")
    zurl=${zurl//\$\{WVT_ZMQ_VERSION\}/$zver}
    zmin=$(manifestRows "$manifest" | awk '$1 == "zmq" { print $3 }')
    [ -n "$zver" ] && [ -n "$zsha" ] && [ -n "$zurl" ] || die "cannot read WVT_ZMQ_VERSION, WVT_ZMQ_URL or WVT_ZMQ_SHA256 in $cm"
    [ "$zver" = "$zmin" ] || die "deps.manifest has libzmq $zmin, CMakeLists.txt $zver: make them the same"
    ztgz="$out/src/zeromq-$zver.tar.gz"
    echo "offline-bundle.sh: downloading $zurl"
    curl -fsSL --retry 3 -o "$ztgz" "$zurl"
    got=$(sha256sum "$ztgz" | awk '{ print $1 }')
    [ "$got" = "$zsha" ] || die "$ztgz has the SHA-256 $got, not $zsha"
fi

cp "$manifest" "$out/deps.manifest"
commit=$(git -C "$root" rev-parse --short HEAD 2>/dev/null || echo unknown)
cat > "$out/bundle.info" <<EOF
# wvt offline bundle (scripts/offline-bundle.sh). scripts/build.sh --offline-install reads it.
id=$osId
version=$osVersion
codename=$osCodename
arch=$debArch
groups=$groups
created=$(date -u +%Y-%m-%dT%H:%M:%SZ)
wvt=$commit
EOF
echo "offline-bundle.sh: done: $out ($(du -sh "$out" | awk '{ print $1 }'), $(ls "$out/debs" | grep -c '\.deb$') packages)"
echo "offline-bundle.sh: on the computer without network: scripts/build.sh --offline-install $out"
