#!/bin/sh
# Chrome for browser tests that need screen capture without a human:
# auto-accepts getDisplayMedia (picks this tab) and allows audio autoplay.
CHROME="${REAL_CHROME:-/Applications/Google Chrome.app/Contents/MacOS/Google Chrome}"
[ -x "$CHROME" ] || CHROME="$(command -v google-chrome || command -v chromium)"
exec "$CHROME" \
  --auto-accept-this-tab-capture \
  --auto-select-tab-capture-source-by-title=localhost \
  --use-fake-ui-for-media-stream \
  --use-fake-device-for-media-stream \
  --autoplay-policy=no-user-gesture-required \
  "$@"
