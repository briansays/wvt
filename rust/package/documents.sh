#!/bin/sh
# The documents and the examples of a package:
#   documents.sh DOCUMENTS EXAMPLES TARGET FEATURES     (two folders, and as for notices.py)
set -eu
cd "$(dirname "$0")/../.."
mkdir -p "$1/manual" "$2"
cp README.md LICENSE THIRD_PARTY_NOTICES.md "$1"
cp assets/manual/*.png "$1/manual"
# In a package, the pictures are next to the manual.
sed 's|](\.\./assets/manual/|](manual/|g' docs/MANUAL.md > "$1/MANUAL.md"
python3 rust/package/notices.py "$3" "$4" > "$1/THIRD_PARTY_RUST.md"
for f in README.md wvt.conf.example protobuf_iq.proto zmq_example_header.ini zmq_gnuradio_sub_cf32.ini \
    zmq_protobuf_iq.ini zmq_raw_pull_ci16.ini zmq_wvt_ci16.ini; do
    cp "config/$f" "$2"
done
