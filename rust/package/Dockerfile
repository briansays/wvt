# syntax=docker/dockerfile:1
#
# The Rust wvt in a container: docker/Dockerfile with cargo in place of CMake. It has the same
# stages, paths and arguments, so docker/README.md is also right for this image:
#
#   docker build -f rust/package/Dockerfile -t wvt:rust .
#   docker build -f rust/package/Dockerfile --target web -t wvt:rust-web .
#   docker compose -f docker/compose.yaml -f rust/package/compose.yaml build
#
# The backends of the BB60 and the Sidekiq are built when their SDK is given as a build context
# (--build-context sidekiq_sdk=DIR, signalhound_sdk=DIR). Do not publish such an image.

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
FROM ${RUN_IMAGE} AS runtime
ARG DEBIAN_FRONTEND=noninteractive
# As in docker/Dockerfile: the FPGA images for USB USRPs, and zenity for the file dialogs.
ARG UHD_IMAGES=b2xx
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
