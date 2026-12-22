# The Rust port of wvt

wvt moves from C++ to Rust one module at a time, on the branch `rust-port`.
The C++ code in `src/` stays the program that ships, and the reference for the
port, until the last module is done.

## Layout

| Path | Contents |
|---|---|
| `crates/wvt-common` | `src/common`: JSON, number text, time, paths and files, log, sample ring |
| `crates/wvt-io` | `src/io`: sample formats, mapped files, BLUE, SigMF, sessions, recorder, WAV, snapshots |
| `crates/wvt-dsp` | `src/dsp`: FFT, filters, the engine, detection, suppression, export, analysis |
| `crates/wvt-siggen` | `src/siggen`: waveforms, chain files, playback, previews, output to files, transmit limits |
| `crates/wvt-audio` | `src/audio`: demodulation to audio, the sound card, playback of files and live streams, export to WAV |
| `crates/wvt-ffi` | the C ABI (`libwvt_rust`), only until the cutover |
| `cpp/` | the C++ side of the C ABI: files that put Rust modules behind the headers in `src/`, `parity_check`, and `parity_dsp` and `parity_siggen` for the signal processing |
| `cmake/WvtRust.cmake` | what `-DWVT_WITH_RUST=ON` does |
| `fuzz/` | cargo-fuzz targets (nightly Rust) |

## When a module is done

1. Its C++ self-checks are ported to `cargo test`, and pass.
2. `parity_check` finds no difference between C++ and Rust on the same inputs:
   results, error texts, log lines and output files, byte for byte.
3. If other C++ code uses it: `ctest` passes with `-DWVT_WITH_RUST=ON`.
4. Signal processing: `parity_dsp` or `parity_siggen` finds no difference over its
   limits (those of single-precision rounding; whole numbers must be the same), and
   `parity_dsp --bench 64` and `parity_siggen --bench` show no row slower than C++.
5. The table below names the C++ commit that it was ported from.

## State

Phases 0 (the workspace and the bridge), 1 (files and parsers) and 2 (signal
processing on the CPU, the generator and the audio) are done.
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
| `siggen/siggen` | `wvt_siggen::{params, chain, describe, generator, playback, bus}` | 7f45085 | no |
| `siggen/siggen_out` (without `TxEngine`) | `wvt_siggen::{file_job, preview, tx_limits}` | 7f45085 | no |
| `dsp/dsp`, `dsp/density`, `dsp/measure` | `wvt_dsp::{fft, filter, parallel, density, measure}` | 7f45085 | no |
| `dsp/engine` (without the GPU paths) | `wvt_dsp::{engine, worker}` | 7f45085 | no |
| `dsp/detect`, `dsp/live_detect` | `wvt_dsp::{detect, live_detect}` | 7f45085 | no |
| `dsp/suppress`, `dsp/suppress_scan` | `wvt_dsp::suppress` | 7f45085 | no |
| `dsp/extract` (without the GPU path) | `wvt_dsp::extract` | 7f45085 | no |
| `dsp/analysis`, `dsp/analysis_json` | `wvt_dsp::analysis` | 7f45085 | no |
| `audio/audio_dsp` | `wvt_audio::{demod, filter}` | 7f45085 | no |
| `audio/audio_out`, `audio/audio_engine` | `wvt_audio::{ring, output, engine, export}` | 7f45085 | no |

"No" means that `cargo test` and (except for the log, the paths, the ring, the
progress, the snapshots, and `audio_out` and `audio_engine`) `parity_check`, `parity_dsp` or `parity_siggen` cover the module, but the C++ program
still runs its own.

## Commands

```sh
# In rust/
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check

cargo test -p wvt-audio -- --ignored        # a second of muted audio on the sound card

# The C++ program with the Rust modules, and the comparison
cmake -S . -B build-rust -DWVT_WITH_RUST=ON
cmake --build build-rust
ctest --test-dir build-rust
build-rust/parity_check tools/fuzz/corpus --seconds 20 --seed 7        # longer, other inputs
build-rust/parity_check tools/fuzz/corpus --seconds 20 chain session   # some groups
build-rust/parity_dsp --seconds 10 --seed 7 suppress scan               # signal processing
build-rust/parity_dsp --bench 64                                        # the times, alone on the computer

build-rust/parity_dsp --bench 8 audio                                   # only the audio
build-rust/parity_siggen --seconds 10 --seed 7 run file                 # the generator
build-rust/parity_siggen --bench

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

- **The FFT** is vDSP on macOS, as in C++: `rustfft` is 1.2 to 2.1 times slower
  there from 1024 points up. Other systems use `rustfft` in place of the radix-2
  FFT in `dsp/dsp.cpp`.
- **Equal elements keep their order** in Rust sorts. `std::sort` leaves them in any
  order, and the tracks of the detection can depend on it.
- **Cancel (suppression)** takes the chirp rate of a block from the frequencies of
  the first pass. In C++, the second pass (`Suppressor::fitTones`) changes these
  frequencies while other threads read them, so its result can change from run to
  run. `parity_dsp` compares with a C++ copy that has this fixed.
- **Cancel with boxes of different block lengths**: `Suppressor::subtractTones`
  stops at the first block that starts after the samples it needs, but a longer
  block after that one can still reach them. Rust goes on to all of them.
- **The text report of an analysis** keeps lines of any length. C++ cuts them at
  1023 bytes: a long list of PRI groups ends in the middle of a number.
- **A change to a recording that cannot be loaded** makes the generator silent, as
  `siggen.h` says. In C++ it goes on with the pulse or the chain item from before
  the change, over and over (`SigGen::apply` keeps `tmpl_`).
- **The description of a waveform** keeps its whole level text. C++ cuts it at 39
  characters, which only levels of 10^15 dBFS reach.
- **The sound card** is opened through `cpal` instead of `miniaudio`, at its own sample
  rate, and the callback resamples. To ask for 48 kHz would change the rate of the
  device for every program on macOS. To build on Linux, this needs `libasound2-dev`
  and `pkg-config`; without the feature `output` it needs neither.
- **A sound card that goes away** while it plays shows as an error in the statistics.

## Not ported yet

- Windows: the guard for a mapped file whose drive goes away
  (`EXCEPTION_IN_PAGE_ERROR`). With `WVT_WITH_RUST=ON` on Windows, such a read stops wvt.
- Windows: the version number in `os::system_description`.
- `common/os`: Ctrl-C, the console and the display
  scale. They come with the modules that need them.
- `common/ui_util`: the ImGui and ImPlot parts (the UI phase).
- `siggen/siggen_out`: `TxEngine` (the radio phase).
