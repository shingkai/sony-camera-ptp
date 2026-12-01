# sony-camera-ptp

A pure-Rust library for controlling Sony cameras over USB with PTP and Sony's Camera Control PTP extensions, the protocol behind the cameras' **PC Remote** mode. It covers both protocol versions: **PTP 2** for bodies from before 2020 and **PTP 3** for 2020 and later.

> **Status: early development, no release yet.** Everything below works on the two v2 bodies we test with (RX100 IV, a7 III), and replay tests recorded from them are in the repo. The v3 code paths follow Sony's PTP 3 reference but haven't run on a v3 camera yet.

## What it does

| Feature | v2 | v3 |
| :--- | :--- | :--- |
| USB discovery, PC Remote / MTP / Mass Storage detection | ✓ tested | ✓ |
| Connect and protocol negotiation (asks for v3, falls back to what the camera speaks) | ✓ tested | from the reference |
| Every property and control, with names, types, allowed values and enabled state | ✓ tested | from the reference (two enum lists per property) |
| Property writes (`set_property`, `set_property_and_wait`) | ✓ tested | from the reference |
| Exposure settings (F-number, shutter, ISO, exposure and flash compensation) | ✓ tested, by batched stepping | from the reference, direct writes |
| Shutter buttons (S1/S2), capture with autofocus | ✓ tested | from the reference |
| Bulb capture | ✓ tested | from the reference |
| Downloading shots, including RAW+JPEG | ✓ tested | from the reference |
| Burst capture and download (`CaptureOptions::with_hold`) | ✓ tested | from the reference |
| One-shot release (`RequestOneShooting` / `S1 & S2`) | ✓ tested | from the reference |
| Live view (JPEG frames, up to 30 fps) | ✓ tested | from the reference, plus focal-frame data |
| v3 extended codes (`0xE000`-`0xFFFF`, vendor code version 3.10+) and PC Remote priority (`0xD25A`) | n/a | from the reference |
| String properties (`set_property_value`) | n/a | from the reference |
| Other buttons and notch controls (AEL, Near/Far, focus magnifier, ...) | raw access | raw access |
| Recording, redacting and replaying traces | ✓ | ✓ |

The library returns raw bytes (JPEG/ARW files, live-view JPEGs) and parsed PTP data. Decoding images and streaming are left to your application.

```rust
use sony_camera_ptp::transport::usb::{UsbOptions, UsbTransport};
use sony_camera_ptp::{CaptureOptions, ConnectOptions, SonyCamera};

let transport = UsbTransport::open_first(UsbOptions::default())?;
let mut cam = SonyCamera::connect(transport, ConnectOptions::default())?;
for file in cam.capture(&CaptureOptions::default())? {
    std::fs::write(&file.info.filename, &file.data)?;
}
```

## Cameras

Sony's compatibility list for Camera Control PTP (Camera Remote Command 2.02.00, June 2026):

