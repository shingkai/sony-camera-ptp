#!/usr/bin/env bash
# Preview the camera's live view in a window, with as little delay as possible.
#
#   ./preview-ffplay.sh [live-view options, e.g. --fps 10 or --device 2:1]
#
# Needs ffplay (part of FFmpeg). Close the window or press q to stop.
set -euo pipefail
SCP="${SONY_CAMERA_PTP:-sony-camera-ptp}"

"$SCP" live-view "$@" |
  ffplay -hide_banner -loglevel warning \
    -f mjpeg -use_wallclock_as_timestamps 1 \
    -fflags nobuffer -flags low_delay -framedrop -autoexit \
    -window_title "Sony live view" -
