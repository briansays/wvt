#!/bin/bash
# The checks of .github/workflows on this computer, before a push.
#
#   rust/check.sh                 rust, mac, linux and windows
#   rust/check.sh linux tidy      some checks
#   rust/check.sh --list
#
# The checks in Docker use the processor of this computer: on an Apple Mac, Linux on arm64.
# Only GitHub has Linux and Windows on x86-64, links libzmq for Windows, and runs the
# Windows program.
# JOBS sets the number of compilers (default 6). The logs are in build-check/.
set -u
cd "$(dirname "$0")/.." || exit 1
ROOT=$PWD OUT=$PWD/build-check JOBS=${JOBS:-6}
# Of the window, whose crates need more than the rest.
RUST_DEV=$(sed -n 's/^channel = "\(.*\)"/\1/p' rust/rust-toolchain.toml)
RUST_MIN=$(sed -n 's/^rust-version = "\(.*\)"/\1/p' rust/Cargo.toml)

LIST="rust     the workflow files, format, clippy (also for Windows), the oldest Rust version, cargo test
mac      the C++ program with the Rust modules: build, self-tests, comparison; the GPU (Metal) in Rust
linux    in Docker: clippy, cargo test, and the C++ program with the Rust modules
windows  in Docker: compiles and links for Windows with MinGW, without libzmq: C++, C++ with Rust; runs nothing
tidy     in Docker: clang-tidy of the C++ code
asan     in Docker: the C++ self-tests with the address sanitizer
tsan     in Docker: the C++ self-tests with the thread sanitizer
rust_asan in Docker: the Rust tests with the address sanitizer
rust_tsan in Docker: the Rust tests with the thread sanitizer
cuda     in Docker: compiles and links wvt-rs with CUDA (the image is a download of 3 GB); no GPU is used
package  wvt.app and its .dmg: the signature, and a start without the libraries of Homebrew
image    in Docker: the image of the Rust program, a recording and a picture
fuzz     in Docker: the C++ parsers, FUZZ seconds each (default 60)"

# A command in the image; build folders and downloads stay in the volume wvt-check.
in_docker() {
    local image=${IMAGE:-wvt-check} file=${DOCKERFILE:-Dockerfile}
    docker build -q -t "$image" -f "rust/docker/$file" --build-arg "RUST_MIN=$RUST_MIN" --build-arg "RUST_DEV=$RUST_DEV" rust/docker \
        > /dev/null || return 1
    # The sanitizers need memory at fixed places: setarch -R, which seccomp refuses.
    docker run --rm --init --security-opt seccomp=unconfined -v "$ROOT:/src:ro" -v wvt-check:/build \
        -e "JOBS=$JOBS" -e "RUST_MIN=$RUST_MIN" -e "FUZZ=${FUZZ:-60}" -e WVT_NEED_GPU=1 \
        -e CARGO_INCREMENTAL=0 -e CARGO_PROFILE_DEV_DEBUG=line-tables-only -e CARGO_HOME=/build/cargo \
        -e CARGO_TARGET_DIR=/build/target -w /src/rust "$image" bash -euxc "$1"
}
NO_RADIO="-DWVT_WITH_RTLSDR=OFF -DWVT_WITH_UHD=OFF -DWVT_WITH_CUDA=OFF"
SIM="-DWVT_BB_SIM=ON -DWVT_SKIQ_SIM=ON"
# The radio drivers in Rust, with their simulated libraries.
# The SDK of the Sidekiq is not for Windows.
RADIO="-p wvt-live -p wvt-cli --all-targets --locked --features rtlsdr-sim,bb60-sim,uhd-sim"
RADIO_TESTS="-p wvt-live --features rtlsdr-sim,bb60-sim,uhd-sim,skiq-sim --locked --lib --test rtlsdr --test bb60 --test uhd --test skiq"
# The GPU against the CPU; without a GPU they only check the rules.
GPU_TESTS="--release -p wvt-gpu -p wvt-dsp -p wvt-live --features wvt-gpu/gpu --locked --lib --test gpu_check --test gpu"
# The whole program, against the recorded answers of the C++ one and by itself.
PROGRAM_TESTS="-p wvt-cli --features window,rtlsdr-sim,bb60-sim,uhd-sim,skiq-sim --locked --test against_cpp --test program"
# The transmitter of the generator window.
TX_TESTS="-p wvt-gui --features uhd-sim --locked generator::"