| Model | PTP 3 | PTP 2 | USB | Network |
| :--- | :---: | :---: | :---: | :---: |
| ILCE-1M2 | ✓ | ✓⁴ | ✓ | ✓ |
| ILCE-1 | ✓ | ✓⁴ | ✓ | ✓ |
| ILCE-9M3 | ✓ | ✓⁴ | ✓ | ✓ |
| ILCE-9M2 | ✓ | ✓ | ✓ | ✓ |
| ILCE-7RM6 | ✓ | | ✓ | ✓ |
| ILCE-7RM5 | ✓ | ✓⁴ | ✓ | ✓ |
| ILCE-7RM4A | ✓ | ✓ | ✓ | ✓ |
| ILCE-7RM4 | ✓ | ✓ | ✓ | ✓ |
| ILCE-7M5 | ✓ | | ✓ | ✓ |
| ILCE-7M4 | ✓ | ✓⁴ | ✓ | ✓ |
| ILCE-7SM3 | ✓ | ✓⁴ | ✓ | ✓ |
| ILCE-7RM3A | | ✓ | ✓ | |
| **ILCE-7M3** (tested) | | ✓ | ✓ | ✓ |
| ILCE-7M2 | | ✓ | ✓ | |
| ILCE-7CM2 | ✓ | ✓⁴ | ✓ | ✓ |
| ILCE-7CR | ✓ | ✓⁴ | ✓ | ✓ |
| ILCE-7C | ✓ | ✓ | ✓ | ✓ |
| ILCE-6700 | ✓ | ✓⁴ | ✓ | ✓ |
| ILCE-6600 | | ✓ | ✓ | |
| ILCE-6400(A) | | ✓ | ✓ | |
| ILCE-6100(A) | | ✓ | ✓ | |
| ILX-LR1 | ✓ | ✓⁴ | ✓ | ✓ |
| MPC-2610 | ✓¹² | | | ✓ |
| ILME-FR7 | ✓² | | | ✓ |
| ILME-FX6 | ✓¹² | | | ✓ |
| ILME-FX3(A) | ✓ | ✓⁴ | ✓ | ✓ |
| ILME-FX2 | ✓ | ✓⁴ | ✓ | ✓ |
| ILME-FX30 | ✓ | ✓⁴ | ✓ | ✓ |
| ZV-E1 | ✓ | ✓⁴ | ✓ | ✓ |
| ZV-E10M2 | ✓ | ✓⁴ | ✓ | ✓ |
| ZV-E10 | ✓ | ✓ | ✓ | ✓ |
| ZV-1M2 | ✓ | ✓ | ✓ | |
| ZV-1F | ✓ | ✓ | ✓ | |
| ZV-1(A) | ✓ | ✓ | ✓ | |
| DSC-RX1RM3 | ✓ | | ✓ | ✓ |
| DSC-RX0M2 | ✓ | ✓ | ✓ | |
| DSC-RX100M7(A) | ✓ | ✓ | ✓ | |
| DSC-RX100M5A | | ✓ | ✓ | |
| DSC-RX10M4 | | ✓ | ✓ | |
| DSC-HX99 | | ✓ | ✓ | |
| PXW-Z300 / Z380 | ✓¹² | | | ✓ |
| PXW-Z200 | ✓¹² | | | ✓ |
| HXR-NX800 | ✓¹² | | | ✓ |
| BRC-AM7 | ✓² | | | ✓ |
| **DSC-RX100M4** (tested, not on Sony's list) | | ✓ | ✓ | |

¹ No live view. ² No contents transfer mode. ⁴ Sony marks PTP 2 as deprecated on this body and may drop it by 2027.

This crate supports USB only so far; the network column is for reference. Bodies that speak both versions are driven as v3 by default; `ConnectOptions::with_protocol(ProtocolRequest::V2)` (CLI: `--protocol v2`) asks for v2 instead.

`SonyCamera::support_tier()` reports `Tested` for the two bodies we own and `Reference` for the rest.

## Where our cameras differ from Sony's references

Found while testing the RX100 IV and a7 III. These are handled in the library, as defaults or as per-model data in `Quirks`.

- **The PTP 2 reference shows two enum lists per property; v2 cameras send one.** Sony's v2 example code reads one list too. The two-list form is v3's.
- **The get/set byte isn't reliable on v2.** Focus mode reads as get-only on the RX100 IV but accepts writes.
- **v2 exposure stepping works without the controls being listed.** Neither body lists F-number, shutter, ISO or compensation as controls, but `SDIO_ControlDevice` with that code and a signed 8-bit step changes them.
- **Stepping has its own rules.** The step's size is ignored (any positive value is one notch); a step takes 0.5–0.8 s to show; steps sent close together are sometimes dropped or merged (the RX100 IV drops about half its ISO steps at 200 ms spacing, but takes every shutter step); stepping past an end of the range wraps around (below ISO AUTO to the top of the list); enum lists can hold values the camera never steps to; and a range limit set on the body (e.g. minimum ISO) makes values unreachable. `set_exposure` sends batches with adaptive spacing, aims short, finishes one notch at a time, and gives up if the camera steps around the target. Long moves are about twice as fast as single steps (a7 III shutter 1/200 → BULB, ~39 notches: about 11 s instead of about 26 s).
- **Focus stays locked after a shot, and exposure steps are ignored meanwhile.** It lasts until a half-press without a shot. The stale "focused" state would also end `capture`'s focus wait too early and lose the shot. `set_exposure` and `capture` release the lock first.
- **Closing the session right after pressing the shutter can cancel the shot** while the camera is still focusing. Wait for the shot to start (`wait_for_shot_start`) before disconnecting.
- **With AF-S in focus priority, releasing S1/S2 immediately takes no shot** (a7 III). `capture` holds until focus is found.
- **Settings read as placeholders for up to ~2 s after the camera appears** (RX100 IV). `capture` waits for real values.
- **Live view has no frames for a while after a shot** (review image), and over long sessions its frame rate varied between about 1 and 30 fps on both bodies. `live_view_frame` retries for up to 3 s.
- **On Linux, unplugging during a transfer can show up as a protocol error (EPROTO) rather than "no device".** The transport checks the control pipe and reports `Disconnected`.

## Camera setup

On the camera, set **USB Connection** to **PC Remote** before plugging in, and keep it in a shooting mode. In MTP or Mass Storage mode the camera can't be controlled; the crate detects this and returns `Error::WrongUsbMode`. If **Still Image Save Destination** is "Camera Only", shots never reach the host and `capture` refuses to start.

## Platforms

- **Linux:** supported (development is on a Raspberry Pi 4). The user needs access to the USB device (a local seat with uaccess, or a udev rule), and nothing else may hold the camera (gphoto2, gvfs).
- **macOS:** should work. `ptpcamerad` grabs cameras on hotplug and must be stopped first; the crate reports `Error::InterfaceBusy` and never kills processes itself.
- **Windows:** out of scope for now. Cameras bind to the WPD/MTP driver, which this crate's USB backend can't use.

## Workspace

| Crate | Purpose |
| :--- | :--- |
| `sony-camera-ptp` | The library |
| `sony-camera-ptp-cli` | `sony-camera-ptp`, a thin CLI: control the camera, record traces, test the library |

```text
sony-camera-ptp discover --probe
sony-camera-ptp info
sony-camera-ptp props
sony-camera-ptp set 0xD21E 400 --exposure     # ISO 400 (steps on v2)
sony-camera-ptp capture --out shots/
sony-camera-ptp live-view --out frames/ --frames 30
sony-camera-ptp --redact --trace capture.jsonl capture --out shots/
```

Rust edition 2024. The library's minimum supported Rust version is 1.85; the CLI may need a newer one.

## Traces

`--trace FILE --redact` records every PTP transaction as JSON lines, with serial numbers masked and image data left out. Redacted traces from our bodies are in `crates/sony-camera-ptp/tests/fixtures/`, and `tests/replay.rs` replays them through the library. A trace from your camera is the best bug report.

## License

[MIT](LICENSE). Protocol knowledge comes from Sony's Camera Remote Command PTP references, checked against our own cameras. Sony's documents aren't redistributed here.

This project is not affiliated with, endorsed by or supported by Sony. "Sony", "Alpha" and the camera model names are trademarks of their owners. Controlling a camera through third-party software is at your own risk.
