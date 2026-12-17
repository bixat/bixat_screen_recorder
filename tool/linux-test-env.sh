#!/usr/bin/env bash
# Runs a command on a virtual X screen (Xvfb, 1920x1080) with a PulseAudio
# null sink as the default sink, for tests/linux_smoke.rs on CI and in the
# Docker image (docker/linux-dev.Dockerfile). When PipeWire and WirePlumber
# are installed it also runs them (with a D-Bus session bus) and sets
# BIXAT_TEST_PIPEWIRE, for the Wayland stream tests in src/desktop/linux:
#
#   tool/linux-test-env.sh cargo test --test linux_smoke -- --nocapture
set -euo pipefail

# Before PulseAudio: it puts its socket under XDG_RUNTIME_DIR, and clients
# look for it there, so the variable must not change after it starts.
if [[ -z "${XDG_RUNTIME_DIR:-}" ]]; then
  XDG_RUNTIME_DIR="$(mktemp -d)"
  export XDG_RUNTIME_DIR
fi
chmod 700 "$XDG_RUNTIME_DIR" 2>/dev/null || true

if ! pactl info >/dev/null 2>&1; then
  # Root in Docker: PulseAudio warns but runs.
  pulseaudio --daemonize=yes --exit-idle-time=-1 --log-target=stderr \
    >/dev/null 2>&1 || true
  for _ in $(seq 50); do pactl info >/dev/null 2>&1 && break; sleep 0.1; done
fi
if pactl info >/dev/null 2>&1; then
  pactl load-module module-null-sink sink_name=bixat_null >/dev/null
  pactl set-default-sink bixat_null
else
  echo "linux-test-env: no PulseAudio; audio tests will skip" >&2
fi

# PipeWire for the Wayland stream tests (the portal itself needs a real
# desktop; the tests connect to the daemon directly).
if command -v pipewire >/dev/null && command -v wireplumber >/dev/null; then
  if [[ -z "${DBUS_SESSION_BUS_ADDRESS:-}" ]] && command -v dbus-daemon >/dev/null; then
    DBUS_SESSION_BUS_ADDRESS="$(dbus-daemon --session --fork --print-address)"
    export DBUS_SESSION_BUS_ADDRESS
  fi
  # A running daemon (a desktop session) comes with its session manager.
  if [[ ! -S "$XDG_RUNTIME_DIR/pipewire-0" ]]; then
    pipewire >/dev/null 2>&1 &
    for _ in $(seq 50); do [[ -S "$XDG_RUNTIME_DIR/pipewire-0" ]] && break; sleep 0.1; done
    # Links the test streams.
    wireplumber >/dev/null 2>&1 &
    sleep 1
  fi
  export BIXAT_TEST_PIPEWIRE=1
else
  echo "linux-test-env: no PipeWire/WirePlumber; Wayland stream tests will skip" >&2
fi

# -noreset: Xvfb otherwise resets when its last client disconnects, and a
# connection made during the reset fails ("Connection reset by peer").
# BIXAT_TEST_XVFB lets tests/linux_smoke.rs add a virtual XRandR monitor.
export BIXAT_TEST_XVFB=1
exec xvfb-run -a -s "-screen 0 1920x1080x24 -noreset" "$@"
