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

export SIGNALHOUND_SDK_DIR=${SIGNALHOUND_SDK_DIR:-/opt/signalhound_sdk}
bb60=
if [ -d "$SIGNALHOUND_SDK_DIR/device_apis/bb_series" ]; then features+=,bb60 bb60=1; fi

echo "features: $features"
(cd rust && cargo build --release --locked -p wvt-cli --features "$features")
strip -o "$out/build/wvt" "$CARGO_TARGET_DIR/release/wvt-rs"
strip -o "$out/build/iqgen" "$CARGO_TARGET_DIR/release/iqgen"
# The build puts the BB60 library, and what that needs, next to wvt.
rm -rf "$out/build/bb_api"
if [ -n "$bb60" ]; then cp -R "$CARGO_TARGET_DIR/release/bb_api" "$out/build/bb_api"; fi
target=$(cd rust && rustc -vV | sed -n 's/^host: //p')
python3 rust/package/documents.py "$out/share" "$out/share/examples" "$target" "$features"
