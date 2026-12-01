#!/usr/bin/env bash
# Record the camera's live view to an H.264 MP4 at a constant 30 fps.
#
#   ./record-mp4.sh OUTPUT.mp4 [live-view options, e.g. --frames 900]
#
# Needs ffmpeg with libx264. Press Ctrl+C to stop; ffmpeg finishes the file.
set -euo pipefail
SCP="${SONY_CAMERA_PTP:-sony-camera-ptp}"
OUT="${1:?usage: $0 OUTPUT.mp4 [live-view options]}"
shift

# Wall-clock timestamps keep the video in real time even when the camera's
# frame rate varies; the fps filter turns that into constant 30 fps.
"$SCP" live-view "$@" |
  ffmpeg -hide_banner -loglevel warning -stats \
    -f mjpeg -use_wallclock_as_timestamps 1 -i - \
    -vf fps=30,format=yuv420p -c:v libx264 -preset veryfast -crf 20 \
    -movflags +faststart "$OUT"
