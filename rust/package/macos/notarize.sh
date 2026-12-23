#!/bin/bash
# Signs, notarizes and staples the macOS package (issue #135):
#
#   rust/package/macos/notarize.sh "Developer ID Application: NAME (TEAM)" build/wvt-1.2-macos-arm64.dmg
#
# The wvt.app in the .dmg must have the same identity (WVT_CODESIGN_IDENTITY).
# The App Store Connect API key is in these variables:
#   NOTARY_KEY_FILE  the .p8 file
#   NOTARY_KEY_ID    the key ID
#   NOTARY_ISSUER    the issuer ID
set -euo pipefail
if [ $# -ne 2 ] || [ ! -f "$2" ]; then
    sed -n '2,11s/^# \{0,1\}//p' "$0" >&2
    exit 2
fi
identity=$1 dmg=$2
: "${NOTARY_KEY_FILE:?}" "${NOTARY_KEY_ID:?}" "${NOTARY_ISSUER:?}"
key=(--key "$NOTARY_KEY_FILE" --key-id "$NOTARY_KEY_ID" --issuer "$NOTARY_ISSUER")

codesign --force --sign "$identity" --timestamp "$dmg"

# notarytool exits with 0 when Apple refuses the package, so read the status.
result=$(mktemp)
trap 'rm -f "$result"' EXIT
xcrun notarytool submit "$dmg" "${key[@]}" --wait --timeout 45m --output-format json > "$result" || { cat "$result" >&2; exit 1; }
id=$(plutil -extract id raw -o - "$result")
status=$(plutil -extract status raw -o - "$result")
echo "notarization $id: $status"
if [ "$status" != Accepted ]; then
    xcrun notarytool log "$id" "${key[@]}" >&2 || true
    exit 1
fi
xcrun stapler staple "$dmg"
xcrun stapler validate "$dmg"
spctl --assess --type open --context context:primary-signature --verbose "$dmg"
