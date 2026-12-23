# Build and package the Rust wvt

At the cutover, this text takes the place of the build parts of `docs/MANUAL.md` (*Install and
build*, *Windows*, *macOS*, *Build reference*). Until then the manual describes the C++ program.
The options, the files and the window of the program are those of the manual.

## Build

You need Rust from [rustup.rs](https://rustup.rs): `rust/rust-toolchain.toml` selects the version. You
also need a C++ compiler (Xcode's command line tools, `build-essential`, or Visual Studio 2022),
because libzmq is built from its source, and on Linux the ALSA headers.

```sh
# macOS
brew install pkgconf librtlsdr uhd
# Debian, Ubuntu
sudo apt install build-essential pkg-config libasound2-dev librtlsdr-dev libuhd-dev libboost-dev libboost-system-dev

cd rust
cargo build --release -p wvt-cli --features window,gpu,rtlsdr,uhd
target/release/wvt-rs                # the program; its name in a package is wvt
target/release/iqgen test.sigmf-data # a test recording
```

A function is in the build only when you give its feature. There is no `AUTO`: when a library is
missing, the build stops.

| Feature | Function | It needs |
|---|---|---|
| `window` | The window | On Linux at run time: Vulkan or OpenGL (Mesa has both in software) |
| `gpu` | FFTs on the GPU | macOS: nothing. Linux, Windows: the CUDA toolkit 12.0 or later (`CUDA_HOME`, or `nvcc` in the `PATH`) |
| `rtlsdr` | RTL-SDR | librtlsdr 0.6.0 or later, through pkg-config or in the folder `RTLSDR_DIR` |
| `uhd` | USRP | UHD, through pkg-config or in the folder `UHD_DIR` |
| `bb60` | Signal Hound BB60 | `BB_API_DIR`, the folder with the bb_api library |
| `skiq` | Epiq Sidekiq (Linux) | `SIDEKIQ_SDK_DIR`, the folder of the SDK; libusb, glib and libtirpc |
| `sound` | Audio; on by default (`--no-default-features` turns it off) | Linux: the ALSA headers |

The network streams (ZMQ, TCP, Protobuf) are always in the build, and need no library.
`rtlsdr-sim`, `bb60-sim`, `uhd-sim` and `skiq-sim` build with simulated devices, for tests.

| Variable | Function |
|---|---|
| `WVT_CUDA_ARCHS` | The GPU architectures for CUDA, for example `89 120` |
| `WVT_BUILD_HASH`, `WVT_BUILD_TAG` | The commit and the tag in **Help > About**, for a source tree without `.git` |

## What changes from the CMake build

| CMake | cargo |
|---|---|
| `-DWVT_WITH_X=ON` | `--features x` |
| `-DCMAKE_CUDA_ARCHITECTURES=89` | `WVT_CUDA_ARCHS=89` (more with spaces) |
| `-DWVT_WITH_PROTOBUF`, `-DWVT_WITH_ZMQ` | Always on; libprotobuf is not used |
| `-DWVT_WITH_NFD` | A part of `window` |
| `-DWVT_MACOS_WINDOW=x11`, `X11_ROOT` | No such window: macOS uses Metal |
| `-DWVT_CODESIGN_IDENTITY`, `-DWVT_VERSION` | `IDENTITY` and `VERSION` of `rust/package/macos.sh` |
| `ctest` | `cargo test`, `rust/check.sh` |

`iqgen` refuses a number, an option or a format that it does not know. The C++ one took 0, ignored
the option, or wrote `cu8`.

## macOS: wvt.app

```sh
rust/package/macos.sh                # build-package/wvt.app and wvt-<version>-macos-<arch>.dmg
IDENTITY="Developer ID Application: NAME (TEAM)" VERSION=1.2 rust/package/macos.sh
```

The app has the libraries of Homebrew in it, and starts without Homebrew. Without `IDENTITY` it is
signed ad hoc. To notarize the `.dmg`, use `scripts/macos-notarize.sh`, as for the C++ app.

## Linux: a folder

```sh
rust/package/linux.sh /opt/wvt       # /opt/wvt/build/{wvt,iqgen}, and /opt/wvt/share with the documents
```

It has the window, RTL-SDR and USRP; with `nvcc` also CUDA; and the BB60 and the Sidekiq when
`SIGNALHOUND_SDK_DIR` and `SIDEKIQ_SDK_DIR` name their SDKs.

### Without network access

On Debian or Ubuntu, make a bundle on a computer (or in a container) with network access and the
same release and architecture. It has the packages, the Rust compiler and the crates:

```sh
rust/package/offline.sh bundle wvt-offline --no-cuda     # approximately 1.1 GB
rust/package/offline.sh build wvt-offline /opt/wvt       # on the other computer, with the source tree
```

## Docker

The services, settings and folders are those of `docker/README.md`. In the root of the repository:

```sh
docker compose -f docker/compose.yaml -f rust/package/compose.yaml run --rm wvt --device sim -r 1M
docker compose -f docker/compose.yaml -f rust/package/compose.yaml run --rm --service-ports wvt-web
```

With the vendor SDKs, put `-f docker/compose.vendor.yaml` before the last `-f`.

## Windows

You need Visual Studio 2022 or later with **Desktop development with C++**, Rust, and for the ZIP also Python 3
and vcpkg (`VCPKG_ROOT`), which supplies librtlsdr. In PowerShell:

```powershell
rust\package\windows.ps1              # build-package\wvt-<version>-windows-x64.zip
rust\package\windows.ps1 -UhdDir "C:\Program Files\UHD" -BbApiDir C:\sdk\bb_api   # also USRP and BB60
```

The ZIP has `wvt.exe`, `iqgen.exe`, their DLLs, the Microsoft C++ runtime, the documents and
`examples\`. `rust\package\windows-check.ps1` starts its programs from an empty folder; it opens a
window, so run it on a desktop and not through SSH. `-NoRtlsdr` needs no vcpkg. `-Cuda` adds the GPU; no one has tried this yet.

## The licenses in a package

`THIRD_PARTY_RUST.md` in each package has the licenses of the crates that are linked.
`rust/package/notices.py` makes it, and stops the packaging for a license that is not in its list.