check_rust() (
    set -ex
    # GitHub starts nothing when it cannot read the workflows.
    if command -v ruby > /dev/null; then
        for f in .github/workflows/*.yml; do ruby -ryaml -e 'YAML.load_file(ARGV[0]).fetch("jobs")' "$f"; done
    fi
    cd rust
    export CARGO_TARGET_DIR=$OUT/target
    cargo fmt --all --check
    cargo clippy --workspace --all-targets --locked --features wvt-cli/window -- -D warnings
    cargo clippy $RADIO,skiq-sim -- -D warnings
    rustup target add x86_64-pc-windows-msvc
    WVT_ZMQ_NO_BUILD=1 cargo clippy --workspace --all-targets --locked --features wvt-cli/window --target x86_64-pc-windows-msvc -- -D warnings
    rustup toolchain install "$RUST_MIN" --profile minimal
    cargo "+$RUST_MIN" check --workspace --exclude wvt-gui --all-targets --locked
    WVT_NEED_GPU=1 cargo test --workspace --locked
    cargo test $RADIO_TESTS
    cargo test $TX_TESTS
    WVT_NEED_GPU=1 cargo test $PROGRAM_TESTS
)
check_mac() (
    set -ex
    [ "$(uname)" = Darwin ]
    cmake -S . -B "$OUT/mac" -DWVT_WERROR=ON -DWVT_WITH_RUST=ON $SIM
    cmake --build "$OUT/mac" -j "$JOBS"
    ctest --test-dir "$OUT/mac" --output-on-failure
    cd rust
    export CARGO_TARGET_DIR=$OUT/target
    cargo clippy --workspace --all-targets --locked --features wvt-cli/window,wvt-gpu/gpu -- -D warnings
    export WVT_REQUIRE_GPU=1
    cargo test $GPU_TESTS
    cargo test -p wvt-gui --features wvt-gpu/gpu --locked --lib
)
check_linux() {
    in_docker "cargo clippy --workspace --all-targets --locked --features wvt-cli/window -- -D warnings
        cargo \"+\$RUST_MIN\" check --workspace --exclude wvt-gui --all-targets --locked
        cargo test --workspace --locked
        cargo test $RADIO_TESTS
        cargo test $PROGRAM_TESTS
        cmake -G Ninja -S /src -B /build/linux -DWVT_WERROR=ON -DWVT_WITH_RUST=ON $NO_RADIO $SIM -DWVT_RTLSDR_SIM=ON -DWVT_UHD_SIM=ON
        cmake --build /build/linux -j \$JOBS -- -k 0
        xvfb-run -a ctest --test-dir /build/linux --output-on-failure"
}
check_windows() {
    # zeromq-src does not build with MinGW: the crates that link libzmq are only checked.
    in_docker "gnu='--locked --target x86_64-pc-windows-gnu'
        cargo test --workspace --exclude wvt-live --exclude wvt-cli --no-run \$gnu
        cargo test -p wvt-live --no-default-features --no-run \$gnu
        WVT_ZMQ_NO_BUILD=1 cargo check $RADIO --target x86_64-pc-windows-gnu
        cmake -G Ninja -S /src -B /build/mingw -DCMAKE_TOOLCHAIN_FILE=cmake/mingw-w64-x86_64.cmake \
            -DCMAKE_BUILD_TYPE=Release $NO_RADIO -DWVT_WITH_BB=OFF -DWVT_WITH_ZMQ=OFF -DWVT_WITH_PROTOBUF=OFF
        cmake --build /build/mingw -j \$JOBS -- -k 0
        cmake -G Ninja -S /src -B /build/mingw-rust -DCMAKE_TOOLCHAIN_FILE=cmake/mingw-w64-x86_64.cmake \
            -DCMAKE_BUILD_TYPE=Release $NO_RADIO -DWVT_WITH_BB=OFF -DWVT_WITH_ZMQ=OFF -DWVT_WITH_PROTOBUF=OFF \
            -DWVT_WITH_RUST=ON -DWVT_RTLSDR_SIM=ON -DWVT_UHD_SIM=ON
        cmake --build /build/mingw-rust -j \$JOBS -- -k 0"
}
check_tidy() {
    in_docker "cd /src
        cmake -S /src -B /build/tidy -DCMAKE_EXPORT_COMPILE_COMMANDS=ON -DWVT_WITH_RTLSDR=ON -DWVT_WITH_UHD=ON \
            -DWVT_WITH_CUDA=OFF $SIM -DWVT_WITH_ZMQ=ON
        tools/run-clang-tidy.sh /build/tidy"
}
check_cuda() {
    # A target folder of its own: this system is older than that of the other checks.
    IMAGE=wvt-check-cuda DOCKERFILE=cuda.Dockerfile in_docker "export CARGO_TARGET_DIR=/build/target-cuda
        cargo test $GPU_TESTS
        cargo build --release -p wvt-cli --features gpu --locked
        /build/target-cuda/release/wvt-rs --list-devices"
}
check_package() (
    set -ex
    [ "$(uname)" = Darwin ]
    dir=$(mktemp -d)
    trap 'hdiutil detach "$dir/dmg" 2> /dev/null; rm -rf "$dir"' EXIT
    CARGO_TARGET_DIR=$OUT/target-package rust/package/macos.sh "$OUT/package"
    hdiutil attach -nobrowse -readonly -mountpoint "$dir/dmg" "$OUT"/package/wvt-*-macos-*.dmg
    test -L "$dir/dmg/Applications"
    cp -R "$dir/dmg/wvt.app" "$dir/"
    codesign --verify --deep --strict "$dir/wvt.app"
    # A library that is not in the app makes the start fail.
    away='(version 1) (allow default) (deny file-read* (subpath "/opt/homebrew") (subpath "/usr/local/lib") (subpath "/usr/local/Cellar"))'
    cd "$dir"
    sandbox-exec -p "$away" wvt.app/Contents/MacOS/iqgen a.sigmf-data --fmt ci16
    sandbox-exec -p "$away" wvt.app/Contents/MacOS/wvt --no-log-file --no-config a.sigmf-meta --headless --screenshot a.ppm
    test -s a.ppm
)
check_image() (
    set -ex
    docker build -f docker/Dockerfile -t wvt:rust .
    docker compose -f docker/compose.yaml --profile sdr --profile cuda config -q
    docker compose -f docker/compose.yaml -f docker/compose.vendor.yaml --profile sdr --profile cuda config -q
    docker run --rm --entrypoint sh wvt:rust -exc "
        wvt --device sim -c 100M -r 1M --no-gui --record /data/rec --record-duration 1
        test \$(stat -c %s /data/rec_*.sigmf-data) = 4000000
        iqgen /data/a.sigmf-data --fmt ci16
        wvt /data/a.sigmf-meta --headless --screenshot /data/a.ppm
        test -s /data/a.ppm"
    test "$(docker inspect wvt:rust --format '{{.Config.Entrypoint}}')" = '[wvt]'
)
sanitize() {
    in_docker "cmake -G Ninja -S /src -B /build/$1 -DWVT_SANITIZE=$1 -DCMAKE_BUILD_TYPE=RelWithDebInfo $NO_RADIO $SIM \
            -DWVT_WITH_ZMQ=ON
        cmake --build /build/$1 -j \$JOBS
        setarch -R ctest --test-dir /build/$1 --output-on-failure"
}
check_asan() { sanitize address; }
check_tsan() { sanitize thread; }
# The Rust code, with the C++ that stays: libzmq, the shims and the simulated radios. The standard
# library is built with the sanitizer too, else TSan reports what it cannot see. Optimized, because
# some tests have time limits.
sanitize_rust() {
    in_docker "rustup toolchain install nightly --no-self-update --profile minimal --component rust-src
        export CARGO_TARGET_DIR=/build/target-$1 WVT_SANITIZER=$1 CC=clang CXX=clang++ CFLAGS=-fsanitize=$1 CXXFLAGS=-fsanitize=$1
        trap 'rm -rf /build/target-$1' EXIT # some GB
        export RUSTFLAGS=-Zsanitizer=$1 ASAN_OPTIONS=detect_leaks=1
        # The tests tell a simulated radio by the environment what fails, also while it streams.
        echo race:simEnv > /tmp/tsan.supp
        export TSAN_OPTIONS=suppressions=/tmp/tsan.supp
        # On ARM, a program with TSan crashes in its start with the functions that choose the atomics.
        [ \$(uname -m) = x86_64 ] || RUSTFLAGS+=' -Ctarget-feature=-outline-atomics'
        setarch -R cargo +nightly test --release -Zbuild-std --target \$(uname -m)-unknown-linux-gnu --locked --no-fail-fast \
            -p wvt-common -p wvt-io -p wvt-net -p wvt-dsp -p wvt-siggen -p wvt-audio -p wvt-gpu -p wvt-live \
            --features wvt-live/rtlsdr-sim,wvt-live/bb60-sim,wvt-live/uhd-sim,wvt-live/skiq-sim --lib --tests"
}
check_rust_asan() { sanitize_rust address; }
check_rust_tsan() { sanitize_rust thread; }
check_fuzz() {
    in_docker "all='json chain meta parse_si config zmq_wire zmq_format stream_tcp'
        cmake -G Ninja -S /src -B /build/fuzz -DWVT_FUZZ=ON -DCMAKE_C_COMPILER=clang -DCMAKE_CXX_COMPILER=clang++ \
            $NO_RADIO -DWVT_WITH_AUDIO=OFF
        cmake --build /build/fuzz -j \$JOBS --target \$(printf 'fuzz_%s ' \$all)
        cd \$(mktemp -d)
        for f in \$all; do
            cp -r /src/rust/fuzz/seeds/\$f corpus-\$f
            /build/fuzz/fuzz_\$f -max_total_time=\$FUZZ -max_len=4096 corpus-\$f
        done"
}

[ "${1:-}" = --list ] && { echo "$LIST"; exit; }
[ $# -gt 0 ] || set -- rust mac linux windows
for c in "$@"; do
    echo "$LIST" | grep -q "^$c " || { echo "no check '$c'; there are:"; echo "$LIST"; exit 2; }
done
mkdir -p "$OUT"
failed=0
# One after the other: together, the compilers and Docker need more memory than most computers have.
for c in "$@"; do
    start=$SECONDS
    # Not in the condition of the `if`: there, bash ignores the `set -e` of the check.
    "check_$c" > "$OUT/$c.log" 2>&1
    status=$?
    if [ $status = 0 ]; then
        echo "ok      $c ($((SECONDS - start)) s)"
    else
        failed=1
        echo "FAILED  $c ($((SECONDS - start)) s), $OUT/$c.log ends with:"
        tail -30 "$OUT/$c.log" | sed 's/^/    /'
    fi
done
exit $failed
