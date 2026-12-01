//! `validate`: run a suite of checks against a connected camera and print a
//! report someone can paste into an issue. The report names the model and
//! firmware but never the serial number.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sony_camera_ptp::codes::{OpCode, PropCode};
use sony_camera_ptp::ptp::PtpValue;
use sony_camera_ptp::sony::values::{LiveViewStatus, ShootingFileInfo};
use sony_camera_ptp::sony::{Enabled, PropertyForm, exposure_order};
use sony_camera_ptp::{CaptureOptions, Error};

use crate::{BoxErr, Cam, Cli};

/// What `validate` does beyond the read-only checks.
pub(crate) struct Options {
    /// Take (and download) one picture.
    pub capture: bool,
    /// Live-view frames to read.
    pub frames: u32,
    /// Where to save the test picture, if anywhere.
    pub out: Option<PathBuf>,
}

enum Outcome {
    Pass(String),
    Fail(String),
    Skip(String),
}

struct Check {
    name: &'static str,
    outcome: Outcome,
    took: Duration,
}

/// Run one check, timing it. An error counts as a failure.
fn check(
    results: &mut Vec<Check>,
    name: &'static str,
    f: impl FnOnce() -> Result<Outcome, BoxErr>,
) {
    eprint!("  {name} ... ");
    let t0 = Instant::now();
    let outcome = f().unwrap_or_else(|e| Outcome::Fail(e.to_string()));
    eprintln!(
        "{}",
        match &outcome {
            Outcome::Pass(_) => "ok",
            Outcome::Fail(_) => "FAILED",
            Outcome::Skip(_) => "skipped",
        }
    );
    results.push(Check {
        name,
        outcome,
        took: t0.elapsed(),
    });
}

pub(crate) fn run(cli: &Cli, opts: &Options, report_path: Option<&Path>) -> Result<(), BoxErr> {
    eprintln!("Validating; this takes about a minute.");
    let mut results = Vec::new();
    let t0 = Instant::now();
    let connected = crate::connect(cli);
    // One line after the fact: connecting logs, which would split it.
    eprintln!(
        "  Connect ... {}",
        if connected.is_ok() { "ok" } else { "FAILED" }
    );
    let (mut cam, dev) = match connected {
        Ok(c) => c,
        Err(e) => {
            results.push(Check {
                name: "Connect",
                outcome: Outcome::Fail(e.to_string()),
                took: t0.elapsed(),
            });
            let report = render(None, &results);
            return finish(&report, report_path, &results);
        }
    };
    results.push(Check {
        name: "Connect",
        outcome: Outcome::Pass(format!(
            "protocol {:?}{}",
            cam.protocol_version(),
            if cam.extended_codes() {
                ", extended codes"
            } else {
                ""
            }
        )),
        took: t0.elapsed(),
    });

    check(&mut results, "Required operations", || {
        let needed = [
            OpCode::GET_OBJECT_INFO,
            OpCode::GET_OBJECT,
            OpCode::SDIO_CONNECT,
            OpCode::SDIO_GET_EXT_DEVICE_INFO,
            OpCode::SDIO_SET_EXT_DEVICE_PROP_VALUE,
            OpCode::SDIO_CONTROL_DEVICE,
            OpCode::SDIO_GET_ALL_EXT_DEVICE_PROP_INFO,
        ];
        let missing: Vec<String> = needed
            .iter()
            .filter(|op| !cam.device_info().supports_operation(**op))
            .map(|op| op.to_string())
            .collect();
        Ok(if missing.is_empty() {
            Outcome::Pass(format!("all {} present", needed.len()))
        } else {
            Outcome::Fail(format!("missing {}", missing.join(", ")))
        })
    });

    check(&mut results, "Property table", || {
        let p = cam.refresh_properties()?;
        Ok(match p.parse_failure() {
            Some(f) => Outcome::Fail(format!(
                "parsing stopped at byte {} ({:?}): {}; {} of {:?} descriptors read",
                f.offset,
                f.prop,
                f.reason,
                p.len(),
                p.declared_count()
            )),
            None if p.declared_count() != Some(p.len() as u64) => Outcome::Fail(format!(
                "{} descriptors read, header says {:?}",
                p.len(),
                p.declared_count()
            )),
            None => Outcome::Pass(format!("{} descriptors", p.len())),
        })
    });

    check(&mut results, "Required properties and controls", || {
        let props = [
            PropCode::SHOOTING_FILE_INFO,
            PropCode::FOCUS_INDICATION,
            PropCode::LIVE_VIEW_STATUS,
            PropCode::SHUTTER_SPEED,
            PropCode::F_NUMBER,
            PropCode::ISO_SENSITIVITY,
        ];
        let mut missing: Vec<String> = props
            .iter()
            .filter(|c| cam.properties().get(**c).is_none())
            .map(|c| c.to_string())
            .collect();
        missing.extend(
            [PropCode::S1_BUTTON, PropCode::S2_BUTTON]
                .iter()
                .filter(|c| !cam.has_control(**c))
                .map(|c| format!("control {c}")),
        );
        Ok(if missing.is_empty() {
            Outcome::Pass("all present".into())
        } else {
            Outcome::Fail(format!("missing {}", missing.join(", ")))
        })
    });

    check(&mut results, "Settings ready", || {
        cam.wait_settings_ready(Duration::from_secs(5))?;
        Ok(Outcome::Pass("no placeholder values".into()))
    });

    check(&mut results, "Live view", || {
        live_view(&mut cam, opts.frames)
    });
    recover_if_needed(&mut cam);

    check(&mut results, "Exposure step", || exposure_step(&mut cam));
    recover_if_needed(&mut cam);

    check(&mut results, "Property write", || property_write(&mut cam));
    recover_if_needed(&mut cam);

    if opts.capture {
        check(&mut results, "Capture and download", || {
            capture(&mut cam, opts.out.as_deref())
        });
        recover_if_needed(&mut cam);
    } else {
        results.push(Check {
            name: "Capture and download",
            outcome: Outcome::Skip("--no-capture".into()),
            took: Duration::ZERO,
        });
    }

    let header = Header {
        model: cam.device_info().model.clone(),
        firmware: cam.device_info().device_version.clone(),
        protocol: format!("{:?}", cam.protocol_version()),
        vendor_code: cam.vendor_code_version(),
        tier: format!("{:?}", cam.support_tier()),
        usb: format!("054c:{:04x}", dev.product_id()),
    };
    let _ = cam.close();
    let report = render(Some(&header), &results);
    finish(&report, report_path, &results)
}

