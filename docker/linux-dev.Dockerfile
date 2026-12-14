# Linux build/test environment for bixat_screen_recorder.
#
# Build (native arch; arm64 on Apple Silicon):
#   docker build -f docker/linux-dev.Dockerfile -t bixat-linux-dev docker
# Use: mount the repo read-only and build a copy, so the host's .dart_tool,
# build/ and target/ are not overwritten with container paths. The named
# volumes only cache downloads:
#   docker run --rm -v "$PWD":/src:ro \
#     -v bixat-cargo-registry:/opt/cargo/registry -v bixat-pub-cache:/root/.pub-cache \
#     bixat-linux-dev bash -lc 'mkdir /work && tar -C /src -cf - \
#       --exclude=./rust/target --exclude=./build --exclude=./example/build \
#       --exclude=.dart_tool --exclude=ephemeral . | tar -C /work -xf - \
#       && cd /work/example && flutter pub get && flutter build linux --debug'
FROM ubuntu:22.04

ARG FLUTTER_VERSION=3.47.9
ARG RUST_VERSION=1.89.0
ENV DEBIAN_FRONTEND=noninteractive \
    LANG=C.UTF-8

# libmpv-dev and libasound2-dev are for the example app's media_kit plugins.
RUN apt-get update && apt-get install -y --no-install-recommends \
      ca-certificates curl git unzip xz-utils zip file \
      clang cmake ninja-build pkg-config build-essential \
      libgtk-3-dev liblzma-dev libstdc++-12-dev \
      libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev \
      libgstreamer-plugins-bad1.0-dev \
      gstreamer1.0-tools gstreamer1.0-plugins-base gstreamer1.0-plugins-good \
      gstreamer1.0-plugins-bad gstreamer1.0-plugins-ugly gstreamer1.0-libav \
      gstreamer1.0-pipewire gstreamer1.0-pulseaudio gstreamer1.0-x \
      libpipewire-0.3-dev libspa-0.2-dev \
      libx11-dev libxrandr-dev libxi-dev libxfixes-dev libxext-dev \
      libdbus-1-dev libclang-dev \
      libmpv-dev libasound2-dev \
      xvfb xauth pulseaudio \
    && rm -rf /var/lib/apt/lists/*

# Rust
ENV RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:$PATH
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal \
      --default-toolchain ${RUST_VERSION} --component clippy,rustfmt \
    && chmod -R a+rwX /opt/rustup /opt/cargo

# Flutter (git checkout so the host architecture's Dart SDK is fetched)
ENV PATH=/opt/flutter/bin:$PATH
RUN git clone --depth 1 --branch ${FLUTTER_VERSION} \
      https://github.com/flutter/flutter.git /opt/flutter \
    && git config --global --add safe.directory '*' \
    && flutter config --no-analytics --enable-linux-desktop \
    && flutter precache --linux \
    && flutter --version \
    && chmod -R a+rwX /opt/flutter


# xrandr, for the second-monitor test (tests/linux_smoke.rs). A separate
# layer so adding it doesn't rebuild the toolchains above.
RUN apt-get update && apt-get install -y --no-install-recommends x11-xserver-utils \
    && rm -rf /var/lib/apt/lists/*

# PipeWire + WirePlumber (+ a D-Bus session bus) for the Wayland stream
# tests in src/desktop/linux (tool/linux-test-env.sh starts them).
RUN apt-get update && apt-get install -y --no-install-recommends \
      pipewire wireplumber dbus-daemon \
    && rm -rf /var/lib/apt/lists/*

# xdotool moves and clicks the pointer for the X11 cursor track test
# (tests/linux_smoke.rs).
RUN apt-get update && apt-get install -y --no-install-recommends xdotool \
    && rm -rf /var/lib/apt/lists/*
