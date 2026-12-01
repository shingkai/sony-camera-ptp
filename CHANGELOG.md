# Changelog

All notable changes to `sony-camera-ptp` and `sony-camera-ptp-cli` are listed here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow [Semantic Versioning](https://semver.org/) (before 1.0, minor releases may break the API).

## [Unreleased]

## [0.2.0] - 2026-12-01

### Added

- `live-view` streams MJPEG to stdout by default, for ffplay, VLC, ffmpeg or OBS to read. `--fps RATE` limits the rate (decimals allowed, e.g. `0.2` for one frame every 5 s), `--frames N` stops after N frames, and `--out DIR` saves JPEG files as before. It refuses to stream to a terminal, ends quietly when the reader closes the pipe, and recovers from transient errors.
- Example scripts in `crates/sony-camera-ptp-cli/examples/`: preview in ffplay or VLC, record to MP4, send to OBS over UDP, a Linux webcam through v4l2loopback, and timelapses.
- `SonyCamera::wait_live_view_ready`: wait until Live View Status is enabled.
- CLI help lists global options under their own heading.

### Fixed

- `live_view_frame` waits up to 3 s for Live View Status to turn enabled instead of failing at once, so live view works right after connecting (the RX100 IV reports it disabled for about a second).
- `live_view_frame` reports `Error::LiveViewUnavailable` when live view is turned off mid-stream (playback, a menu) instead of `AccessDenied` after retrying. A dataset with an empty image is retried as "no frame yet" instead of being returned (failing with `Error::NotReady` if no image comes within 3 s).
- On macOS, unplugging the camera during a transfer now reports `Error::Disconnected` instead of `USB error: … unknown (error 0xe00002d8)`.

### Changed

- macOS (15.5, Apple silicon) is now tested with the RX100 IV and a7 III: `validate` passes all checks on both, including capture (RAW+JPEG on the a7 III). Recovery after a killed client and unplug detection were also tested on the RX100 IV.
- **Breaking (CLI):** `live-view` without `--out` now streams to stdout instead of failing; `--frames` defaults to unlimited instead of 1. Per-frame lines go to stderr.
- The busy-interface error and the README now say to run `killall -9 ptpcamerad` on macOS; `ptpcamerad` ignores a plain `killall`. The README also mentions macOS's one-time prompt to allow a new USB accessory.

## [0.1.0] - 2026-12-01

First release of the library (`sony-camera-ptp`) and the command-line tool (`sony-camera-ptp-cli`, installs the `sony-camera-ptp` command). Both are dual-licensed under MIT or Apache-2.0.

### Library

- **USB transport** in pure Rust (`nusb`): discovery, PC Remote / MTP / Mass Storage detection, PTP-over-USB framing, events, and recovery from stalls, stale data left by a killed client, stale sessions, and unplugs (including Linux's EPROTO case).
- **Connect and protocol negotiation**: asks for Camera Control PTP 3 and uses whichever version the camera answers (v2 for bodies before 2020); v2 can be requested.
- **Properties and controls**: every descriptor, with types, allowed values (one enum list on v2, two on v3), enabled state, control types, and names for every documented property, control and event. Typed views of shutter speed, f-number, ISO, compensation, focus indication, Shooting File Info, Live View Status and save destination.
- **Writes**: `set_property` / `set_property_and_wait` (checked against allowed values, waits until the value shows), `set_property_value` for any value type including strings, and raw escape hatches.
- **Exposure**: `set_exposure` for F-number, shutter speed, ISO, exposure and flash compensation. On v2 by batched stepping with adaptive spacing (about twice as fast as single steps on long moves); on v3 by direct writes.
- **Capture**: `capture` (focus, shoot, wait, download every file, RAW+JPEG included), bursts in continuous drive (`CaptureOptions::with_hold`), `capture_bulb`, `trigger`, `request_one_shot`, `drain`, and `wait_for_shot_start`.
- **Live view**: JPEG frames at up to 30 fps, with v3 focal-frame data.
- **v3 extras**: extended codes (`0xE000`–`0xFFFF`) from vendor code version 3.10, and PC Remote priority (`0xD25A`) after connecting.
- **Traces**: `RecordingTransport` / `ReplayTransport` (feature `trace`) with redaction of serial numbers, string property values and image data.
- Per-model quirks as data (`Quirks`), support tiers, and examples (`info`, `capture`, `live_view`, `set_exposure`, `burst`).

### Command-line tool

- `discover`, `info`, `props`, `get`, `set` (`--exposure` for exposure settings), `step`, `button`, `watch`, `trigger`, `capture` (`--hold-ms` burst, `--bulb`), `drain`, `live-view`, `raw-set`.
- `validate`: checks a connected camera against the library and prints a shareable report (model, firmware, protocol, results; no serial number).
- Asks which camera to use when several are connected; `--trace FILE --redact` records a session.

### Tested

- Sony RX100 IV (DSC-RX100M4) and a7 III (ILCE-7M3), both protocol v2, on Linux (Raspberry Pi 4): connect, properties, exposure stepping, capture including RAW+JPEG, burst, bulb, one-shot release, live view, and `validate` (all checks pass).

### Known limitations

- Protocol v3 (cameras from 2020 onwards) is implemented from Sony's reference but not yet tested on a camera.
- macOS is untested; Windows isn't supported; network (PTP/IP) control isn't implemented.
- Live-view frame rate can vary between about 1 and 30 fps over long sessions (camera-side, cause unknown).
- Minimum supported Rust version: 1.85 for both crates.

[Unreleased]: https://github.com/shingkai/sony-camera-ptp/compare/v0.2.0...HEAD
[0.2.0]: https://github.com/shingkai/sony-camera-ptp/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/shingkai/sony-camera-ptp/releases/tag/v0.1.0
