# Live-view scripts

`sony-camera-ptp live-view` writes the camera's live view to stdout as a raw MJPEG stream (JPEG frames back to back, up to about 30 per second). These scripts pipe it into other programs. Each one passes extra arguments on to `live-view` (for example `--fps 10` or `--device 2:1`; `timelapse.sh` takes its rate and frame count from `FPS` and `FRAMES` instead), and uses the `sony-camera-ptp` on your `PATH` unless `SONY_CAMERA_PTP` names another binary.

| Script | What it does | Needs |
| :--- | :--- | :--- |
| [`preview-ffplay.sh`](preview-ffplay.sh) | Preview in a window, with as little delay as possible | ffplay (FFmpeg) |
| [`preview-vlc.sh`](preview-vlc.sh) | Preview in VLC | VLC |
| [`record-mp4.sh`](record-mp4.sh) | Record to an H.264 MP4 at 30 fps | ffmpeg with libx264 |
| [`obs-udp.sh`](obs-udp.sh) | Send to OBS over UDP; OBS's Virtual Camera makes it a webcam | ffmpeg with libx264, OBS |
| [`webcam-v4l2loopback.sh`](webcam-v4l2loopback.sh) | Linux: a webcam device (`/dev/video10`) | ffmpeg, v4l2loopback |
| [`timelapse.sh`](timelapse.sh) | Save a frame every few seconds, then make a video | ffmpeg with libx264 |

A raw MJPEG stream carries no timestamps, so readers must either timestamp frames as they arrive (ffmpeg's `-use_wallclock_as_timestamps 1`, as these scripts do) or assume a rate (VLC's `--mjpeg-fps`). Assuming a rate drifts when the camera's rate varies.

On macOS, run `killall -9 ptpcamerad` first if the tool says the camera is busy.
