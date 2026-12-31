#!/usr/bin/env bash
# Configures and builds wvt for one CPU architecture (issue #71).
#
#   scripts/build.sh [options] [-- extra CMake arguments]
#
# The build folder is build.<arch> at the top of the source tree (for
# example build.arm64 or build.x86_64), or build.<arch>.<sanitizer> for a
# sanitizer build. Run scripts/build.sh --help for the options.
set -Eeuo pipefail
# A command that fails without its own message: say where.
trap 'echo "build.sh: line $LINENO: a command failed (exit $?)" >&2' ERR

root=$(cd "$(dirname "$0")/.." && pwd)

usage() {
    cat <<'EOF'
usage: scripts/build.sh [options] [-- extra CMake arguments]

Configures and builds wvt in build.<arch> (for example build.arm64).

architecture and build:
  -a, --arch ARCH        x86_64 or arm64 (also amd64, aarch64); default: this computer's
  -t, --type TYPE        Release (default), Debug, RelWithDebInfo or MinSizeRel
  -j, --jobs N           parallel compile jobs (default: all CPUs)
  -B, --build-dir DIR    use DIR instead of build.<arch>
      --toolchain FILE   CMake toolchain file (Linux: needed for another architecture)
      --clean            delete the build folder first
      --test             run the self-checks (ctest) after the build (Linux without a display:
                         under xvfb-run when it is installed)
      --offline-install DIR
                         Debian/Ubuntu without network access: install the missing packages
                         from DIR (made by scripts/offline-bundle.sh), then build. The feature
                         options below leave out their packages; --test adds Xvfb
  -n, --dry-run          show the commands, do not run them
  -h, --help             show this help

features (default: each one is on if its library is found):
      --no-rtlsdr        no RTL-SDR backend         (--with-rtlsdr: stop if it is missing)
      --no-uhd           no USRP backend (UHD)      (--with-uhd)
      --no-bb            no Signal Hound BB60       (--with-bb)
      --no-skiq          no Epiq Sidekiq            (--with-skiq)
      --no-audio         no audio playback          (--with-audio)
      --no-cuda          no CUDA GPU backend        (--with-cuda)
      --no-metal         no Metal GPU backend       (--with-metal)
      --no-protobuf      no .proto field names for the ZMQ Protobuf formats (on by default: stops if
                         libprotobuf is missing; --auto-protobuf: only if it is found)
      --no-zmq           no ZMQ streaming
      --no-dialogs       no native file dialogs (Linux: zenity)
      --no-gpu           same as --no-cuda --no-metal
      --minimal          all of the above off: file viewer, simulator and generator only

checks:
      --werror           compiler warnings are errors
      --sanitize KIND    address (ASan + UBSan) or thread (TSan); the folder gets a .KIND suffix
      --bb-sim           BB60 backend against the simulated device (no SDK needed)
      --skiq-sim         Sidekiq backend against the simulated card (no SDK needed)
      --fuzz             build the libFuzzer targets (clang only)

examples:
  scripts/build.sh                                  # this computer, all found features
  scripts/build.sh --arch x86_64 --minimal          # macOS: an Intel build on Apple silicon
  scripts/build.sh --no-cuda --no-uhd --test        # then run the self-checks
  scripts/build.sh --sanitize thread --type RelWithDebInfo
  scripts/build.sh --offline-install ../wvt-offline --no-cuda --test
  scripts/build.sh -- -DCMAKE_CUDA_ARCHITECTURES=89 # extra CMake arguments
EOF
}

die() {
    echo "build.sh: $*" >&2
    exit 2
}

normArch() {
    case "$1" in
        x86_64 | amd64 | x64) echo x86_64 ;;
        arm64 | aarch64) echo arm64 ;;
        *) return 1 ;;
    esac
}

host=$(normArch "$(uname -m)") || die "unknown host architecture $(uname -m)"
os=$(uname -s)
arch=$host
type=Release
jobs=""
dir=""
toolchain=""
clean=0
test=0
dry=0
sanitize=""
offline=""
offSkip=""   # the groups of deps.manifest that --offline-install leaves out
cmakeArgs=()
extra=()

feature() {  # feature NAME VALUE: WVT_WITH_<NAME>=<VALUE>
    cmakeArgs+=("-DWVT_WITH_$1=$2")
}