fn recover_if_needed(cam: &mut Cam) {
    // A failed check may have left the pipe out of sync; make sure the next
    // one starts clean.
    if cam.refresh_properties().is_err() {
        let _ = cam.recover();
    }
}

fn live_view(cam: &mut Cam, frames: u32) -> Result<Outcome, BoxErr> {
    match cam.wait_live_view_ready(Duration::from_secs(3)) {
        Ok(()) => {}
        Err(Error::LiveViewUnavailable { .. }) => {
            return Ok(match cam.live_view_status() {
                Some(LiveViewStatus::NotSupported) => {
                    Outcome::Skip("the camera doesn't support live view".into())
                }
                other => Outcome::Fail(format!("Live View Status is {other:?}")),
            });
        }
        Err(e) => return Err(e.into()),
    }
    let t0 = Instant::now();
    let mut bytes = 0usize;
    for i in 0..frames {
        let f = cam.live_view_frame()?;
        if !f.jpeg.starts_with(&[0xFF, 0xD8]) {
            return Ok(Outcome::Fail(format!("frame {i} isn't a JPEG")));
        }
        bytes += f.jpeg.len();
    }
    let s = t0.elapsed().as_secs_f64();
    Ok(Outcome::Pass(format!(
        "{frames} frames, {:.1} fps, ~{} KB each",
        f64::from(frames) / s,
        bytes / frames as usize / 1024
    )))
}

