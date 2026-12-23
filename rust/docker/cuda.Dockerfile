# The oldest CUDA toolkit that wvt takes (cuFFT and nvcc), for rust/check.sh cuda.
FROM nvidia/cuda:12.0.1-devel-ubuntu22.04
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
      ca-certificates curl g++ libasound2-dev pkg-config \
 && rm -rf /var/lib/apt/lists/*
ARG RUST_MIN RUST_DEV
RUN curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain "$RUST_DEV"
ENV PATH=/root/.cargo/bin:$PATH
