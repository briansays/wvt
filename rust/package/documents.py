#!/usr/bin/env python3
"""The documents and the examples of a package:

    package/documents.py DOCUMENTS EXAMPLES TARGET FEATURES     (two folders, and as for notices.py)
"""
import pathlib
import shutil
import sys

sys.dont_write_bytecode = True
from notices import notices  # noqa: E402

EXAMPLES = """README.md wvt.conf.example protobuf_iq.proto zmq_example_header.ini zmq_gnuradio_sub_cf32.ini
zmq_protobuf_iq.ini zmq_raw_pull_ci16.ini zmq_wvt_ci16.ini"""

if len(sys.argv) != 5:
    sys.exit(__doc__)
root = pathlib.Path(__file__).resolve().parents[2]
documents, examples = pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2])
(documents / "manual").mkdir(parents=True, exist_ok=True)
examples.mkdir(parents=True, exist_ok=True)
for name in ("README.md", "LICENSE", "THIRD_PARTY_NOTICES.md"):
    shutil.copy(root / name, documents)
for picture in (root / "assets/manual").glob("*.png"):
    shutil.copy(picture, documents / "manual")
# In a package, the pictures are next to the manual.
manual = (root / "docs/MANUAL.md").read_text(encoding="utf-8")
(documents / "MANUAL.md").write_text(manual.replace("](../assets/manual/", "](manual/"), encoding="utf-8")
for name in EXAMPLES.split():
    shutil.copy(root / "config" / name, examples)
with open(documents / "THIRD_PARTY_RUST.md", "w", encoding="utf-8") as out:
    notices(sys.argv[3], sys.argv[4], out)
