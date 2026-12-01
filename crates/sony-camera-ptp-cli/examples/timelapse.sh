#!/usr/bin/env bash
# Save live-view frames at a slow rate, then join them into a timelapse video.
#
#   ./timelapse.sh DIR [live-view options]
#
# FPS (default 0.2: one frame every 5 s) and FRAMES (default 720: an hour at
# that rate) set the capture: use these, not --fps or --frames, which this
# script already passes. DIR must be new or hold no frames yet. The video
# (DIR.mp4) plays at 30 fps. Frames are live-view previews, not
# full-resolution photos. Needs ffmpeg with libx264 for the video.
set -euo pipefail
SCP="${SONY_CAMERA_PTP:-sony-camera-ptp}"
DIR="${1:?usage: $0 DIR [live-view options]}"
shift
# shots/ -> shots, so the video is shots.mp4, not shots/.mp4.
while [[ "$DIR" == */ && "$DIR" != / ]]; do DIR="${DIR%/}"; done
case "$DIR" in
  / | . | .. | */. | */..)
    echo "$0: DIR must name a directory, not $DIR, so the video gets a name" >&2
    exit 2
    ;;
esac
# Frames from an earlier run would end up in this video.
if compgen -G "$DIR/lv*.jpg" >/dev/null; then
  echo "$0: $DIR already holds frames; use a new or empty directory" >&2
  exit 2
fi

"$SCP" live-view --out "$DIR" --fps "${FPS:-0.2}" --frames "${FRAMES:-720}" "$@"

ffmpeg -hide_banner -loglevel warning -stats \
  -framerate 30 -start_number 0 -i "$DIR/lv%08d.jpg" \
  -vf format=yuv420p -c:v libx264 -crf 20 -movflags +faststart "$DIR.mp4"
echo "wrote $DIR.mp4"
