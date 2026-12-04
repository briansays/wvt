# Shared by scripts/offline-bundle.sh and scripts/build.sh --offline-install
# (issue #123): the manifest, the groups, and the system checks. Sourced, not run.

# The groups of scripts/deps.manifest, in order. build cannot be left out.
WVT_DEP_GROUPS="build protobuf zmq rtlsdr uhd skiq dialogs cuda test"

# manifestRows FILE: "GROUP PACKAGE MIN" for each package line of the manifest.
manifestRows() {
    awk '!/^[[:space:]]*(#|$)/ { print $1, $2, $3 }' "$1"
}

# groupKnown NAME: true if NAME is a group of the manifest.
groupKnown() {
    case " $WVT_DEP_GROUPS " in *" $1 "*) return 0 ;; *) return 1 ;; esac
}

# inList WORD "LIST": true if WORD is a word of LIST.
inList() {
    case " $2 " in *" $1 "*) return 0 ;; *) return 1 ;; esac
}

# The distribution and architecture of this computer: sets osId, osVersion,
# osCodename and debArch. False (with a message) if it is not Debian or Ubuntu.
detectSystem() {
    if [ ! -r /etc/os-release ] || ! command -v dpkg >/dev/null 2>&1 || ! command -v apt-get >/dev/null 2>&1; then
        echo "this needs Debian or Ubuntu (dpkg and apt-get); other systems are not supported yet" >&2
        return 1
    fi
    osId=$(. /etc/os-release && echo "${ID:-}")
    osVersion=$(. /etc/os-release && echo "${VERSION_ID:-}")
    osCodename=$(. /etc/os-release && echo "${VERSION_CODENAME:-}")
    debArch=$(dpkg --print-architecture)
}

# asRoot CMD...: runs CMD as root, through sudo when this is not root.
asRoot() {
    if [ "$(id -u)" = 0 ]; then
        "$@"
    elif command -v sudo >/dev/null 2>&1; then
        sudo "$@"
    else
        echo "this needs root to run: $* (no sudo)" >&2
        return 1
    fi
}

# versionOk HAVE MIN: true if MIN is "-" or HAVE >= MIN (Debian version order).
versionOk() {
    [ "$2" = - ] || dpkg --compare-versions "$1" ge "$2"
}

# installedVersion PKG: the installed version, or nothing. It always
# succeeds: dpkg-query fails for a package that it does not know, and with
# pipefail that would end a caller that runs under set -e.
installedVersion() {
    { dpkg-query -W -f='${db:Status-Abbrev} ${Version}\n' "$1" 2>/dev/null || true; } | awk '$1 == "ii" { print $2; exit }'
}
