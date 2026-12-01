#!/usr/bin/env bash
# Send the camera's live view to OBS (or anything that reads MPEG-TS over UDP).
#
#   ./obs-udp.sh [live-view options]
#
# In OBS, add a Media Source: untick "Local File", set Input to
# udp://127.0.0.1:5000 and Input Format to mpegts. OBS's Virtual Camera then
# makes the camera available as a webcam to other apps.
#
# Needs ffmpeg with libx264. Set PORT to use another port. Press Ctrl+C to stop.
set -euo pipefail
SCP="${SONY_CAMERA_PTP:-sony-camera-ptp}"
PORT="${PORT:-5000}"

# Re-encodes to H.264 tuned for low latency: MPEG-TS can't carry MJPEG.
"$SCP" live-view "$@" |
  ffmpeg -hide_banner -loglevel warning \
    -f mjpeg -use_wallclock_as_timestamps 1 -fflags nobuffer -i - \
    -vf format=yuv420p -c:v libx264 -preset ultrafast -tune zerolatency -g 30 \
    -f mpegts "udp://127.0.0.1:${PORT}?pkt_size=1316"
