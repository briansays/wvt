#!/bin/bash
# Makes the macOS app of the Rust wvt, and its package:
#
#   rust/package/macos.sh [folder]     wvt.app and wvt-<version>-macos-<arch>.dmg (default build-package/)
#
# Like the C++ package (CMakeLists.txt, "The macOS app"), and with the same scripts: the libraries
# of Homebrew are in the app, and the app is signed. It needs cargo, cmake, python3, and
# brew install pkgconf librtlsdr uhd. Variables:
#   VERSION     of the package (default: the last git tag)
#   IDENTITY    "Developer ID Application: ..." for a release (default "-": ad hoc). The .dmg is then
#               for rust/package/macos/notarize.sh
#   BUNDLE_ID   default io.github.briansays.wvt
#   FEATURES    of wvt-cli (default window,gpu,rtlsdr,uhd)
#               (bb60 needs the Signal Hound SDK, in third_party/signal_hound_sdk or SIGNALHOUND_SDK_DIR)
set -euo pipefail
cd "$(dirname "$0")/../.."
root=$PWD
out=${1:-$root/build-package}
version=${VERSION:-$(git describe --tags --abbrev=0 2> /dev/null | sed 's/^v//' || true)}
[[ $version =~ ^[0-9]+(\.[0-9]+)*$ ]] || version=1.0.0
features=${FEATURES:-window,gpu,rtlsdr,uhd}
arch=$(uname -m)
target=$(rustc -vV | sed -n 's/^host: //p')
export MACOSX_DEPLOYMENT_TARGET=13.0
# Its own folder: cargo does not compile again for another MACOSX_DEPLOYMENT_TARGET.
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$root/build-package/target}

(cd rust && cargo build --release --locked -p wvt-cli --features "$features")

mkdir -p "$out"
out=$(cd "$out" && pwd)
app=$out/wvt.app contents=$out/wvt.app/Contents
rm -rf "$app"
mkdir -p "$contents/MacOS" "$contents/Resources/manual" "$contents/Resources/examples"
# strip: the symbols are only for a debugger (cargo keeps them in its folder).
strip -S -x -o "$contents/MacOS/wvt" "$CARGO_TARGET_DIR/release/wvt-rs"
strip -S -x -o "$contents/MacOS/iqgen" "$CARGO_TARGET_DIR/release/iqgen"

sed -e "s/@WVT_BUNDLE_ID@/${BUNDLE_ID:-io.github.briansays.wvt}/" -e "s/@WVT_PLIST_VERSION@/$version/" \
    -e "s/@WVT_MACOS_MIN@/$MACOSX_DEPLOYMENT_TARGET/" rust/package/macos/Info.plist.in > "$contents/Info.plist"
plutil -lint -s "$contents/Info.plist"
cmake -DIN="$root/assets/wvt-icon.png" -DOUT="$contents/Resources/wvt.icns" -DTMP="$out" -P rust/package/macos/make_icns.cmake
python3 rust/package/documents.py "$contents/Resources" "$contents/Resources/examples" "$target" "$features"

# The search starts from the programs that cargo built: the BB60 library is next to those.
cmake -DAPP="$app" -DEXES="$CARGO_TARGET_DIR/release/wvt-rs;$CARGO_TARGET_DIR/release/iqgen" \
    -DIDENTITY="${IDENTITY:--}" -P rust/package/macos/macos_bundle.cmake

dmg=$out/wvt-$version-macos-$arch.dmg
folder=$(mktemp -d)
trap 'rm -rf "$folder"' EXIT
cp -R "$app" "$folder/"
ln -s /Applications "$folder/Applications"
rm -f "$dmg"
hdiutil create -quiet -volname "wvt $version" -srcfolder "$folder" -format UDZO "$dmg"
echo "$dmg"
