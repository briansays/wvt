# The tools of rust/check.sh for Linux and for the Windows cross compile, as the jobs of
# .github/workflows install them. It holds no source: check.sh mounts it, read only.
FROM ubuntu:24.04
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
      build-essential ca-certificates clang cmake curl git libasound2-dev libboost-dev libboost-system-dev \
      libclang-rt-dev llvm libgl1-mesa-dev libgl1-mesa-dri libprotobuf-dev libprotoc-dev librtlsdr-dev libuhd-dev \
      libx11-dev mesa-vulkan-drivers mingw-w64 ninja-build pkg-config python3-pip xauth xvfb \
 && rm -rf /var/lib/apt/lists/* \
 && pip install --break-system-packages --no-cache-dir clang-tidy==23.1.3
ARG RUST_MIN RUST_DEV
RUN curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain "$RUST_DEV" --component rustfmt,clippy \
      --target x86_64-pc-windows-gnu \
 && /root/.cargo/bin/rustup toolchain install "$RUST_MIN" --profile minimal
ENV PATH=/root/.cargo/bin:$PATH
