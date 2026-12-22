# The Rust port of wvt

wvt moves from C++ to Rust one module at a time, on the branch `rust-port`.
The C++ code in `src/` stays the program that ships, and the reference for the
port, until the last module is done.

## Layout

| Path | Contents |
|---|---|
| `crates/wvt-common` | `src/common`: JSON, number text, time, paths and files, log, sample ring |
| `crates/wvt-io` | `src/io`: sample formats, mapped files, BLUE, SigMF, sessions, recorder, WAV, snapshots |
| `crates/wvt-siggen` | `src/siggen`, so far the parameters, their check, and the chain files |
| `crates/wvt-ffi` | the C ABI (`libwvt_rust`), only until the cutover |
| `cpp/` | the C++ side of the C ABI: files that put Rust modules behind the headers in `src/`, and `parity_check` |
| `cmake/WvtRust.cmake` | what `-DWVT_WITH_RUST=ON` does |
| `fuzz/` | cargo-fuzz targets (nightly Rust) |

## When a module is done

1. Its C++ self-checks are ported to `cargo test`, and pass.
2. `parity_check` finds no difference between C++ and Rust on the same inputs:
   results, error texts, log lines and output files, byte for byte.
3. If other C++ code uses it: `ctest` passes with `-DWVT_WITH_RUST=ON`.
4. The table below names the C++ commit that it was ported from.

## State

Phases 0 (the workspace and the bridge) and 1 (files and parsers) are done.
A change to one of these C++ files after the commit in the table must be made in Rust too:
`git log <commit>..main -- <file>` lists them.

| C++ | Rust | Ported from | Used by C++ with `WVT_WITH_RUST` |
|---|---|---|---|
| `common/json` | `wvt_common::json` | 7f45085 | yes |
| `common/log` | `wvt_common::log` | 7f45085 | no: C++ owns the log and gets Rust's lines |
| `common/os`, `common/paths` (part) | `wvt_common::{os, time}` | 7f45085 | no |
| `common/progress`, `common/sample_ring` | `wvt_common::{progress, sample_ring}` | 7f45085 | no |
| `common/ui_util` (`fmtSI`, `parseSI`) | `wvt_common::num` | 7f45085 | no |
| `io/bluefile` | `wvt_io::bluefile` | 7f45085 | yes |
| `io/iq_file` | `wvt_io::{format, iq_file, meta}` | 7f45085 | yes |
| `io/session` | `wvt_io::{session, marker}` | 7f45085 | yes |
| `io/sigmf_annotate` | `wvt_io::sigmf_annotate` | 7f45085 | yes |
| `io/recorder`, `io/file_container` | `wvt_io::{recorder, container}` | 7f45085 | no |
| `io/wav_writer` | `wvt_io::wav` | 7f45085 | no |
| `io/snapshot` | `wvt_io::snapshot` | 7f45085 | no |
| `siggen/siggen` (parameters, chain files) | `wvt_siggen::{params, chain}` | 7f45085 | no |

"No" means that `cargo test` and (except for the log, the paths, the ring, the
progress and the snapshots) `parity_check` cover the module, but the C++ program
still runs its own.

## Commands

```sh
# In rust/
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check

# The C++ program with the Rust modules, and the comparison
cmake -S . -B build-rust -DWVT_WITH_RUST=ON
cmake --build build-rust
ctest --test-dir build-rust
build-rust/parity_check tools/fuzz/corpus --seconds 20 --seed 7        # longer, other inputs
build-rust/parity_check tools/fuzz/corpus --seconds 20 chain session   # some groups

# Fuzzing, in rust/: copy the seeds first, because cargo-fuzz adds files to the corpus
mkdir -p fuzz/corpus/json && cp ../tools/fuzz/corpus/json/* fuzz/corpus/json/
cargo +nightly fuzz run json -- -max_total_time=60       # json, meta, chain, parse_si
```

## Where Rust differs from C++

- **Messages for people are UTF-8.** A byte that is not UTF-8 shows as U+FFFD in
  error texts and log lines. Paths, data and files keep every byte.
- **PNG snapshots** have the same pixels but not the same bytes: another
  compressor (`png` instead of `stb_image_write`).
- **`core:datetime` outside the years 1903 to 9999** gives the arithmetic result
  on every system. In C++ it depends on `timegm` (macOS returns "unknown"
  before 1901).
- **Values that C++ leaves undefined**: numbers in a date that are too long for
  an `int`, and sweeps with more samples than 64 bits hold. Rust clips them.

## Not ported yet

- Windows: the guard for a mapped file whose drive goes away
  (`EXCEPTION_IN_PAGE_ERROR`). With `WVT_WITH_RUST=ON` on Windows, such a read stops wvt.
- Windows: the version number in `os::system_description`.
- `common/os`: free space, "the same file", Ctrl-C, the console and the display
  scale. They come with the modules that need them.
- `common/ui_util`: the ImGui and ImPlot parts (the UI phase).
- `siggen`: the generator and the playback cache (the DSP phase).
