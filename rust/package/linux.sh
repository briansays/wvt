#!/bin/bash
# Builds the Rust wvt for Linux into a folder that can move to another place:
#
#   rust/package/linux.sh FOLDER       FOLDER/build/{wvt,iqgen}, FOLDER/share/ (documents, examples)
#
# RTL-SDR, USRP and the window are always in it. Variables:
#   WVT_CUDA             AUTO (the default: when nvcc is there), ON or OFF
#   SIDEKIQ_SDK_DIR      the Sidekiq SDK (default /opt/sidekiq_sdk, when it has files)
#   SIGNALHOUND_SDK_DIR  the Signal Hound SDK (default /opt/signalhound_sdk, when it has files)
set -euo pipefail
[ $# -eq 1 ] || { sed -n '2,10s/^# \{0,1\}//p' "$0" >&2; exit 2; }
mkdir -p "$1/build" "$1/share"
out=$(cd "$1" && pwd)
cd "$(dirname "$0")/../.."
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$PWD/build-package/target}
features=window,rtlsdr,uhd

# Empty (from the Dockerfile) is the same as not set.
if [ -z "${WVT_CUDA_ARCHS:-}" ]; then unset WVT_CUDA_ARCHS; fi
export PATH=$PATH:/usr/local/cuda/bin
case ${WVT_CUDA:-AUTO} in
    ON) features+=,gpu ;;
    AUTO) if command -v nvcc > /dev/null; then features+=,gpu; fi ;;
esac

export SIDEKIQ_SDK_DIR=${SIDEKIQ_SDK_DIR:-/opt/sidekiq_sdk}
if [ -d "$SIDEKIQ_SDK_DIR/sidekiq_core" ]; then features+=,skiq; fi

# The newest library for this processor. Its copy is next to wvt, with the name that the loader
# looks for, and with the libftd2xx that it needs.
sdk=${SIGNALHOUND_SDK_DIR:-/opt/signalhound_sdk}
case $(uname -m) in x86_64) machine='x86-64' ;; *) machine='aarch64' ;; esac
library=
if [ -d "$sdk/device_apis" ]; then
    while read -r file; do
        if readelf -h "$file" 2> /dev/null | tr '[:upper:]' '[:lower:]' | grep -q "machine:.*$machine"; then library=$file; fi
    done < <(find "$sdk" -name 'libbb_api.so.*.*.*' -type f | sort -V)
fi
if [ -n "$library" ]; then
    features+=,bb60
    export BB_API_DIR=$out/build/bb_api
    mkdir -p "$BB_API_DIR"
    version=${library##*.so.}
    cp "$library" "$BB_API_DIR/libbb_api.so.$version"
    ln -sf "libbb_api.so.$version" "$BB_API_DIR/libbb_api.so.${version%%.*}"
    ln -sf "libbb_api.so.$version" "$BB_API_DIR/libbb_api.so"
    if [ -f "$(dirname "$library")/libftd2xx.so" ]; then cp "$(dirname "$library")/libftd2xx.so" "$BB_API_DIR"; fi
    # An RPATH of the old kind, which the loader also uses for the libftd2xx of libbb_api. wvt must
    # not name libftd2xx itself: that has its own libusb, which would take the calls of the others.
    export RUSTFLAGS="${RUSTFLAGS:-} -C link-arg=-Wl,-rpath,\$ORIGIN/bb_api -C link-arg=-Wl,--disable-new-dtags -C link-arg=-Wl,-rpath-link,$BB_API_DIR"
fi

echo "features: $features"
(cd rust && cargo build --release --locked -p wvt-cli --features "$features")
strip -o "$out/build/wvt" "$CARGO_TARGET_DIR/release/wvt-rs"
strip -o "$out/build/iqgen" "$CARGO_TARGET_DIR/release/iqgen"
target=$(cd rust && rustc -vV | sed -n 's/^host: //p')
python3 rust/package/documents.py "$out/share" "$out/share/examples" "$target" "$features"
