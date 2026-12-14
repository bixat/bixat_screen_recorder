#!/usr/bin/env bash
# Runs a command on a virtual X screen (Xvfb, 1920x1080) with a PulseAudio
# null sink as the default sink, for tests/linux_smoke.rs on CI and in the
# Docker image (docker/linux-dev.Dockerfile):
#
#   tool/linux-test-env.sh cargo test --test linux_smoke -- --nocapture
set -euo pipefail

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

# -noreset: Xvfb otherwise resets when its last client disconnects, and a
# connection made during the reset fails ("Connection reset by peer").
# BIXAT_TEST_XVFB lets tests/linux_smoke.rs add a virtual XRandR monitor.
export BIXAT_TEST_XVFB=1
exec xvfb-run -a -s "-screen 0 1920x1080x24 -noreset" "$@"
