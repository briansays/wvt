# syntax=docker/dockerfile:1
#
# wvt in a container. The stage "build" makes wvt with all the open-source backends, "test" runs
# the tests, "web" adds a virtual X server and noVNC (the window in a web browser, with no X server
# on the host), and the result without --target has only wvt and its run-time libraries.
#
# The build context is the root of the repository. Use compose.yaml in this folder, or:
#
#   docker build -f docker/Dockerfile -t wvt .                  # CPU image (Ubuntu 24.04)
#   docker build -f docker/Dockerfile --target test .           # the tests
#   docker build -f docker/Dockerfile --target web -t wvt:web . # the window in a web browser
#
# The SDKs of the BB60 and the Sidekiq are not open source. To build these backends, give the SDK
# folder as a build context (the image then has the SDK: do not publish it):
#
#   docker build -f docker/Dockerfile -t wvt:vendor \
#       --build-context sidekiq_sdk=third_party/sidekiq_sdk/sidekiq_sdk_v4.26.0 \
#       --build-context signalhound_sdk=third_party/signal_hound_sdk .
#
# Refer to docker/README.md.

ARG BUILD_IMAGE=ubuntu:24.04
ARG RUN_IMAGE=ubuntu:24.04

FROM scratch AS sidekiq_sdk
FROM scratch AS signalhound_sdk

# ---------------------------------------------------------------------------
FROM ${BUILD_IMAGE} AS build
ARG DEBIAN_FRONTEND=noninteractive
RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      build-essential pkg-config ca-certificates curl python3 \
      libasound2-dev librtlsdr-dev libuhd-dev libboost-dev libboost-system-dev \
      libusb-1.0-0-dev libglib2.0-dev libtirpc-dev \
 && rm -rf /var/lib/apt/lists/*
COPY rust/rust-toolchain.toml /opt/wvt/src/rust/
ENV PATH=/root/.cargo/bin:$PATH
RUN curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain none \
 && cd /opt/wvt/src/rust && rustup toolchain install --profile minimal

COPY --from=sidekiq_sdk / /opt/sidekiq_sdk/
COPY --from=signalhound_sdk / /opt/signalhound_sdk/
COPY . /opt/wvt/src

# AUTO: with CUDA when nvcc is there (a CUDA base image), else on the CPU.
ARG WVT_CUDA=AUTO
# The architectures for CUDA, for example "89".
ARG WVT_CUDA_ARCHS=
ARG WVT_BUILD_HASH=docker
ARG WVT_BUILD_TAG=
RUN --mount=type=cache,target=/root/.cargo/registry --mount=type=cache,target=/opt/wvt/target \
    WVT_CUDA="${WVT_CUDA}" WVT_CUDA_ARCHS="${WVT_CUDA_ARCHS}" WVT_BUILD_HASH="${WVT_BUILD_HASH}" \
    WVT_BUILD_TAG="${WVT_BUILD_TAG}" CARGO_TARGET_DIR=/opt/wvt/target /opt/wvt/src/rust/package/linux.sh /opt/wvt

# ---------------------------------------------------------------------------
FROM build AS test
RUN --mount=type=cache,target=/root/.cargo/registry --mount=type=cache,target=/opt/wvt/target \
    cd /opt/wvt/src/rust && CARGO_TARGET_DIR=/opt/wvt/target cargo test --workspace --locked

# ---------------------------------------------------------------------------
FROM ${RUN_IMAGE} AS runtime
ARG DEBIAN_FRONTEND=noninteractive
# The FPGA images that UHD loads into a USB USRP: "b2xx" (B200, B205mini, B210), a list for
# uhd_images_downloader -t, "all" or "none". The network USRPs have theirs in their own flash.
ARG UHD_IMAGES=b2xx
# zenity, for the file dialogs, adds GTK (approximately 150 MB). 0: you type the paths.
ARG ZENITY=1
# mesa-vulkan-drivers: the window and the screenshots need Vulkan or OpenGL, and Mesa has them
# in software too. libasound2-plugins: the sound of the host is PulseAudio.
RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      ca-certificates mesa-vulkan-drivers libvulkan1 libegl1 libgl1 libglx-mesa0 libgl1-mesa-dri \
      libx11-6 libx11-xcb1 libxcursor1 libxi6 libxrandr2 libxkbcommon0 libxkbcommon-x11-0 libwayland-client0 \
      librtlsdr2 libuhd4.6.0t64 uhd-host \
      libusb-1.0-0 libglib2.0-0t64 libtirpc3t64 \
      libasound2t64 libasound2-plugins \
      $( [ "${ZENITY}" = 1 ] && echo zenity ) \
 && if [ "${UHD_IMAGES}" = all ]; then uhd_images_downloader; \
    elif [ "${UHD_IMAGES}" != none ]; then uhd_images_downloader -t "${UHD_IMAGES}"; fi \
 && printf 'pcm.!default { type pulse }\nctl.!default { type pulse }\n' > /etc/asound.conf \
 && rm -rf /var/lib/apt/lists/*

# The library of the BB60 is in build/bb_api, next to the program.
COPY --from=sidekiq_sdk / /opt/sidekiq_sdk/
COPY --from=build /opt/wvt/build/ /opt/wvt/build/
COPY --from=build /opt/wvt/share/ /opt/wvt/share/
COPY --from=build /opt/wvt/src/LICENSE /opt/wvt/src/THIRD_PARTY_NOTICES.md /opt/wvt/
COPY --from=build /opt/wvt/src/config/ /opt/wvt/config/
RUN ln -s /opt/wvt/build/wvt /usr/local/bin/wvt && ln -s /opt/wvt/build/iqgen /usr/local/bin/iqgen \
 && mkdir -p /data && chmod 1777 /data
ENV HOME=/data \
    WVT_LOG_DIR=/data/logs
WORKDIR /data
VOLUME /data
ENTRYPOINT ["wvt"]

# ---------------------------------------------------------------------------
FROM runtime AS web
ARG DEBIAN_FRONTEND=noninteractive
USER root
RUN apt-get update \
 && apt-get install -y --no-install-recommends xvfb x11vnc novnc python3-websockify \
 && rm -rf /var/lib/apt/lists/* \
 && mkdir -p /tmp/.X11-unix && chmod 1777 /tmp/.X11-unix
COPY docker/wvt-web.sh /usr/local/bin/wvt-web
EXPOSE 6080
ENTRYPOINT ["wvt-web"]

# ---------------------------------------------------------------------------
# Without --target, Docker builds the last stage: the one without the web page.
FROM runtime
