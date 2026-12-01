#!/usr/bin/env bash
# Save live-view frames at a slow rate, then join them into a timelapse video.
#
#   ./timelapse.sh DIR [live-view options]
#
# FPS (default 0.2: one frame every 5 s) and FRAMES (default 720: an hour at
# that rate) set the capture; the video plays at 30 fps. Frames are live-view
# previews, not full-resolution photos. Needs ffmpeg with libx264 for the video.
set -euo pipefail
SCP="${SONY_CAMERA_PTP:-sony-camera-ptp}"
DIR="${1:?usage: $0 DIR [live-view options]}"
shift

"$SCP" live-view --out "$DIR" --fps "${FPS:-0.2}" --frames "${FRAMES:-720}" "$@"

ffmpeg -hide_banner -loglevel warning -stats \
  -framerate 30 -pattern_type glob -i "$DIR/lv*.jpg" \
  -vf format=yuv420p -c:v libx264 -crf 20 -movflags +faststart "$DIR.mp4"
echo "wrote $DIR.mp4"
