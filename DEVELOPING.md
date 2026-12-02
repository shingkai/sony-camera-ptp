# Developing sony-camera-ptp

Technical notes for contributors: how the library is built, how Sony's protocol works in practice, where real cameras differ from Sony's documentation, and how the code is tested. For using the library or the CLI, see the [README](README.md).

## Sources

Protocol knowledge comes from Sony's **Camera Remote Command 2.02.00** references (*Camera Control PTP 2 Reference* for bodies from before 2020, *Camera Control PTP 3 Reference* for 2020 and later, plus Sony's example programs), checked against our own cameras. Sony's documents are licensed for personal use: never commit or redistribute them. Facts from them (codes, layouts, value meanings, the compatibility table) are fine.

Where a camera and the documents disagree, the camera wins; the differences are listed [below](#where-cameras-differ-from-sonys-references).

## Workspace

| Crate | Purpose |
| :--- | :--- |
| `crates/sony-camera-ptp` | The library |
| `crates/sony-camera-ptp-cli` | The `sony-camera-ptp` binary: a thin CLI over the library for control, recording traces and validating cameras |

Rust edition 2024. The minimum supported Rust version (MSRV) is **1.85** for both crates. Before 1.0, raising it is allowed in a minor release.

1.85 is the floor in practice: edition 2024 needs it, and so do `nusb` 0.2.6+ (the USB backend) and `clap` 4.6 (the CLI). Lowering it would mean edition 2021, pinning `nusb` to 0.2.5 or older (1.79) and so missing later backend fixes, and replacing `Option::is_none_or` (1.82): at best 1.79 for the library, for a 2024-era compiler. Not worth it.

Library features:

| Feature | Default | What it adds |
| :--- | :---: | :--- |
| `usb` | ✓ | The USB transport (`nusb`) |
| `serde` | | `Serialize`/`Deserialize` on datasets and values |
| `trace` | | `RecordingTransport`, `ReplayTransport`, redaction, the JSONL trace format (implies `serde`) |

## Architecture

```text
SonyCamera<T: PtpTransport>      sony/    connect, properties, writes, controls, capture, live view
        │
PtpTransport (trait)             transport/mod.rs   command + data phase + response, events, recovery
        │
UsbTransport ─ UsbSession<UsbIo> transport/usb/     PTP-over-USB containers, sessions, recovery
        │
NusbIo (UsbIo)                   transport/usb/nusb_io.rs   bulk/interrupt/control transfers via nusb
```

- **`PtpTransport`** works at the PTP-transaction level and has no USB concepts, so other transports (PTP/IP, OS-mediated backends, test doubles) can implement it. `tests/external_transport.rs` drives the full connect sequence through a transport defined outside the crate.
- **`UsbSession`** handles container framing, zero-length packets, events on the interrupt endpoint, and recovery. It is generic over `UsbIo`, so the framing logic is unit-tested against a scripted fake (`transport/usb/io.rs`).
- **`RecordingTransport` / `ReplayTransport`** wrap any transport to record or replay JSONL traces.
- **`sony/`** is the Sony layer: `mod.rs` (connect, properties, writes), `property.rs` (descriptor parsing), `control.rs` (buttons, stepping), `capture.rs`, `liveview.rs`, `values.rs` (typed views of common properties), `model.rs` (versions, models, quirks), `names.rs` (every documented property, control and event name).
- **Quirks:** per-model differences live as data in `Quirks` (`sony/model.rs`). A model without an entry gets the reference behaviour.

## Protocol essentials

**Connect.** `GetDeviceInfo` (outside a session, to detect MTP mode), `OpenSession`, `SDIO_Connect` phases 1 and 2, `SDIO_GetExtDeviceInfo` with the initiator version, `SDIO_Connect` phase 3. The camera answers `SDIO_GetExtDeviceInfo` with the version it will speak. We ask for v3 (`0x012C`); a v2-only body answers v2 (`0x00C8`). Bodies that speak both use whichever is asked for (`ProtocolRequest::V2` forces v2).

**v3 extras.** Response parameter 1 of `SDIO_GetExtDeviceInfo` is the vendor code version. From 3.10 (`0x0136`) the host repeats `SDIO_GetExtDeviceInfo` with parameter 2 = 1 and then passes the same flag on `SDIO_SetExtDevicePropValue`, `SDIO_ControlDevice` and `SDIO_GetAllExtDevicePropInfo` (`[0, 1]`), which unlocks codes `0xE000`–`0xFFFF`. After connecting, v3 sets Position Key Setting (`0xD25A`) to PC Remote priority (`ConnectOptions::host_priority`); the camera resets it when the session closes.

**Properties.** `SDIO_GetAllExtDevicePropInfo` returns a `u64` count and concatenated descriptors: code, data type, get/set (or control type for controls: `0x81` button, `0x82` notch, `0x83` lock, `0x84` variable), is-enabled (`0` no, `1` yes, `2` display only), factory default, current value, form (none, range, or enum). There is no per-descriptor length, so an unknown type or form stops the parse; the snapshot keeps what came before (`PropertySnapshot::is_partial`).

**Enum lists.** v2 sends one list per enum property; v3 sends two (values the host may set, then values the camera may report).

**Shots.** A shot taken in PC Remote mode waits in camera memory. Shooting File Info (`0xD215`): `0` nothing, `0x0001`–`0x7FFF` processing, top bit set with a count of at least 1: that many shots ready. While ready, `GetObjectInfo`/`GetObject` on handle `0xFFFFC001` return the oldest file; repeat until the count is 0. RAW+JPEG gives the JPEG, then the RAW, under one count.

**Live view.** Handle `0xFFFFC002`, only while Live View Status (`0xD221`) is `1`. Read `GetObjectInfo` once; each `GetObject` returns a `u32` offset and size of the JPEG (v3 adds focal-frame info). At most 30 frames per second. No frame yet: size 0 and `AccessDenied`.

**Writes.** `SDIO_SetExtDevicePropValue` with the value at the property's width. The camera answers OK even when it ignores a value, so `set_property_and_wait` re-reads until the value shows. On v2, F-number, exposure and flash compensation, shutter speed and ISO are read-only properties, changed by stepping a notch control of the same code (`SDIO_ControlDevice`, one signed byte).

**Events.** Older bodies don't deliver every event, so the library always polls `SDIO_GetAllExtDevicePropInfo`; events only wake a wait early. `SDIE_DevicePropChanged` (`0xC203`) doesn't say which property changed.

## Where cameras differ from Sony's references

Found on the RX100 IV and a7 III. All are handled in the library.

- **The PTP 2 reference shows two enum lists per property; v2 cameras send one.** Sony's v2 example code reads one too.
- **The get/set byte isn't reliable on v2.** Focus mode reads as get-only on the RX100 IV but accepts writes.
- **v2 exposure stepping works without the controls being listed.** Neither body lists F-number, shutter, ISO or compensation as controls, but stepping them works.
- **Stepping has its own rules:**
  - A step's size is ignored: any positive value moves one notch.
  - A step takes 0.5–0.8 s to show.
  - Steps sent close together are dropped or merged. The RX100 IV drops about half its ISO steps at 200 ms spacing, but takes every shutter step.
  - Stepping past an end of the range wraps around (below ISO AUTO to the top of the list).
  - Enum lists hold values the camera never steps to (ISO 25/50/64 on the RX100 IV; stray `1` and `2` in its exposure-compensation list).
  - A range limit set on the body (e.g. minimum ISO 800) makes values unreachable.
  - From ISO AUTO, the a7 III steps to the last manual ISO used.

  `set_by_steps` therefore learns the step direction with one step, then sends batches with adaptive spacing that aim short of the target, finishes one notch at a time, and gives up when the camera steps around the target. Long moves take about half the time of single steps.
- **Focus stays locked after a shot** until a half-press without a shot, and exposure steps are ignored meanwhile. The stale "focused" state would also end a capture's focus wait too early. `set_exposure` and `capture` release the lock first.
- **Closing the session before a shot starts cancels it** while the camera is still focusing (`trigger`, `request_one_shot`). Use `wait_for_shot_start` first.
- **With AF-S in focus priority, an immediate S1/S2 release takes no shot** (a7 III). `capture` waits for focus.
- **Settings read as placeholders for up to ~2 s after the camera appears** (RX100 IV). `capture` waits for real values (`Quirks::placeholder_settings_after_connect`).
- **Live view stops while the camera shows its review image** after a shot. `live_view_frame` retries for up to 3 s.
- **Live View Status reads disabled for up to ~1 s after the camera appears** (RX100 IV, with the placeholder settings). `live_view_frame` waits up to 3 s for it to turn enabled (`wait_live_view_ready`).
- **On Linux, an unplug during a transfer often fails with EPROTO**, not "no device": the host controller sees a transaction error before the hub reports the port change (likelier behind hubs). **On macOS it fails with `kIOReturnNotReady`** (`0xe00002d8`), which nusb reports as `Unknown`. In both cases the transport checks the control pipe and reports `Disconnected`.
- **A killed client leaves the rest of a data phase queued**, and its session open. Connect drains the pipe and closes the stale session.
- **A class DeviceReset ends the session.** Recovery redoes the full handshake.
- **On macOS, `ptpcamerad` can hold the interface** (the library reports `InterfaceBusy` and never kills processes). It claims a camera when it's plugged in (seen with the RX100 IV on macOS 15.5), and ignores SIGTERM; `killall -9 ptpcamerad` frees the camera. launchd restarts it within seconds; the restarted copy doesn't take a camera that's already attached, and didn't take the a7 III back after the camera was power-cycled either. It leaves a session open, which connect closes. macOS also asks once per new device whether to allow the USB accessory to connect.

## Limitations and open questions

- **v3 has not run on a camera.** The v3 paths (two-list parsing, extended codes, PC Remote priority, string writes, direct exposure writes) follow the PTP 3 reference and are covered by scripted tests only.
- **Live-view frame rate varies.** Over long sessions it swung between about 1 and 30 fps on both bodies, with old and new builds alike. The cause, on the camera side, is unknown.
- **Windows is out of scope.** Cameras bind to the WPD/MTP driver, which `nusb` can't use; it would need a WinUSB driver or a WPD backend.
- **USB only.** PTP/IP (network) fits the transport trait but isn't implemented.
- **Firmware version.** `DeviceInfo.DeviceVersion` isn't the menu firmware version on every body (the RX100 IV reports `1.0` with firmware 1.30).

## Testing

CI (`.github/workflows/ci.yml`) runs all of these except the hardware check, on Linux and macOS.

```text
cargo test --workspace --all-features
cargo clippy --workspace --all-features --all-targets
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --all-features
cargo +1.85 build --workspace --all-features --all-targets
cargo build -p sony-camera-ptp --no-default-features
```

| Kind | Where | What it covers |
| :--- | :--- | :--- |
| Unit tests | `src/**` | Framing, parsing (with `proptest`), values, redaction |
| Third-party transport | `tests/external_transport.rs` | The connect sequence for v2 and v3, scripted |
| Replay | `tests/replay.rs` | Redacted traces from our bodies: connect, capture, RAW+JPEG, one-shot, live view, burst, bulb |
| Simulated camera | `tests/stepping.rs` | Exposure stepping against a camera model with dropped steps, wrap-around, unreachable values and range limits |
| Hardware | `sony-camera-ptp validate` | A connected camera, end to end |

Replay tests make the same library calls as the CLI command that recorded the trace, so a change in what the library sends fails them. Loops with timing-based exits (stepping) can't be replayed reliably; they're tested against the simulator instead.

## Traces

`sony-camera-ptp --trace FILE --redact <command>` records every PTP transaction as JSON lines. Redaction masks serial numbers (in `DeviceInfo`) and string property values (in `0x9209`), and leaves out image data (`GetObject`, `GetPartialObject`, `GetThumb`); lengths are kept. Repeated identical property reads are stored as `"..."`.

`--trace-wire FILE` records raw USB transfers and is **never** redacted.

To add a fixture: record with `--redact`, check the serial is masked, copy it to `crates/sony-camera-ptp/tests/fixtures/<model>/`, and add a test in `tests/replay.rs` that makes the same library calls as the command that recorded it. Keep fixtures small (image data is elided, but replay allocates zeros of the recorded size).

## Roadmap

1. **Validate protocol v3 on hardware.** The v3 paths (two enum lists, extended codes from vendor code version 3.10, PC Remote priority, direct exposure writes, string writes, v3 live-view focal frames) follow the PTP 3 reference but have only run against scripted tests. The goal: `validate` passing on a 2020-or-later body, redacted replay fixtures from it, and fixes for wherever the camera and the reference disagree.
2. **Validate more cameras, through community reports.** Owners run `sony-camera-ptp validate` and share the report through the camera report issue template, with a redacted trace when something fails. Each passing model is marked Tested in the README's Library support column. Model-specific behaviour becomes a `Quirks` entry, and useful traces become replay fixtures.
3. <a id="network-control"></a>**Network (Wi-Fi) control.** A PTP/IP transport implementing `PtpTransport`, so the Sony layer works unchanged over a network. That includes discovering cameras and whatever pairing or authentication Sony's network connection needs, and it opens up the models Sony lists as network-only.
