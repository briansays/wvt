# The Rust port of wvt

wvt moved from C++ to Rust one module at a time, on the branch `rust-port`, which was merged into
`main` on 2026-12-24 (#180). The Rust program is now the one that ships. The C++ code in `src/` is
only the reference for the port, until it is deleted (see [State](#state)). The manual tells how to
build and package the Rust program.

## Layout

| Path | Contents |
|---|---|
| `crates/wvt-common` | `src/common`: JSON, number text, time, paths and files, log, sample ring |
| `crates/wvt-io` | `src/io`: sample formats, mapped files, BLUE, SigMF, sessions, recorder, WAV, snapshots |
| `crates/wvt-gpu` | `src/gpu`: when to use the GPU, and what to do after an error. The kernels are in `kernels/` |
| `crates/wvt-dsp` | `src/dsp`: FFT, filters, the engine, detection, suppression, export, analysis |
| `crates/wvt-siggen` | `src/siggen`: waveforms, chain files, playback, previews, output to files, transmit limits |
| `crates/wvt-audio` | `src/audio`: demodulation to audio, the sound card, playback of files and live streams, export to WAV |
| `crates/wvt-net` | `src/net` (without the ZMQ sockets): the message of the stream, TCP, format files, Protobuf |
| `crates/wvt-live` | `src/device` and `net/zmq_pub`: devices, the radios (RTL-SDR and BB60 so far), the simulator, ZMQ, publisher and receiver, the live engine, recording on a signal |
| `crates/wvt-gui` | `src/app/app*`: the window, so far the viewer of recordings and the live streams |
| `crates/wvt-cli` | `src/app/{cli,config,main}`: the program `wvt-rs`, the functions of wvt that need no window, and the start of the window |
| `crates/wvt-ffi` | the C ABI (`libwvt_rust`), only until the C++ code is deleted |
| `cpp/` | `gpu_shim.cpp`, the C functions around the GPU kernels; and the C++ side of the C ABI: files that put Rust modules behind the headers in `src/`, `parity_check`, `parity_dsp` and `parity_siggen` for the signal processing, `parity_net` for the messages, and `parity_radio` for the radios |
| `kernels/` | the GPU kernels for Metal and CUDA, and their interface. The C++ program uses them too |
| `sim/` | simulated radio libraries, for tests without hardware |
| `package/` | the packages of `wvt-rs`, with the name `wvt`: the macOS app, the ZIP for Windows, a Linux folder, an offline build; and the licenses of the crates. The Docker image is in `../docker` |
| `cmake/WvtRust.cmake` | what `-DWVT_WITH_RUST=ON` does |
| `fuzz/` | cargo-fuzz targets (nightly Rust), and their first inputs in `seeds/` |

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

Phases 0 (the workspace and the bridge), 1 (files and parsers), 2 (signal
processing on the CPU, the generator and the audio) and 3 (the network and `wvt-rs`)
are done. Phase 4, the radios, is done with simulated libraries, and with a real
RTL-SDR and B205mini; the BB60 and the Sidekiq come before the C++ code goes. Of phase 5, the window, the viewer of recordings, the export of a
region, the audio, the live window and the generator are done (streams and transmissions with
simulated devices), the analysis, the suppression and the GPU.

Of phase 6, the cutover, these are done:
`iqgen`, the macOS app with its `.dmg` (also files from Finder, and an orderly Quit), the Linux
folder, the build without network, the Docker image, the ZIP for Windows,
`release.yml` (a version tag drafts a release with the source; run by hand, it makes the Rust packages), and the manual with its pictures. The C++ build is
no longer in the manual: refer to `docs/MANUAL.md` in commit dcbe812, the last one on `main` before the
merge. `docker/` and `build.yml` are for the Rust
program, and what it uses is no longer in `src/`, `cmake/`, `scripts/` and `third_party/`. Only
`ctest` (`rust/check.sh`, and the job `bridge` of `rust.yml`) still checks the C++ program.

The tests `gpu_check` and `gpu` passed on an NVIDIA GPU (the user's test, Ubuntu 24.04, 2026-12-23).

Before the C++ code goes: the test with a real BB60, to transmit with a real USRP and a real Sidekiq
(#172). Then, in one change:

- delete `src/`, `CMakeLists.txt`, `CMakePresets.json`, `vcpkg.json`, `.clang-tidy`, `cmake/`, `scripts/`,
  `third_party/` (not the folders of the SDKs, which are not in git), and `tools/` without `manual/` and `icon/`;
- delete `crates/wvt-ffi`, `cmake/`, and of `cpp/` all but `gpu/`, `gpu_shim.cpp` and `skiq_shim.cpp`;
- `wvt-cli/tests/against_cpp.rs` stays, without the parts for `WVT`: it compares with the recorded answers;
- in `check.sh` and `rust.yml`, take out the C++ builds; the paths in `rust.yml`;
- `THIRD_PARTY_NOTICES.md` without the libraries that only C++ uses.

The checks that go with it have a replacement: `rust/check.sh rust_asan rust_tsan` for the sanitizers, and
`wvt-cli/tests/program.rs` for the runs in `tools/*.cmake`.

`wvt-cli/tests/recorded/` has what the C++ program answered to the runs of `against_cpp.rs`. With `WVT` the
tests compare with the program itself, without it with these files (on Windows they are skipped: the messages
are those of Unix). To record them again, for a wanted change, see the top of `against_cpp.rs`; after the C++
code is gone, change the file by hand.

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
| `dsp/engine` | `wvt_dsp::{engine, worker}` | 7f45085 | no |
| `gpu/gpu`, `gpu/gpu_common` | `wvt_gpu`, `rust/cpp/gpu_shim.cpp` | 7f45085 | no |
| `gpu/gpu_metal`, `gpu/gpu_cuda` | not ported: Rust links them | | |
| `dsp/detect`, `dsp/live_detect` | `wvt_dsp::{detect, live_detect}` | 8ca04d2 | no |
| `dsp/suppress`, `dsp/suppress_scan` | `wvt_dsp::suppress` | 8ca04d2 | no |
| `dsp/extract` | `wvt_dsp::extract` | 7f45085 | no |
| `dsp/analysis`, `dsp/analysis_json` | `wvt_dsp::analysis` | 7f45085 | no |
| `audio/audio_dsp` | `wvt_audio::{demod, filter}` | 7f45085 | no |
| `audio/audio_out`, `audio/audio_engine` | `wvt_audio::{ring, output, engine, export}` | 7f45085 | no |
| `net/zmq_wire`, `net/stream_tcp` | `wvt_net::{wire, tcp, poll}` | ea96b97 | yes |
| `net/zmq_format`, `net/zmq_format_proto`, `net/protobuf_wire`, `net/proto_schema` | `wvt_net::{format, pb}` | ea96b97 | yes: `wvt` then needs no libprotobuf |
| `net/zmq_pub`, `device/sdr_zmq` | `wvt_live::{zmq, publish, receive}` | ea96b97 | no |
| `device/sdr_device`, `device/sdr_sim`, `device/sdr_siggen` | `wvt_live::{device, synthetic}` | ea96b97 | no |
| `device/live`, `device/live_signals` | `wvt_live::{live, signals}` | ea96b97 | no |
| `device/sdr_rtlsdr` | `wvt_live::rtlsdr` | 958bab2 | yes, with librtlsdr 0.6.0 or newer; works with a real RTL-SDR (the user's test, 2026-12-23) |
| `device/sdr_bb60` | `wvt_live::bb60` | 958bab2 | yes, with the Signal Hound SDK or `WVT_BB_SIM`; not tested with a real device yet |
| `device/sdr_skiq`, `device/sdr_tx` | `wvt_live::{skiq, transmit}`, `rust/cpp/skiq_shim.cpp` | 958bab2 | yes, with the Sidekiq SDK or `WVT_SKIQ_SIM`; receives with a real card (the user's test, 2026-12-23); not yet tested: to transmit (#172) |
| `device/sdr_uhd` | `wvt_live::uhd` | 958bab2 | yes, with UHD or `WVT_UHD_SIM`; receives with a real B205mini (the user's test, 2026-12-23); not yet tested: to transmit |
| `siggen/siggen_out`: `TxEngine` | `wvt_live::tx_engine` | 958bab2 | no |
| `app/cli`, `app/config`, `app/main` (without the window) | `wvt_cli` | ea96b97 | no |
| `tools/iqgen` | `iqgen` of `wvt-cli` | ea96b97 | no |

"No" means that `cargo test` and (except for the log, the paths, the ring, the
progress, the snapshots, and `audio_out` and `audio_engine`) `parity_check`, `parity_dsp`, `parity_siggen`, `parity_net`, `parity_radio` or the tests of `wvt-cli` cover the module, but the C++ program
still runs its own.

## The window

`wvt-gui` draws with egui on wgpu (Metal, Vulkan, Direct3D 12 or OpenGL). `wvt-rs` has it with the
feature `window`. It needs Rust 1.95: `rust-toolchain.toml` sets that for this folder. The other
crates stay at the `rust-version` of `Cargo.toml`.

| C++ | Rust | Ported from |
|---|---|---|
| `app/app`, `app/app_menu`, `app/app_audio`, `app/app_export`, `app/app_measure`, `app/app_session`, `app/app_snapshot` (the file mode) | `wvt_gui` | 7f45085 |
| `app/app_live` | `wvt_gui::ui::{live, device, stream}`, `history` | 7f45085 |
| `app/app_siggen`, `app/app_chain` | `wvt_gui::ui::{siggen, chain, transmit}` | 7f45085 |
| `app/app_analysis` (the window, its tabs, the session) | `wvt_gui::ui::analysis` | 7f45085 |
| `app/app_suppress` | `wvt_gui::ui::suppress` | 7f45085 |
| ImPlot | `wvt_gui::plot`, `axis` | |
| `app/platform_headless`, `app/sw_renderer` | `wvt_gui::offscreen` | |

- `ui/tests.rs` moves a made-up mouse over the whole window and finds the controls by their
  texts. It needs no graphics driver. `ui/tests/generator.rs` does so with the generator; the
  transmitter (its three steps, its limits, and each way it stops) is tested with the simulated
  USRP: `cargo test -p wvt-gui --features uhd-sim generator::`.
- `lib.rs` tests the pictures: the colors of the waterfall, and the snapshots. On Linux, Mesa is
  enough. Without a driver these tests pass and say so, or fail with `WVT_NEED_GPU=1`.
- `tests/against_cpp.rs` of `wvt-cli` compares the sessions that both programs write with
  `--headless --session-out`: the same view, levels, channel and markers.
- To compare the look: `--headless --screenshot F` with the same `--geometry` for both.

- On macOS, `finder.rs` takes files from Finder and the Dock, and closes the window for a Quit, so
  that a recording is complete. It adds two methods to the application delegate of winit 0.30,
  because winit accepts no other delegate.

A trial before the port, with the live waterfall of the simulator on an Apple M5, had these times
(8192 columns, 4096 rows, 100 rows/s; the code is in commit a48ab43): 2.0 ms of the main thread
per frame, against 4.7 ms in C++, and 887 MB of memory against 689 MB. New colors for all
rows took 30 to 40 ms; now the texture holds levels and the shader makes the colors.

## The GPU

Without the feature `gpu` of `wvt-cli` all signals are processed on the CPU, and `--gpu on` is an
error. With it, `crates/wvt-gpu/build.rs` compiles `kernels/gpu/gpu_metal.mm` (macOS) or
`kernels/gpu/gpu_cuda.cu` (Linux and Windows, with nvcc of the CUDA toolkit 12.0 or later) without a
change, and `cpp/gpu_shim.cpp`. The headers in `cpp/gpu` take the place of `src/io/iq_file.h` and
`src/common/progress.h`: the kernels read the file that Rust has mapped. A change to the kernels
in C++ is thus also one in Rust; a change to `gpu_common.cpp` or `gpu_backend.h` is not.

- `tests/gpu_check.rs` of `wvt-dsp` has the checks of `tools/gpu_check.cpp`, and more for the
  detection, range and Doppler, and the export; `tests/gpu.rs` of `wvt-live` has the live rows.
- On an Apple M5, the waterfall of 60 M samples (ci16) takes 88 ms on the GPU and 84 ms on the CPU,
  against 117 and 103 ms in C++.
- The program with Metal is tested on an Apple M5. With CUDA, the tests `gpu_check` and
  `gpu` passed on an NVIDIA GPU (Ubuntu 24.04, 2026-12-23); `rust/check.sh cuda` only compiles and links
  the program, and checks that it says that there is no GPU. On Windows it has not been compiled.

## Commands

```sh
# Before a push, from the root: the checks of GitHub on this computer (Linux and the Windows
# compile in Docker). rust/check.sh --list has more: clang-tidy, sanitizers, fuzzing
rust/check.sh

# In rust/
cargo test --workspace
cargo clippy --workspace --all-targets --features wvt-cli/window -- -D warnings
cargo fmt --all --check

cargo run --release -p wvt-cli --features window -- FILE    # the window

cargo run --release -p wvt-cli --features window,gpu -- FILE           # with Metal or CUDA
WVT_REQUIRE_GPU=1 cargo test --release -p wvt-dsp -p wvt-live --features wvt-gpu/gpu --test gpu_check --test gpu

cargo test -p wvt-audio -- --ignored        # a second of muted audio on the sound card

# The C++ program with the Rust modules, and the comparison
cmake -S . -B build-rust -DWVT_WITH_RUST=ON
cmake --build build-rust
ctest --test-dir build-rust
build-rust/parity_check rust/fuzz/seeds --seconds 20 --seed 7        # longer, other inputs
build-rust/parity_check rust/fuzz/seeds --seconds 20 chain session   # some groups
build-rust/parity_dsp --seconds 10 --seed 7 suppress scan               # signal processing
build-rust/parity_dsp --bench 64                                        # the times, alone on the computer

build-rust/parity_dsp --bench 8 audio                                   # only the audio
build-rust/parity_siggen --seconds 10 --seed 7 run file                 # the generator
build-rust/parity_siggen --bench

build-rust/parity_net . --seconds 10 --seed 7 message decode            # the network

# The radios. The programs that can receive from an RTL-SDR (librtlsdr from pkg-config, or
# the folder $RTLSDR_DIR), and the tests with a simulated library
cargo build --release -p wvt-cli --features rtlsdr                      # in rust/
cargo build --release -p wvt-cli --features bb60      # BB60: the SDK in third_party/signal_hound_sdk
cargo build --release -p wvt-cli --features uhd                         # USRP: UHD from pkg-config, or $UHD_DIR
cargo build --release -p wvt-cli --features skiq      # Sidekiq, on Linux: third_party/sidekiq_sdk/sidekiq_sdk_v*
cargo test -p wvt-live --features rtlsdr-sim,bb60-sim,uhd-sim,skiq-sim  # in rust/; no skiq-sim on Windows
build-rust/parity_radio --seconds 10 --seed 7 rtlsdr uhd bb skiq
cmake -S . -B build-sim -DWVT_WITH_RUST=ON -DWVT_WITH_RTLSDR=OFF -DWVT_RTLSDR_SIM=ON   # wvt with a simulated RTL-SDR

# wvt-rs against the C++ program: texts, files, and a stream in both directions
WVT=../build-rust/wvt cargo test --release -p wvt-cli --features window                    # in rust/

# Fuzzing, in rust/: copy the seeds first, because cargo-fuzz adds files to the corpus
mkdir -p fuzz/corpus/json && cp fuzz/seeds/json/* fuzz/corpus/json/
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
  block after that one can still reach them. Rust goes on to all of them. `parity_dsp`
  compares with a C++ copy that has this fixed.
- **Detection on arm64**: C++ from gcc and from clang can give a few cells to another signal,
  because they round the drift of a track in another order. Rust does as clang.
- **Cancel with shapes**: a bin of the tone fit can be exactly on the edge of a cell of
  the shape. The last bit of the edge decides whether the bin counts, and in rare cases
  another peak is subtracted in one block. On arm64 this bit is not the same: clang makes
  one rounding of `a + b * c`, Rust two. `parity_dsp` compiles this C++ code without it.
- **The PRI histogram** puts intervals that differ only by rounding in one bar. C++ spreads them
  over the whole axis.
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
- **Protobuf format files** use the crates `protox` and `prost-reflect`, always built in.
  An error in a `.proto` file has their words, not those of `protoc`.
- **A BLUE header with a data size or start out of range** (a damaged file): the data goes to the
  end of the file. In C++ the conversion to a whole number is undefined, and the result depends
  on the processor.
- **The simulator** makes the noise of I before that of Q. C++ leaves the order to the compiler:
  gcc on x86 takes Q first.
- **Binary numbers in a format file** (`match.type = u8 @ 4 == 0b1`) are an error on every
  system. In C++ it depends on `strtol`: glibc takes them from 2.38 on, macOS does not.
- **A publisher that fails** closes its socket at once, not when the stream stops.
- **`wvt-rs`** has all the options of wvt. `--help` has no part about the mouse and the keys.
- **The size of the window** is in points of the display when `ui.scale` is 1, so `--geometry`
  gives the same size on a Retina display and on another one. In C++ it is in pixels.
- **`--headless --screenshot`** needs a graphics driver; on Linux, that of Mesa in software is
  enough. C++ has its own rasterizer. `--headless --session-out` needs none.
- **While a region is selected** on the waterfall, the markers and the channel do not move; in C++
  the drag also moves a line that is under it.
- **Exact zeros in a recording**, as between the pulses of the generator, have no phase: after the
  channel filter, the FM and PM there are of rounding errors and differ. With any noise they agree.
- **The traces** always show the lowest and the highest value of each column of pixels.
- **From a device back to the file**, the window shows the same part of the file, with the same colors
  and markers, as before. C++ shows the whole file again.
- **A sweep of the frequency and the level** has two plots in the preview of the generator, not one
  with two axes.
- **To close the generator window** also puts the safety catch of the transmitter on again.
- **A transmit gain that the device refuses**: the slider goes back to the gain that it has.
- **The live waterfall** loads only its new rows to the graphics driver.
- **Zoom at the end of the file**: a drag past the end stops, and keeps the length of the view.
- **A drive that goes away on Windows** while a recording on it is open: when two threads meet it at the
  same time, or Windows does not map the rest of the file again, C++ still stops. Rust goes on with zeros.
  The message says that the drive went away, not that the file got shorter.
- **An RTL-SDR without a driver on Windows** is "connected, but it has no WinUSB driver" in the list of
  devices, and to open it tells how to install one. The C++ program says "none detected".
- **The RTL-SDR backend** needs librtlsdr 0.6.0 or newer. With an older one, `WVT_WITH_RUST` keeps
  the C++ backend.
- **A Sidekiq that receives while the transmitter opens**: on an AD9361 card the timestamps of
  the receiver jump when the transmitter tunes. In C++ `SkiqTx::tune` notes this only while it
  transmits, so to open the transmitter gives the receiver (and its recording) a gap of samples
  that are not lost. Rust notes each tuning.
- **libzmq** is built from source by the crate `zeromq-src`, with the draft API that UDP
  needs. `WVT_ZMQ_NO_BUILD=1` leaves it out of a `cargo clippy` for another system.

`wvt-rs` copies this from C++, where it looks like a mistake: `--device siggen --gen ...
--no-gui --record` records the default waveform, not the one of the options, because only
the window hands the waveform to the device.

`iqgen` refuses a number, an option or a format that it does not know; the C++ one takes 0,
ignores the option, or writes `cu8`. Its samples are those of the C++ one on macOS (the random
numbers of libc++), except for the last digit.

The Docker image without a target is the one without the web page. In the C++ `docker/Dockerfile`, the
web page is the last stage, so the service `wvt` also gets it, and does not use the X server of the host.

## Not ported yet

Nothing that is known.