while [ $# -gt 0 ]; do
    case "$1" in
        -a | --arch) [ $# -ge 2 ] || die "$1 needs a value"; arch=$(normArch "$2") || die "unknown architecture '$2' (x86_64 or arm64)"; shift ;;
        -t | --type)
            [ $# -ge 2 ] || die "$1 needs a value"
            case "$2" in Release | Debug | RelWithDebInfo | MinSizeRel) type=$2 ;; *) die "unknown build type '$2'" ;; esac
            shift ;;
        -j | --jobs)
            [ $# -ge 2 ] || die "$1 needs a value"
            case "$2" in '' | *[!0-9]*) die "$1 wants a whole number" ;; esac
            jobs=$2; shift ;;
        -B | --build-dir) [ $# -ge 2 ] || die "$1 needs a value"; dir=$2; shift ;;
        --toolchain) [ $# -ge 2 ] || die "$1 needs a value"; toolchain=$2; shift ;;
        --clean) clean=1 ;;
        --test) test=1 ;;
        --offline-install) [ $# -ge 2 ] || die "$1 needs a value"; offline=$2; shift ;;
        -n | --dry-run) dry=1 ;;
        -h | --help) usage; exit 0 ;;
        --no-rtlsdr) feature RTLSDR OFF; offSkip="$offSkip rtlsdr" ;;
        --no-uhd) feature UHD OFF; offSkip="$offSkip uhd" ;;
        --no-bb) feature BB OFF ;;
        --no-skiq) feature SKIQ OFF; offSkip="$offSkip skiq" ;;
        --no-audio) feature AUDIO OFF ;;
        --no-cuda) feature CUDA OFF; offSkip="$offSkip cuda" ;;
        --no-metal) feature METAL OFF ;;
        --no-protobuf) feature PROTOBUF OFF; offSkip="$offSkip protobuf" ;;
        --auto-protobuf) feature PROTOBUF AUTO ;;
        --no-zmq) feature ZMQ OFF; offSkip="$offSkip zmq" ;;
        --no-dialogs) cmakeArgs+=(-DWVT_WITH_NFD=OFF); offSkip="$offSkip dialogs" ;;
        --no-gpu) feature CUDA OFF; feature METAL OFF; offSkip="$offSkip cuda" ;;
        --minimal)
            for f in RTLSDR UHD BB SKIQ AUDIO CUDA METAL PROTOBUF; do feature $f OFF; done
            offSkip="$offSkip rtlsdr uhd skiq cuda protobuf" ;;
        --with-rtlsdr) feature RTLSDR ON ;;
        --with-uhd) feature UHD ON ;;
        --with-bb) feature BB ON ;;
        --with-skiq) feature SKIQ ON ;;
        --with-audio) feature AUDIO ON ;;
        --with-cuda) feature CUDA ON ;;
        --with-metal) feature METAL ON ;;
        --werror) cmakeArgs+=(-DWVT_WERROR=ON) ;;
        --bb-sim) cmakeArgs+=(-DWVT_BB_SIM=ON) ;;
        --skiq-sim) cmakeArgs+=(-DWVT_SKIQ_SIM=ON) ;;
        --fuzz) cmakeArgs+=(-DWVT_FUZZ=ON) ;;
        --sanitize)
            [ $# -ge 2 ] || die "$1 needs a value"
            case "$2" in address | thread) sanitize=$2 ;; *) die "--sanitize wants address or thread" ;; esac
            shift ;;
        --) shift; extra=("$@"); break ;;
        *) die "unknown option '$1' (try --help)" ;;
    esac
    shift
done

if [ -n "$sanitize" ]; then cmakeArgs+=("-DWVT_SANITIZE=$sanitize"); fi
if [ -n "$toolchain" ]; then cmakeArgs+=("-DCMAKE_TOOLCHAIN_FILE=$toolchain"); fi

# Another architecture: macOS compiles for it directly; Linux needs a cross
# toolchain (compiler, sysroot and libraries for that architecture).
if [ "$arch" != "$host" ]; then
    if [ "$os" = Darwin ]; then
        echo "build.sh: note: Homebrew libraries are for $host only. If a library is found for $host," \
             "the link fails: turn it off (for example --minimal) or install $arch versions." >&2
    elif [ -z "$toolchain" ]; then
        die "a $arch build on a $host Linux needs --toolchain FILE (a CMake cross toolchain)"
    fi
fi
if [ "$os" = Darwin ]; then cmakeArgs+=("-DCMAKE_OSX_ARCHITECTURES=$arch"); fi

if [ -z "$dir" ]; then
    dir="$root/build.$arch"
    if [ -n "$sanitize" ]; then dir="$dir.$sanitize"; fi
fi
if [ -z "$jobs" ]; then
    jobs=$(getconf _NPROCESSORS_ONLN 2>/dev/null || sysctl -n hw.ncpu 2>/dev/null || echo 4)
fi

run() {
    printf '+'
    printf ' %q' "$@"
    printf '\n'
    if [ "$dry" = 0 ]; then "$@"; fi
}

