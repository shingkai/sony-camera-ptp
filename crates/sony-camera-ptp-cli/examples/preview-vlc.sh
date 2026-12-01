#!/usr/bin/env bash
# Show the camera's live view in VLC.
#
#   ./preview-vlc.sh [live-view options]
#
# VLC can't timestamp frames as they arrive, so it plays them at a fixed rate
# (FPS, default 28, about what the camera delivers). If the camera delivers
# fewer, the picture falls behind; preview-ffplay.sh doesn't have that problem.
# With --fps, set FPS to the same value: FPS=5 ./preview-vlc.sh --fps 5
# On macOS, VLC's window stays open when the stream ends; close it yourself.
set -euo pipefail
SCP="${SONY_CAMERA_PTP:-sony-camera-ptp}"
FPS="${FPS:-28}"

if command -v vlc >/dev/null; then
  VLC=vlc
elif [ -x /Applications/VLC.app/Contents/MacOS/VLC ]; then
  VLC=/Applications/VLC.app/Contents/MacOS/VLC
else
  echo "VLC not found" >&2
  exit 1
fi

"$SCP" live-view "$@" |
  "$VLC" --quiet --demux=mjpeg --mjpeg-fps="$FPS" --file-caching=100 --play-and-exit \
    --meta-title="Sony live view" -