/// Move one exposure setting one notch and back. Uses the first of ISO,
/// exposure compensation, shutter speed and aperture that the camera lets
/// the user change in the current mode. On v2 the move is a step of the
/// notch control; on v3 (which has no exposure stepping) a direct write of
/// the neighbouring settable value.
fn exposure_step(cam: &mut Cam) -> Result<Outcome, BoxErr> {
    cam.refresh_properties()?;
    let candidates = [
        PropCode::ISO_SENSITIVITY,
        PropCode::EXPOSURE_BIAS_COMPENSATION,
        PropCode::SHUTTER_SPEED,
        PropCode::F_NUMBER,
    ];
    let Some((code, original)) = candidates.iter().find_map(|&c| {
        let d = cam.properties().get(c)?;
        let v = d.current_i128()?;
        (d.enabled() == Enabled::True && exposure_order(c, v).is_some()).then_some((c, v))
    }) else {
        return Ok(Outcome::Skip(
            "no exposure setting is adjustable in the current mode".into(),
        ));
    };
    let t0 = Instant::now();
    let mut moved = Err(Error::SetNotApplied {
        prop: code,
        current: original.to_string(),
    });
    if cam.protocol_version().is_v3() {
        let form = cam.properties().get(code).map(|d| d.form.clone());
        let Some(target) = form.and_then(|f| neighbour(code, original, &f)) else {
            return Ok(Outcome::Skip(format!(
                "{code}: no other settable value to move to"
            )));
        };
        moved = cam.set_exposure(code, target).map(|()| target);
    } else {
        // A stale focus lock from an earlier shot makes the camera ignore
        // steps (set_exposure clears it itself; step doesn't).
        cam.release_focus_lock()?;
        // One step (the other way if the camera is at the end of its
        // range), then back with set_exposure. A step, not a jump to the
        // next list value: lists can hold values the camera never steps to.
        step_once(cam, code, original, &mut moved)?;
    }
    let stepped = t0.elapsed();
    let moved = match moved {
        Ok(v) => v,
        Err(e) => return Ok(Outcome::Fail(format!("{code}: {e}"))),
    };
    if let Err(e) = cam.set_exposure(code, original) {
        return Ok(Outcome::Fail(format!(
            "{code}: moved to {moved} but couldn't put {original} back: {e}"
        )));
    }
    let show = |v: i128| crate::meaning(code, &PtpValue::I128(v)).unwrap_or_else(|| v.to_string());
    Ok(Outcome::Pass(format!(
        "{}: {} -> {} in {:.1} s, and back",
        sony_camera_ptp::sony::names::property_name(code.0).unwrap_or("?"),
        show(original),
        show(moved),
        stepped.as_secs_f64()
    )))
}

/// v2: step `code` once (the other way if the first step has no effect) and
/// wait for the value to change.
fn step_once(
    cam: &mut Cam,
    code: PropCode,
    original: i128,
    moved: &mut Result<i128, Error>,
) -> Result<(), BoxErr> {
    for dir in [1, -1] {
        cam.step(code, dir)?;
        let end = Instant::now() + Duration::from_secs(2);
        while Instant::now() < end {
            std::thread::sleep(Duration::from_millis(100));
            if let Some(v) = cam
                .refresh_properties()?
                .current(code)
                .filter(|v| *v != original)
            {
                *moved = Ok(v);
                break;
            }
        }
        if moved.is_ok() {
            break;
        }
    }
    Ok(())
}

/// The settable value next to `original` in exposure order: the next one up,
/// or the next one down if `original` is at the top. For an enum, values
/// with no place in the order (e.g. shutter speed "--") are ignored.
fn neighbour(code: PropCode, original: i128, form: &PropertyForm) -> Option<i128> {
    match form {
        PropertyForm::Enum { settable, .. } => {
            let here = exposure_order(code, original)?;
            let mut up: Option<(f64, i128)> = None;
            let mut down: Option<(f64, i128)> = None;
            for v in settable.iter().filter_map(PtpValue::as_i128) {
                let Some(pos) = exposure_order(code, v) else {
                    continue;
                };
                if pos > here && up.is_none_or(|(p, _)| pos < p) {
                    up = Some((pos, v));
                } else if pos < here && down.is_none_or(|(p, _)| pos > p) {
                    down = Some((pos, v));
                }
            }
            up.or(down).map(|(_, v)| v)
        }
        PropertyForm::Range { min, max, step } => {
            let (min, max, step) = (min.as_i128()?, max.as_i128()?, step.as_i128()?);
            if step <= 0 {
                return None;
            }
            [original + step, original - step]
                .into_iter()
                .find(|v| (min..=max).contains(v) && exposure_order(code, *v).is_some())
        }
        _ => None,
    }
}

