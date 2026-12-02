# sony-camera-ptp

[![crates.io](https://img.shields.io/crates/v/sony-camera-ptp.svg)](https://crates.io/crates/sony-camera-ptp)
[![docs.rs](https://img.shields.io/docsrs/sony-camera-ptp)](https://docs.rs/sony-camera-ptp)
[![CI](https://github.com/shingkai/sony-camera-ptp/actions/workflows/ci.yml/badge.svg)](https://github.com/shingkai/sony-camera-ptp/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)

Control Sony cameras from your computer over USB, in pure Rust: take pictures (single, burst, bulb), download them, stream live view, and change settings like ISO, shutter speed and aperture.

It uses the camera's **PC Remote** mode (Sony's Camera Control PTP protocol), so there are no Sony drivers, SDKs or C libraries to install. It comes as a **library** (`sony-camera-ptp`) and a **command-line tool** (`sony-camera-ptp-cli`).

> **Version 0.1.** Tested on the Sony RX100 IV and a7 III, on Linux and macOS, but all [supported cameras](#supported-cameras) should work. Cameras from 2020 onwards use a newer protocol version that is implemented but not yet tested on hardware; if you have one, [validating it](#validate-your-camera) helps a lot.

## Quick start

### 1. Set up the camera

- In the camera's menu, set **USB Connection** to **PC Remote**. (Not "MTP" or "Mass Storage".)
- If the camera has a **Still Image Save Destination** setting, choose one that includes the PC.
- Keep the camera in a shooting mode, not playback.
- Connect it with a USB cable.

### 2. Set up your computer

**Linux:** give your user access to Sony USB devices with a udev rule:

```sh
echo 'SUBSYSTEM=="usb", ATTR{idVendor}=="054c", MODE="0660", GROUP="plugdev", TAG+="uaccess"' \
  | sudo tee /etc/udev/rules.d/70-sony-camera.rules
sudo udevadm control --reload-rules
```

`TAG+="uaccess"` covers users logged in at the machine. Over SSH or on a headless machine (e.g. a Raspberry Pi), also add yourself to the `plugdev` group with `sudo usermod -aG plugdev $USER` and log in again. Then unplug and replug the camera. If a file manager or `gphoto2` grabs the camera when you plug it in, close it (the tool will say the camera is busy).

**macOS:** the first time you plug in a camera, macOS asks whether to allow the accessory to connect; allow it. The system's `ptpcamerad` then claims the camera, and the tool says the camera is busy. Quit Image Capture and Photos, run `killall -9 ptpcamerad` (it ignores a plain `killall`), and retry. launchd restarts `ptpcamerad` within seconds, but it doesn't take back a camera that's already connected. Expect to do this again after plugging a camera in.

**Windows** isn't supported yet.

### 3. Install the command-line tool

With [Rust](https://rustup.rs) 1.85 or newer installed:

```sh
cargo install sony-camera-ptp-cli
```

This installs the `sony-camera-ptp` command.

### 4. Try it

```sh
sony-camera-ptp discover                 # is the camera there, and in PC Remote mode?
sony-camera-ptp info                     # model, protocol, what it supports
sony-camera-ptp capture --out photos/    # take a picture and download it
sony-camera-ptp live-view --out frames/ --frames 30
sony-camera-ptp set 0xD21E 800 --exposure   # ISO 800
```

With more than one camera connected, the tool asks which one to use (or pass `--device BUS:ADDRESS`, as shown by `discover`).

## Stream live view

`live-view` writes the camera's live view to stdout as an MJPEG stream (up to about 30 fps, at preview resolution) for a player or encoder to read:

```sh
sony-camera-ptp live-view | ffplay -f mjpeg -use_wallclock_as_timestamps 1 -fflags nobuffer -
```

`--fps RATE` slows it down (e.g. `--fps 1`), `--frames N` stops after N frames, and `--out DIR` saves JPEG files instead. [Example scripts](https://github.com/shingkai/sony-camera-ptp/tree/main/crates/sony-camera-ptp-cli/examples) preview it in ffplay or VLC, record it to MP4, send it to OBS (whose Virtual Camera makes it a webcam), make it a webcam on Linux with v4l2loopback, and make timelapses.

## Validate your camera

`validate` runs a set of checks against the connected camera and prints a report:

```sh
sony-camera-ptp validate
```

It checks that the camera connects and reports everything the library needs, reads live view, changes one exposure setting and one drive-mode setting **and puts them back**, and takes **one picture** (kept in memory and discarded unless you pass `--out DIR`). It takes under a minute.

The report shows the camera model, the firmware version it reports, the protocol version, and every check's result. It never includes the serial number. For example:

```text
# sony-camera-ptp validation report

- Camera: ILCE-7M3
- Firmware (as reported over USB): 3.0
- Protocol: V2
...
| Check | Result | Details | Time |
|---|---|---|---|
| Connect | pass | protocol V2 | 0.0 s |
| Live view | pass | 15 frames, 30.9 fps, ~139 KB each | 0.5 s |
| Exposure step | pass | ISO Sensitivity: ISO 6400 -> ISO 8000 in 0.7 s, and back | 1.3 s |
| Capture and download | pass | JPEG 1.7 MB + RAW 49.1 MB in 3.3 s | 3.3 s |
...
9 passed, 0 failed, 0 skipped.
```

Options:

| Option | What it does |
| :--- | :--- |
| `--no-capture` | Don't take a picture |
| `--out DIR` | Save the test picture |
| `--report FILE` | Also write the report to a file |
| `--frames N` | Live-view frames to read (default 15) |

For the capture check, point the camera at something with detail (or use manual focus), or it may not be able to focus.

**Please share your report**, especially for a camera that isn't listed as tested below, or if anything fails. [Open a camera report](https://github.com/shingkai/sony-camera-ptp/issues/new?template=camera-report.md) with it. To include a full record of what was sent and received, add `--trace trace.jsonl --redact` (redaction removes serial numbers and image data):

```sh
sony-camera-ptp --trace trace.jsonl --redact validate --report report.md
```

## Use the library

```sh
cargo add sony-camera-ptp
```

```rust
use sony_camera_ptp::transport::usb::{UsbOptions, UsbTransport};
use sony_camera_ptp::{CaptureOptions, ConnectOptions, SonyCamera};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let transport = UsbTransport::open_first(UsbOptions::default())?;
    let mut cam = SonyCamera::connect(transport, ConnectOptions::default())?;
    for file in cam.capture(&CaptureOptions::default())? {
        std::fs::write(&file.info.filename, &file.data)?;
    }
    Ok(())
}
```

More examples, each runnable with `cargo run --example <name>` from this repository:

| Example | What it does |
| :--- | :--- |
| [`info`](https://github.com/shingkai/sony-camera-ptp/blob/main/crates/sony-camera-ptp/examples/info.rs) | Print the camera's model, exposure settings and every property |
| [`capture`](https://github.com/shingkai/sony-camera-ptp/blob/main/crates/sony-camera-ptp/examples/capture.rs) | Take a picture and save the files |
| [`live_view`](https://github.com/shingkai/sony-camera-ptp/blob/main/crates/sony-camera-ptp/examples/live_view.rs) | Save 30 live-view frames |
| [`set_exposure`](https://github.com/shingkai/sony-camera-ptp/blob/main/crates/sony-camera-ptp/examples/set_exposure.rs) | Set ISO, shutter speed and aperture |
| [`burst`](https://github.com/shingkai/sony-camera-ptp/blob/main/crates/sony-camera-ptp/examples/burst.rs) | Shoot a one-second burst and save every shot |

The library returns the camera's files and frames as bytes (JPEG, RAW, HEIF); decoding them is up to your application.

## Supported cameras

**Only USB is supported for now.** Network control (PTP/IP over Wi-Fi or wired LAN) is on the [roadmap](https://github.com/shingkai/sony-camera-ptp/blob/main/DEVELOPING.md#network-control), but neither camera we test with offers PTP/IP remote control, so it waits for newer hardware.

Sony lists the models below as supporting its Camera Control PTP protocol; the PTP 3, PTP 2, USB and Network columns are Sony's. The DSC-RX100M4 isn't on Sony's list; its row comes from our own testing. **Library support** is ours:

- **PTP 2 or PTP 3:** the library asks for protocol version 3 and falls back to version 2, so a camera that speaks both runs PTP 3. Version 2 is tested on hardware; version 3 is implemented but not yet tested.
- **USB or network:** the library supports USB only, so models that Sony lists for network control only can't be used yet.
- **Tested** means we've run it on that model ourselves; **Untested** cameras should work, and [validating yours](#validate-your-camera) helps.

<details>
<summary>Compatibility list</summary>

| Model | PTP 3 | PTP 2 | USB | Network | Library support |
| :--- | :---: | :---: | :---: | :---: | :--- |
| ILCE-1M2 | ✓ | ✓⁴ | ✓ | ✓ | Untested (PTP 3, USB) |
| ILCE-1 | ✓ | ✓⁴ | ✓ | ✓ | Untested (PTP 3, USB) |
| ILCE-9M3 | ✓ | ✓⁴ | ✓ | ✓ | Untested (PTP 3, USB) |
| ILCE-9M2 | ✓ | ✓ | ✓ | ✓ | Untested (PTP 3, USB) |
| ILCE-7RM6 | ✓ | | ✓ | ✓ | Untested (PTP 3, USB) |
| ILCE-7RM5 | ✓ | ✓⁴ | ✓ | ✓ | Untested (PTP 3, USB) |
| ILCE-7RM4A | ✓ | ✓ | ✓ | ✓ | Untested (PTP 3, USB) |
| ILCE-7RM4 | ✓ | ✓ | ✓ | ✓ | Untested (PTP 3, USB) |
| ILCE-7M5 | ✓ | | ✓ | ✓ | Untested (PTP 3, USB) |
| ILCE-7M4 | ✓ | ✓⁴ | ✓ | ✓ | Untested (PTP 3, USB) |
| ILCE-7SM3 | ✓ | ✓⁴ | ✓ | ✓ | Untested (PTP 3, USB) |
| ILCE-7RM3A | | ✓ | ✓ | | Untested (PTP 2, USB) |
| ILCE-7M3 | | ✓ | ✓ | ✓ | Tested (PTP 2, USB) |
| ILCE-7M2 | | ✓ | ✓ | | Untested (PTP 2, USB) |
| ILCE-7CM2 | ✓ | ✓⁴ | ✓ | ✓ | Untested (PTP 3, USB) |
| ILCE-7CR | ✓ | ✓⁴ | ✓ | ✓ | Untested (PTP 3, USB) |
| ILCE-7C | ✓ | ✓ | ✓ | ✓ | Untested (PTP 3, USB) |
| ILCE-6700 | ✓ | ✓⁴ | ✓ | ✓ | Untested (PTP 3, USB) |
| ILCE-6600 | | ✓ | ✓ | | Untested (PTP 2, USB) |
| ILCE-6400(A) | | ✓ | ✓ | | Untested (PTP 2, USB) |
| ILCE-6100(A) | | ✓ | ✓ | | Untested (PTP 2, USB) |
| ILX-LR1 | ✓ | ✓⁴ | ✓ | ✓ | Untested (PTP 3, USB) |
| MPC-2610 | ✓¹² | | | ✓ | Unsupported ([see roadmap](https://github.com/shingkai/sony-camera-ptp/blob/main/DEVELOPING.md#network-control)) |
| ILME-FR7 | ✓² | | | ✓ | Unsupported ([see roadmap](https://github.com/shingkai/sony-camera-ptp/blob/main/DEVELOPING.md#network-control)) |
| ILME-FX6 | ✓¹² | | | ✓ | Unsupported ([see roadmap](https://github.com/shingkai/sony-camera-ptp/blob/main/DEVELOPING.md#network-control)) |
| ILME-FX3(A) | ✓ | ✓⁴ | ✓ | ✓ | Untested (PTP 3, USB) |
| ILME-FX2 | ✓ | ✓⁴ | ✓ | ✓ | Untested (PTP 3, USB) |
| ILME-FX30 | ✓ | ✓⁴ | ✓ | ✓ | Untested (PTP 3, USB) |
| ZV-E1 | ✓ | ✓⁴ | ✓ | ✓ | Untested (PTP 3, USB) |
| ZV-E10M2 | ✓ | ✓⁴ | ✓ | ✓ | Untested (PTP 3, USB) |
| ZV-E10 | ✓ | ✓ | ✓ | ✓ | Untested (PTP 3, USB) |
| ZV-1M2 | ✓ | ✓ | ✓ | | Untested (PTP 3, USB) |
| ZV-1F | ✓ | ✓ | ✓ | | Untested (PTP 3, USB) |
| ZV-1(A) | ✓ | ✓ | ✓ | | Untested (PTP 3, USB) |
| DSC-RX1RM3 | ✓ | | ✓ | ✓ | Untested (PTP 3, USB) |
| DSC-RX0M2 | ✓ | ✓ | ✓ | | Untested (PTP 3, USB) |
| DSC-RX100M7(A) | ✓ | ✓ | ✓ | | Untested (PTP 3, USB) |
| DSC-RX100M5A | | ✓ | ✓ | | Untested (PTP 2, USB) |
| DSC-RX100M4 | | ✓ | ✓ | | Tested (PTP 2, USB) |
| DSC-RX10M4 | | ✓ | ✓ | | Untested (PTP 2, USB) |
| DSC-HX99 | | ✓ | ✓ | | Untested (PTP 2, USB) |
| PXW-Z300 / Z380 | ✓¹² | | | ✓ | Unsupported ([see roadmap](https://github.com/shingkai/sony-camera-ptp/blob/main/DEVELOPING.md#network-control)) |
| PXW-Z200 | ✓¹² | | | ✓ | Unsupported ([see roadmap](https://github.com/shingkai/sony-camera-ptp/blob/main/DEVELOPING.md#network-control)) |
| HXR-NX800 | ✓¹² | | | ✓ | Unsupported ([see roadmap](https://github.com/shingkai/sony-camera-ptp/blob/main/DEVELOPING.md#network-control)) |
| BRC-AM7 | ✓² | | | ✓ | Unsupported ([see roadmap](https://github.com/shingkai/sony-camera-ptp/blob/main/DEVELOPING.md#network-control)) |

¹ No live view. ² No contents transfer mode. ⁴ Sony marks PTP 2 as deprecated on this body and may drop it by 2027.

</details>

## Command-line reference

Run `sony-camera-ptp help <command>` for every option.

| Command | What it does |
| :--- | :--- |
| `discover` | List connected Sony cameras and their USB mode |
| `info` | Model, protocol version and supported operations |
| `props` | Every property and control with its value |
| `get CODE` / `set CODE VALUE` | Read or write one property (`--exposure` for ISO, shutter, aperture, compensation) |
| `capture --out DIR` | Take a picture and download it (`--hold-ms` for a burst, `--bulb SECONDS` for bulb) |
| `drain --out DIR` | Download pictures already waiting in the camera |
| `live-view` | Stream live view as MJPEG to stdout (`--out DIR` saves frames, `--fps`, `--frames`) |
| `trigger` | Press the shutter without downloading |
| `watch` | Print property changes as they happen |
| `validate` | Check the camera against the library and print a report |

Global options: `--device BUS:ADDRESS` picks a camera; `--trace FILE --redact` records what is sent and received.

## Troubleshooting

| Message | What to do |
| :--- | :--- |
| *camera is not in PC Remote mode* | Set **USB Connection** to **PC Remote** on the camera and reconnect |
| *permission denied* | Add the udev rule above (Linux), then replug the camera |
| *camera interface is busy* | Another program has the camera: close file managers, photo apps and `gphoto2` (on macOS, run `killall -9 ptpcamerad`) |
| *no shot: autofocus didn't find focus* | Point the camera at something with detail, or switch to manual focus |
| *didn't change to the requested value* | The setting can't be changed in the camera's current mode (e.g. shutter speed in P), or the value is outside a limit set in the camera's menu |
| *the camera saves to its card only* | Set **Still Image Save Destination** to include the PC |

## Changes

See [CHANGELOG.md](https://github.com/shingkai/sony-camera-ptp/blob/main/CHANGELOG.md).

## Developing

How the library works, how Sony's protocol behaves in practice, where cameras differ from Sony's documentation, known limitations, and how to test: see **[DEVELOPING.md](https://github.com/shingkai/sony-camera-ptp/blob/main/DEVELOPING.md)**.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](https://github.com/shingkai/sony-camera-ptp/blob/main/LICENSE-APACHE) or <https://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](https://github.com/shingkai/sony-camera-ptp/blob/main/LICENSE-MIT) or <https://opensource.org/licenses/MIT>)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this project by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.

This project is not affiliated with, endorsed by or supported by Sony. "Sony", "Alpha" and the camera model names are trademarks of their owners. Controlling a camera through third-party software is at your own risk.
