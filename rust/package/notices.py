#!/usr/bin/env python3
"""Writes the licenses of the crates in wvt, for a package:

    package/notices.py TARGET FEATURES > THIRD_PARTY_RUST.md

TARGET is that of rustc (aarch64-apple-darwin), FEATURES are those of wvt-cli (window,gpu).
Only what is linked counts, not the crates for builds and tests. THIRD_PARTY_NOTICES.md has the
libraries that are not crates. It fails for a license that is not in the list below.
"""
import json
import os
import re
import subprocess
import sys

# One of these is enough for "A OR B"; all parts of "A AND B" must be here.
KNOWN = {
    "MIT", "Apache-2.0", "Apache-2.0 WITH LLVM-exception", "Zlib", "Unlicense", "Unicode-3.0", "BSD-2-Clause",
    "BSD-3-Clause", "0BSD", "ISC", "OFL-1.1", "Ubuntu-font-1.0", "MPL-2.0", "BSL-1.0", "CC0-1.0",
}
MIT = """Permission is hereby granted, free of charge, to any person obtaining a copy of this software and
associated documentation files (the "Software"), to deal in the Software without restriction,
including without limitation the rights to use, copy, modify, merge, publish, distribute,
sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or
substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT
NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND
NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM,
DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT
OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE."""


def allowed(license):
    """An SPDX expression, or the old form with a slash."""
    text = re.sub(r"\s*/\s*", " OR ", license)
    words = re.findall(r"\(|\)|\bAND\b|\bOR\b|(?:(?!\bAND\b|\bOR\b)[^()])+", text)
    words = [w.strip() for w in words if w.strip()]
    python = {"(": "(", ")": ")", "AND": "and", "OR": "or"}
    return eval(" ".join(python.get(w) or str(w in KNOWN) for w in words), {"__builtins__": {}})  # only ( ) and or True False


def linked(meta):
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    todo = [p["id"] for p in meta["packages"] if p["name"] == "wvt-cli"]
    seen = set(todo)
    while todo:
        for dep in nodes[todo.pop()]["deps"]:
            if dep["pkg"] not in seen and any(k["kind"] is None for k in dep["dep_kinds"]):
                seen.add(dep["pkg"])
                todo.append(dep["pkg"])
    return sorted((p for p in meta["packages"] if p["id"] in seen and p["source"]), key=lambda p: (p["name"], p["version"]))


def texts(folder):
    """The license files of a crate, and those of its fonts."""
    for sub in ("", "fonts"):
        path = os.path.join(folder, sub)
        for name in sorted(os.listdir(path)) if os.path.isdir(path) else []:
            license = re.match(r"(?i)(un)?licen[sc]e|copying|notice|copyright", name) if not sub else name.endswith(".txt")
            file = os.path.join(path, name)
            if license and os.path.isfile(file):
                yield name, open(file, encoding="utf-8", errors="replace").read().strip()


def notices(target, features, out):
    folder = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
    features = ",".join("wvt-cli/" + f for f in features.split(",") if f)
    command = ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target, "--features", features]
    meta = json.loads(subprocess.run(command, cwd=folder, check=True, stdout=subprocess.PIPE).stdout)
    crates = linked(meta)
    bad = [f"{p['name']} {p['version']}: {p['license']}" for p in crates if not p["license"] or not allowed(p["license"])]
    if bad:
        sys.exit("licenses to look at:\n  " + "\n  ".join(bad))

    print("# The Rust crates in wvt\n\nMade by rust/package/notices.py. The crates below are linked into wvt, without a\nchange, and so is the standard library of Rust (MIT OR Apache-2.0, https://github.com/rust-lang/rust).\n", file=out)
    print("| Crate | Version | License | Source |\n|---|---|---|---|", file=out)
    for p in crates:
        source = p["repository"] or f"https://crates.io/crates/{p['name']}"
        print(f"| {p['name']} | {p['version']} | {p['license']} | {source} |", file=out)
    print("\n## License texts\n", file=out)
    by_text = {}
    for p in crates:
        name = f"{p['name']} {p['version']}"
        found = list(texts(os.path.dirname(p["manifest_path"])))
        if not any(re.match(r"(?i)(un)?licen[sc]e|copying", n) for n, _ in found):
            # These crates have no file, only the name of the license.
            who = ", ".join(re.sub(r"\s*<[^>]*>", "", a) for a in p["authors"]) or f"the authors of {p['name']}"
            if "MIT" in p["license"]:
                found.append(("", f"MIT License\n\nCopyright (c) {who}\n\n{MIT}"))
            else:
                found.append(("", f"Copyright {who}. License: {p['license']} (https://spdx.org/licenses)."))
        for _, text in found:
            by_text.setdefault(re.sub(r"\s+", " ", text), (text, []))[1].append(name)
    for text, names in sorted(by_text.values(), key=lambda v: (-len(v[1]), v[1])):
        print(f"### {', '.join(dict.fromkeys(names))}\n\n```text\n{text.replace('```', '` ` `')}\n```\n", file=out)


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    notices(sys.argv[1], sys.argv[2], sys.stdout)