/// Change the drive mode to another value it offers, then put it back.
fn property_write(cam: &mut Cam) -> Result<Outcome, BoxErr> {
    cam.refresh_properties()?;
    let code = PropCode::STILL_CAPTURE_MODE;
    let Some(d) = cam.properties().get(code) else {
        return Ok(Outcome::Skip(
            "the camera has no drive-mode property".into(),
        ));
    };
    if d.enabled() != Enabled::True {
        return Ok(Outcome::Skip(format!(
            "drive mode isn't adjustable now ({:?})",
            d.enabled()
        )));
    }
    let Some(original) = d.current_i128() else {
        return Ok(Outcome::Skip("drive mode has no integer value".into()));
    };
    let other = match &d.form {
        PropertyForm::Enum { settable, .. } => settable
            .iter()
            .filter_map(PtpValue::as_i128)
            .find(|v| *v != original),
        _ => None,
    };
    let Some(other) = other else {
        return Ok(Outcome::Skip("drive mode offers only one value".into()));
    };
    cam.set_property_and_wait(code, other, Duration::from_secs(3))?;
    if let Err(e) = cam.set_property_and_wait(code, original, Duration::from_secs(3)) {
        return Ok(Outcome::Fail(format!(
            "drive mode changed to 0x{other:X} but couldn't put 0x{original:X} back: {e}"
        )));
    }
    Ok(Outcome::Pass(format!(
        "drive mode 0x{original:X} -> 0x{other:X} -> 0x{original:X}"
    )))
}

fn capture(cam: &mut Cam, out: Option<&Path>) -> Result<Outcome, BoxErr> {
    let t0 = Instant::now();
    let files = match cam.capture(&CaptureOptions::default()) {
        Ok(f) => f,
        // Not a protocol problem: the scene, the lens or the light.
        Err(Error::NoFocus) => {
            return Ok(Outcome::Skip(
                "the camera couldn't focus, so it took no picture; point it at something with detail (or switch to MF) and run again".into(),
            ));
        }
        Err(e) => return Err(e.into()),
    };
    let took = t0.elapsed();
    let mine: Vec<_> = files.iter().filter(|f| !f.taken_before_capture).collect();
    if mine.is_empty() {
        return Ok(Outcome::Fail("no file came back".into()));
    }
    let mut kinds = Vec::new();
    for f in &mine {
        if f.data.len() as u64 != u64::from(f.info.object_compressed_size) {
            return Ok(Outcome::Fail(format!("{} is truncated", f.info.filename)));
        }
        let kind = if f.data.starts_with(&[0xFF, 0xD8]) {
            "JPEG"
        } else if f.data.starts_with(b"II*\0") || f.data.starts_with(b"MM\0*") {
            "RAW"
        } else if f.data.get(4..8) == Some(b"ftyp") {
            "HEIF"
        } else {
            return Ok(Outcome::Fail(format!(
                "{} isn't a JPEG, RAW or HEIF file",
                f.info.filename
            )));
        };
        kinds.push(format!("{kind} {:.1} MB", f.data.len() as f64 / 1e6));
        if let Some(dir) = out {
            std::fs::create_dir_all(dir)?;
            let name = Path::new(&f.info.filename)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "shot.bin".into());
            std::fs::write(dir.join(name), &f.data)?;
        }
    }
    if cam.shooting_file_info() != Some(ShootingFileInfo::None) {
        return Ok(Outcome::Fail(
            "files were downloaded but the camera still reports shots waiting".into(),
        ));
    }
    let earlier = files.len() - mine.len();
    Ok(Outcome::Pass(format!(
        "{} in {:.1} s{}",
        kinds.join(" + "),
        took.as_secs_f64(),
        if earlier > 0 {
            format!(" ({earlier} older file(s) downloaded first)")
        } else {
            String::new()
        }
    )))
}

struct Header {
    model: String,
    firmware: String,
    protocol: String,
    vendor_code: Option<u32>,
    tier: String,
    usb: String,
}

