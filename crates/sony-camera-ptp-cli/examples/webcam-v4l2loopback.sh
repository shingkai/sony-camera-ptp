#!/usr/bin/env bash
# Linux only: make the camera's live view a webcam (/dev/video10) that video
# calls, OBS and browsers can use.
#
#   ./webcam-v4l2loopback.sh [live-view options]
#
# Needs ffmpeg and the v4l2loopback kernel module (Debian/Ubuntu/Raspberry Pi
# OS: sudo apt install v4l2loopback-dkms). Load it once per boot:
#
#   sudo modprobe v4l2loopback video_nr=10 card_label="Sony camera" exclusive_caps=1
#
# Set DEVICE to use another loopback device. Press Ctrl+C to stop.
set -euo pipefail
SCP="${SONY_CAMERA_PTP:-sony-camera-ptp}"
DEVICE="${DEVICE:-/dev/video10}"

if [ ! -e "$DEVICE" ]; then
  echo "$DEVICE doesn't exist; load v4l2loopback first (see the top of this script)" >&2
  exit 1
fi

"$SCP" live-view "$@" |
  ffmpeg -hide_banner -loglevel warning \
    -f mjpeg -use_wallclock_as_timestamps 1 -fflags nobuffer -i - \
    -vf format=yuv420p -f v4l2 "$DEVICE"