# --offline-install DIR (issue #123): the packages of scripts/deps.manifest
# that this computer lacks, from the bundle of scripts/offline-bundle.sh,
# through a temporary apt source that only has the bundle.
offlineInstall() {
    local b="$1" info g pkg min alt have chosen missing="" want="" bad=""
    # shellcheck source=offline-common.sh
    . "$root/scripts/offline-common.sh"
    [ "$os" = Linux ] || die "--offline-install is for Debian and Ubuntu"
    detectSystem || exit 2
    [ -d "$b" ] && b=$(cd "$b" && pwd)
    info="$b/bundle.info"
    [ -r "$info" ] && [ -r "$b/debs/Packages" ] || die "$b is not an offline bundle (no bundle.info or debs/Packages)"
    local bId bVer bArch bGroups
    bId=$(sed -n 's/^id=//p' "$info"); bVer=$(sed -n 's/^version=//p' "$info")
    bArch=$(sed -n 's/^arch=//p' "$info"); bGroups=$(sed -n 's/^groups=//p' "$info")
    if [ "$bId $bVer $bArch" != "$osId $osVersion $debArch" ]; then
        die "the bundle is for $bId $bVer $bArch, this computer is $osId $osVersion $debArch: make the bundle on the same release and architecture"
    fi
    for g in $WVT_DEP_GROUPS; do
        inList "$g" "$offSkip" && continue
        [ "$g" = test ] && [ "$test" = 0 ] && continue
        if ! inList "$g" "$bGroups"; then
            [ "$g" = build ] && die "the bundle has no build group"
            echo "build.sh: note: the bundle has no $g group; its packages are not installed" >&2
            continue
        fi
        want="$want $g"
    done
    echo "build.sh: offline install from $b ($bId $bVer $bArch), groups:$want"
    # What is missing: each package of the groups, the first alternative
    # that is installed or in the bundle.
    while read -r g pkg min; do
        inList "$g" "$want" || continue
        [ "$g" = zmq ] && continue
        chosen=""
        for alt in ${pkg//|/ }; do
            if [ -n "$(installedVersion "$alt")" ] || grep -qx "Package: $alt" "$b/debs/Packages"; then chosen=$alt; break; fi
        done
        [ -n "$chosen" ] || die "neither this computer nor the bundle has $pkg (group $g)"
        have=$(installedVersion "$chosen")
        if [ -z "$have" ] || ! versionOk "$have" "$min"; then missing="$missing $chosen"; fi
    done < <(manifestRows "$b/deps.manifest")
    if [ -n "$missing" ]; then
        echo "build.sh: installing from the bundle:$missing"
        local tmp
        tmp=$(mktemp -d)
        mkdir -p "$tmp/lists/partial" "$tmp/parts"
        echo "deb [trusted=yes] file:$b/debs ./" > "$tmp/sources.list"
        local opt=(-o "Dir::Etc::SourceList=$tmp/sources.list" -o "Dir::Etc::SourceParts=$tmp/parts"
                   -o "Dir::State::Lists=$tmp/lists" -o "APT::Get::List-Cleanup=0")
        run asRoot apt-get "${opt[@]}" update -q
        # shellcheck disable=SC2086
        run asRoot env DEBIAN_FRONTEND=noninteractive apt-get "${opt[@]}" install -y -q --no-install-recommends $missing
        rm -rf "$tmp"
    else
        echo "build.sh: all the packages are installed"
    fi
    if [ "$dry" = 0 ]; then  # all of them now, at their versions
        while read -r g pkg min; do
            inList "$g" "$want" || continue
            [ "$g" = zmq ] && continue
            have=""
            for alt in ${pkg//|/ }; do
                have=$(installedVersion "$alt")
                if [ -n "$have" ]; then break; fi
            done
            if [ -z "$have" ] || ! versionOk "$have" "$min"; then bad="$bad $pkg${have:+ ($have < $min)}"; fi
        done < <(manifestRows "$b/deps.manifest")
        [ -z "$bad" ] || die "still missing or too old after the install:$bad"
    fi
    # The libzmq source where CMake looks before it downloads it.
    if inList zmq "$want"; then
        local tgz
        tgz=$(ls "$b"/src/zeromq-*.tar.gz 2>/dev/null | head -1 || true)
        [ -n "$tgz" ] || die "the bundle has no src/zeromq-*.tar.gz"
        run mkdir -p "$dir/_deps"
        run cp "$tgz" "$dir/_deps/"
    fi
}

if [ "$clean" = 1 ] && [ -d "$dir" ]; then run rm -rf "$dir"; fi
if [ -n "$offline" ]; then offlineInstall "$offline"; fi
run cmake -S "$root" -B "$dir" "-DCMAKE_BUILD_TYPE=$type" ${cmakeArgs[@]+"${cmakeArgs[@]}"} ${extra[@]+"${extra[@]}"}
run cmake --build "$dir" -j "$jobs"
if [ "$test" = 1 ]; then
    # Linux without a display: under xvfb-run when it is installed, so that the
    # checks that open a window run too (without one, they are skipped).
    # -noreset: else Xvfb resets after each check, and can refuse the next one.
    if [ "$os" = Linux ] && [ -z "${DISPLAY:-}" ] && command -v xvfb-run >/dev/null 2>&1; then
        run xvfb-run -a -s "-screen 0 1280x1024x24 -noreset" ctest --test-dir "$dir" --output-on-failure
    else
        run ctest --test-dir "$dir" --output-on-failure
    fi
fi
if [ "$dry" = 0 ]; then echo "build.sh: wvt is in $dir"; fi
