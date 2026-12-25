# Build and package the Rust wvt

The manual tells how to build wvt and its packages: [Install and build](../docs/MANUAL.md#install-and-build),
[Windows](../docs/MANUAL.md#windows), [macOS](../docs/MANUAL.md#macos) and
[Build reference](../docs/MANUAL.md#build-reference). This file has the rest.

## What changes from the CMake build of the C++ program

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

## The licenses in a package

`THIRD_PARTY_RUST.md` in each package has the licenses of the crates that are linked.
`rust/package/notices.py` makes it, and stops the packaging for a license that is not in its list.