fn render(h: Option<&Header>, results: &[Check]) -> String {
    let mut r = String::new();
    let _ = writeln!(r, "# sony-camera-ptp validation report\n");
    match h {
        Some(h) => {
            let _ = writeln!(r, "- Camera: {}", h.model);
            let _ = writeln!(r, "- Firmware (as reported over USB): {}", h.firmware);
            let _ = writeln!(
                r,
                "- Protocol: {}{}",
                h.protocol,
                h.vendor_code
                    .map(|v| format!(" (vendor code version {}.{:02})", v / 100, v % 100))
                    .unwrap_or_default()
            );
            let _ = writeln!(r, "- USB ID: {}", h.usb);
            let _ = writeln!(r, "- Support tier: {}", h.tier);
        }
        None => {
            let _ = writeln!(r, "- Camera: (couldn't connect)");
        }
    }
    let _ = writeln!(
        r,
        "- Library: sony-camera-ptp {}, {} {}\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    let _ = writeln!(r, "| Check | Result | Details | Time |");
    let _ = writeln!(r, "|---|---|---|---|");
    for c in results {
        let (result, detail) = match &c.outcome {
            Outcome::Pass(d) => ("pass", d),
            Outcome::Fail(d) => ("**FAIL**", d),
            Outcome::Skip(d) => ("skip", d),
        };
        let _ = writeln!(
            r,
            "| {} | {result} | {} | {:.1} s |",
            c.name,
            table_cell(detail),
            c.took.as_secs_f64()
        );
    }
    let failed: Vec<&str> = results
        .iter()
        .filter(|c| matches!(c.outcome, Outcome::Fail(_)))
        .map(|c| c.name)
        .collect();
    let skipped = results
        .iter()
        .filter(|c| matches!(c.outcome, Outcome::Skip(_)))
        .count();
    let passed = results.len() - failed.len() - skipped;
    let _ = writeln!(
        r,
        "\n{passed} passed, {} failed, {skipped} skipped.",
        failed.len()
    );
    if !failed.is_empty() {
        let _ = writeln!(r, "\nFailed: {}.", failed.join(", "));
    }
    r
}

/// Make `s` safe inside one Markdown table cell: escape `|` and fold line
/// breaks (a multi-line error would split the row).
fn table_cell(s: &str) -> String {
    s.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("; ")
        .replace('|', "\\|")
}

fn finish(report: &str, path: Option<&Path>, results: &[Check]) -> Result<(), BoxErr> {
    println!("\n{report}");
    if let Some(p) = path {
        std::fs::write(p, report)?;
        eprintln!("report written to {}", p.display());
    }
    if results
        .iter()
        .any(|c| matches!(c.outcome, Outcome::Fail(_)))
    {
        Err("some checks failed (see the report above)".into())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_cell_folds_lines_and_escapes_pipes() {
        assert_eq!(
            table_cell("several cameras:\n  1-2 a|b\r\n  1-3\n"),
            "several cameras:; 1-2 a\\|b; 1-3"
        );
    }

    fn list(vals: &[i128]) -> PropertyForm {
        let v: Vec<PtpValue> = vals.iter().map(|&x| PtpValue::U16(x as u16)).collect();
        PropertyForm::Enum {
            settable: v.clone(),
            readable: v,
        }
    }

    #[test]
    fn neighbour_picks_adjacent_settable_value() {
        let iso = PropCode::ISO_SENSITIVITY;
        // Unordered list: the neighbour is by exposure order, not position.
        let form = list(&[800, 100, 400, 200]);
        assert_eq!(neighbour(iso, 200, &form), Some(400));
        // At the top: go down.
        assert_eq!(neighbour(iso, 800, &form), Some(400));
        // Nothing else settable.
        assert_eq!(neighbour(iso, 200, &list(&[200])), None);
    }

    #[test]
    fn neighbour_in_range() {
        let ev = PropCode::EXPOSURE_BIAS_COMPENSATION;
        let range = |min: i16, max: i16, step: i16| PropertyForm::Range {
            min: PtpValue::I16(min),
            max: PtpValue::I16(max),
            step: PtpValue::I16(step),
        };
        assert_eq!(neighbour(ev, 0, &range(-3000, 3000, 300)), Some(300));
        assert_eq!(neighbour(ev, 3000, &range(-3000, 3000, 300)), Some(2700));
        assert_eq!(neighbour(ev, 0, &range(-3000, 3000, 0)), None);
    }
}
