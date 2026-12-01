//! `sony-camera-ptp`: a thin command-line tool over the sony-camera-ptp
//! library, for controlling a camera, recording traces and testing.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand, ValueEnum};

mod validate;

use sony_camera_ptp::codes::PropCode;
use sony_camera_ptp::ptp::PtpValue;
use sony_camera_ptp::sony::names::{control_name, event_name, property_name};
use sony_camera_ptp::sony::values::{
    FNumber, FocusIndication, Iso, LiveViewStatus, SaveDestination, ShootingFileInfo, ShutterSpeed,
    ev_from_raw,
};
use sony_camera_ptp::sony::{
    ButtonState, CapturedObject, PropertyDesc, PropertyForm, PropertySnapshot,
    SONY_VENDOR_EXTENSION_ID, read_device_info,
};
use sony_camera_ptp::transport::record::{RecordOptions, RecordingTransport};
use sony_camera_ptp::transport::usb::{
    CameraDevice, UsbMode, UsbOptions, UsbTransport, list_cameras,
};
use sony_camera_ptp::transport::{PtpTransport, TransactionOptions};
use sony_camera_ptp::{CaptureOptions, ConnectOptions, Error, ProtocolRequest, SonyCamera};

type BoxErr = Box<dyn std::error::Error>;
type Cam = SonyCamera<Box<dyn PtpTransport>>;

#[derive(Parser)]
#[command(
    name = "sony-camera-ptp",
    version,
    about = "Control Sony cameras over USB (PC Remote mode)"
)]
struct Cli {
    /// Select a camera by USB serial number or BUS:ADDRESS.
    #[arg(long, global = true, help_heading = "Global options")]
    device: Option<String>,
    /// Protocol version to ask for.
    #[arg(
        long,
        global = true,
        help_heading = "Global options",
        value_enum,
        default_value_t = Protocol::Auto
    )]
    protocol: Protocol,
    /// Record every PTP operation to this JSONL trace file.
    #[arg(long, global = true, help_heading = "Global options")]
    trace: Option<PathBuf>,
    /// Record every USB transfer to this JSONL file (raw bytes, never redacted).
    #[arg(long, global = true, help_heading = "Global options")]
    trace_wire: Option<PathBuf>,
    /// Redact identifying data (serial numbers) and leave image data out of traces.
    #[arg(long, global = true, help_heading = "Global options")]
    redact: bool,
    /// More logging (-v debug, -vv trace).
    #[arg(
        short,
        long,
        global = true,
        help_heading = "Global options",
        action = clap::ArgAction::Count
    )]
    verbose: u8,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Clone, Copy, ValueEnum)]
enum Protocol {
    /// Ask for v3; v2-only cameras answer v2.
    Auto,
    /// Ask for v2 (for cameras that speak both).
    V2,
}

#[derive(Subcommand)]
enum Cmd {
    /// List Sony USB devices (nothing is opened unless --probe).
    Discover {
        /// Open each Still Image device and read DeviceInfo to tell PC Remote from MTP.
        #[arg(long)]
        probe: bool,
    },
    /// Connect and print device and protocol information.
    Info,
    /// Print every property and control descriptor.
    Props,
    /// Print one property.
    Get {
        /// Property code, hex (e.g. d215 or 0xD215).
        code: String,
    },
    /// Write a property and wait for it to take.
    Set {
        /// Property code, hex.
        code: String,
        /// Value (decimal or 0x hex).
        #[arg(allow_hyphen_values = true)]
        value: String,
        /// Skip the allowed-values check and don't wait.
        #[arg(long)]
        raw: bool,
        /// For exposure settings: step to the value (v2) or write it (v3).
        #[arg(long, conflicts_with = "raw")]
        exposure: bool,
    },
    /// Send SDIO_SetExtDevicePropValue with a value of an explicit width,
    /// for properties not in the snapshot (experiments).
    RawSet {
        /// Property code, hex.
        code: String,
        /// Value (decimal or 0x hex; negative values are two's complement).
        #[arg(allow_hyphen_values = true)]
        value: String,
        /// Width in bytes: 1, 2 or 4.
        #[arg(long, default_value_t = 1)]
        width: u8,
    },
    /// Step a notch control (v2 exposure settings, Near/Far, ...).
    Step {
        /// Control code, hex.
        code: String,
        /// Signed number of steps.
        #[arg(allow_hyphen_values = true)]
        steps: i16,
        /// Send the step this many times (at least 1).
        #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..))]
        repeat: u32,
        /// Pause between repeated steps (ms).
        #[arg(long, default_value_t = 0)]
        interval_ms: u64,
    },
    /// Press and release a button control (or only press/release it).
    Button {
        /// Control code, hex.
        code: String,
        /// Only press, or only release.
        #[arg(long, value_enum)]
        only: Option<Only>,
    },
    /// Report events and property changes until Enter or --seconds.
    Watch {
        /// Stop after this many seconds.
        #[arg(long)]
        seconds: Option<u64>,
        /// Re-read all properties this often even without an event (ms; 0 = only on events).
        #[arg(long, default_value_t = 1000)]
        poll_ms: u64,
    },
    /// Press the shutter (S1, S2, release) without waiting or downloading.
    Trigger {
        /// Use the one-shot release control instead (single drive only;
        /// unreliable on v2 bodies).
        #[arg(long)]
        one_shot: bool,
    },
    /// Take a still and download what it produced.
    Capture {
        /// Directory for the files.
        #[arg(long)]
        out: PathBuf,
        /// Give up if no shot is ready after this many seconds (default: from the shutter speed).
        #[arg(long)]
        timeout: Option<u64>,
        /// Fail instead of first downloading shots already waiting.
        #[arg(long)]
        no_pre_drain: bool,
        /// Bulb exposure of this many seconds (set the shutter speed to BULB first).
        #[arg(long)]
        bulb: Option<f64>,
        /// Hold the shutter this long (ms): a burst in continuous drive mode.
        #[arg(long, default_value_t = 0, conflicts_with = "bulb")]
        hold_ms: u64,
    },
    /// Download every shot waiting in camera memory.
    Drain {
        /// Directory for the files.
        #[arg(long)]
        out: PathBuf,
    },
    /// Run a suite of checks against a connected camera and print a report
    /// (model, firmware and what failed; no serial number). Takes one
    /// picture unless --no-capture; settings it changes are put back.
    Validate {
        /// Don't take a picture.
        #[arg(long)]
        no_capture: bool,
        /// Live-view frames to read.
        #[arg(long, default_value_t = 15, value_parser = clap::value_parser!(u32).range(1..))]
        frames: u32,
        /// Save the test picture here (it is discarded otherwise).
        #[arg(long, conflicts_with = "no_capture")]
        out: Option<PathBuf>,
        /// Also write the report to this file.
        #[arg(long)]
        report: Option<PathBuf>,
    },
    /// Stream live view as MJPEG, or save frames as JPEG files.
    #[command(long_about = LIVE_VIEW_ABOUT, after_long_help = LIVE_VIEW_EXAMPLES)]
    LiveView {
        /// Save frames as numbered JPEG files (lv00000000.jpg, ...) in this
        /// directory instead of streaming to stdout.
        #[arg(long, value_name = "DIR")]
        out: Option<PathBuf>,
        /// Stop after this many frames (default: run until stopped).
        #[arg(long, value_name = "N", value_parser = parse_frames)]
        frames: Option<u64>,
        /// Request at most this many frames per second, e.g. 1, or 0.2 for
        /// one every 5 seconds (default: as fast as the camera delivers, up
        /// to 30).
        #[arg(long, value_name = "RATE", value_parser = parse_fps)]
        fps: Option<f64>,
    },
}

const LIVE_VIEW_ABOUT: &str = "\
Stream live view as MJPEG, or save frames as JPEG files

By default, writes the camera's live view to stdout as a raw MJPEG stream (JPEG \
frames back to back) until stopped, for a player or encoder to read. Pass --out \
to save numbered JPEG files instead. Refuses to write a stream to a terminal.

The camera delivers up to about 30 frames per second at preview resolution. A \
raw MJPEG stream has no timestamps, so tell the reader to timestamp frames as \
they arrive (ffmpeg: -use_wallclock_as_timestamps 1) or give it the rate (VLC: \
--mjpeg-fps).";

const LIVE_VIEW_EXAMPLES: &str = "\
Examples:
  # Preview in a window
  sony-camera-ptp live-view | ffplay -f mjpeg -use_wallclock_as_timestamps 1 -fflags nobuffer -

  # Save 30 frames
  sony-camera-ptp live-view --out frames/ --frames 30

  # One frame every 5 seconds for an hour (timelapse)
  sony-camera-ptp live-view --out timelapse/ --fps 0.2 --frames 720";

/// `--frames`: at least 1.
fn parse_frames(s: &str) -> Result<u64, String> {
    match s.parse::<u64>() {
        Ok(n) if n >= 1 => Ok(n),
        _ => Err("must be a whole number, at least 1".into()),
    }
}

/// Slowest `--fps`: one frame a day.
const MIN_FPS: f64 = 1.0 / 86_400.0;

/// `--fps`: at least one frame a day, at most 30 (the camera's limit).
fn parse_fps(s: &str) -> Result<f64, String> {
    let v: f64 = s.parse().map_err(|_| format!("`{s}` isn't a number"))?;
    if (MIN_FPS..=30.0).contains(&v) {
        Ok(v)
    } else {
        Err(format!(
            "must be at least {MIN_FPS:.7} (one frame a day) and at most 30"
        ))
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum Only {
    Down,
    Up,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let level = match cli.verbose {
        0 => "sony_camera_ptp=info",
        1 => "sony_camera_ptp=debug",
        _ => "sony_camera_ptp=trace",
    };
    let filter =
        tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| level.into());
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();
    match run(&cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: &Cli) -> Result<(), BoxErr> {
    if let Cmd::Discover { probe } = cli.cmd {
        return discover(cli, probe);
    }
    if let Cmd::Validate {
        no_capture,
        frames,
        out,
        report,
    } = &cli.cmd
    {
        let opts = validate::Options {
            capture: !no_capture,
            frames: *frames,
            out: out.clone(),
        };
        return validate::run(cli, &opts, report.as_deref());
    }
    if let Cmd::LiveView { out: None, .. } = cli.cmd {
        use std::io::IsTerminal;
        if std::io::stdout().is_terminal() {
            return Err(
                "live-view streams MJPEG to stdout, which is a terminal; pipe it into a \
                 player (e.g. `| ffplay -f mjpeg -use_wallclock_as_timestamps 1 -`) or pass \
                 --out DIR to save frames"
                    .into(),
            );
        }
    }
    let (mut cam, _) = connect(cli)?;
    match &cli.cmd {
        Cmd::Discover { .. } | Cmd::Validate { .. } => unreachable!(),
        Cmd::Info => print_info(&cam, cli.redact),
        Cmd::Props => print_props(cam.properties(), &cam),
        Cmd::Get { code } => {
            let code = parse_code(code)?;
            let d = cam.properties().require(code)?;
            print_desc(d, &cam);
        }
        Cmd::Set {
            code,
            value,
            raw,
            exposure,
        } => {
            let code = parse_code(code)?;
            let value = parse_int(value)?;
            if *exposure {
                let t0 = Instant::now();
                cam.set_exposure(code, value)?;
                eprintln!("took {:.2}s", t0.elapsed().as_secs_f64());
                print_desc(cam.properties().require(code)?, &cam);
            } else if *raw {
                let r = cam.set_property_raw(code, value)?;
                println!("response: {}", r.code());
            } else {
                cam.set_property_and_wait(code, value, Duration::from_secs(3))?;
                print_desc(cam.properties().require(code)?, &cam);
            }
        }
        Cmd::RawSet { code, value, width } => {
            let code = parse_code(code)?;
            if ![1, 2, 4].contains(width) {
                return Err("--width must be 1, 2 or 4".into());
            }
            let v = parse_int(value)?;
            let bits = u32::from(*width) * 8;
            if v < -(1i128 << (bits - 1)) || v >= 1i128 << bits {
                return Err(format!("{v} doesn't fit in {width} byte(s)").into());
            }
            let bytes = (v as i64).to_le_bytes()[..usize::from(*width)].to_vec();
            let r = cam.raw_transaction(
                &sony_camera_ptp::transport::Command::new(
                    sony_camera_ptp::codes::OpCode::SDIO_SET_EXT_DEVICE_PROP_VALUE,
                )
                .with_params(&[u32::from(code.0)])?,
                sony_camera_ptp::transport::DataPhase::Out(&bytes),
            )?;
            println!("response: {}", r.code());
        }
        Cmd::Step {
            code,
            steps,
            repeat,
            interval_ms,
        } => {
            let code = parse_code(code)?;
            let before = cam.properties().current(code);
            for i in 0..*repeat {
                if i > 0 {
                    std::thread::sleep(Duration::from_millis(*interval_ms));
                }
                cam.step(code, *steps)?;
            }
            // The new value shows after a fraction of a second.
            let end = Instant::now() + Duration::from_secs(2);
            let mut after = before;
            while after == before && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(100));
                after = cam.refresh_properties()?.current(code);
            }
            println!("{code}: {before:?} -> {after:?}");
        }
        Cmd::Button { code, only } => {
            let code = parse_code(code)?;
            match only {
                Some(Only::Down) => cam.button(code, ButtonState::Down)?,
                Some(Only::Up) => cam.button(code, ButtonState::Up)?,
                None => {
                    cam.button(code, ButtonState::Down)?;
                    cam.button(code, ButtonState::Up)?;
                }
            }
        }
        Cmd::Watch { seconds, poll_ms } => watch(&mut cam, *seconds, *poll_ms)?,
        Cmd::Trigger { one_shot } => {
            if *one_shot {
                cam.request_one_shot()?;
            } else {
                cam.trigger()?;
            }
            // Closing the session before the shot starts can cancel it.
            let t0 = Instant::now();
            if cam.wait_for_shot_start(Duration::from_secs(10))? {
                println!(
                    "shot started after {:.2}s; `drain` downloads it",
                    t0.elapsed().as_secs_f64()
                );
            } else {
                println!("no shot started within 10s");
            }
        }
        Cmd::Capture {
            out,
            timeout,
            no_pre_drain,
            bulb,
            hold_ms,
        } => {
            let opts = CaptureOptions::default()
                .with_timeout(timeout.map(Duration::from_secs))
                .with_pre_drain(!no_pre_drain)
                .with_hold(Duration::from_millis(*hold_ms));
            let t0 = Instant::now();
            let files = match bulb {
                Some(s) => cam.capture_bulb(
                    Duration::try_from_secs_f64(*s)
                        .map_err(|_| "--bulb needs a non-negative number of seconds")?,
                    &opts,
                )?,
                None => cam.capture(&opts)?,
            };
            save(out, &files)?;
            eprintln!(
                "{} file(s) in {:.2}s",
                files.len(),
                t0.elapsed().as_secs_f64()
            );
        }
        Cmd::Drain { out } => {
            let files = cam.drain(&CaptureOptions::default())?;
            save(out, &files)?;
            eprintln!("{} file(s)", files.len());
        }
        Cmd::LiveView { out, frames, fps } => {
            live_view(&mut cam, out.as_deref(), *frames, *fps)?;
        }
    }
    cam.close()?;
    Ok(())
}

fn parse_code(s: &str) -> Result<PropCode, BoxErr> {
    let h = s.trim_start_matches("0x").trim_start_matches("0X");
    Ok(PropCode(u16::from_str_radix(h, 16)?))
}

fn parse_int(s: &str) -> Result<i128, BoxErr> {
    Ok(
        match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
            Some(h) => i128::from_str_radix(h, 16)?,
            None => s.parse()?,
        },
    )
}

fn redact_str(s: &str, redact: bool) -> String {
    if redact {
        "X".repeat(s.chars().count())
    } else {
        s.to_string()
    }
}

fn matches_selector(d: &CameraDevice, sel: &Option<String>) -> bool {
    match sel {
        None => true,
        Some(s) => {
            d.serial_number() == Some(s.as_str()) || format!("{}:{}", d.bus_id(), d.address()) == *s
        }
    }
}

fn discover(cli: &Cli, probe: bool) -> Result<(), BoxErr> {
    let devs = list_cameras()?;
    if devs.is_empty() {
        println!("no Sony USB devices found");
    }
    for d in devs.iter().filter(|d| matches_selector(d, &cli.device)) {
        let mut mode = d.mode();
        let mut detail = String::new();
        if probe && mode == UsbMode::StillImage {
            let r = UsbTransport::open(d, UsbOptions::default())
                .and_then(|mut t| read_device_info(&mut t, &TransactionOptions::default()));
            match r {
                Ok(di) => {
                    mode = if di.vendor_extension_id == SONY_VENDOR_EXTENSION_ID {
                        UsbMode::PcRemote
                    } else {
                        UsbMode::Mtp
                    };
                    detail = format!(" model={} version={}", di.model, di.device_version);
                }
                Err(e) => detail = format!(" probe failed: {e}"),
            }
        }
        println!(
            "{}:{}  054c:{:04x}  {:<11} {}{}{}",
            d.bus_id(),
            d.address(),
            d.product_id(),
            format!("{mode:?}"),
            d.label().or(d.product_string()).unwrap_or("?"),
            d.serial_number()
                .map(|s| format!(" serial={}", redact_str(s, cli.redact)))
                .unwrap_or_default(),
            detail
        );
        if let Some(h) = mode.hint() {
            println!("    hint: {h}");
        }
    }
    Ok(())
}

fn open_writer(p: &Path) -> Result<Box<dyn Write + Send>, BoxErr> {
    Ok(Box::new(BufWriter::new(File::create(p)?)))
}

/// Failed frames in a row before `live-view` gives up.
const LIVE_VIEW_MAX_FAILURES: u32 = 3;

/// `live-view`: stream frames to stdout, or save them to `out`, until
/// `frames` are done, the reader closes the pipe, or the camera goes away.
/// Other errors are recovered from, up to a few in a row.
fn live_view(
    cam: &mut Cam,
    out: Option<&Path>,
    frames: Option<u64>,
    fps: Option<f64>,
) -> Result<(), BoxErr> {
    if let Some(dir) = out {
        std::fs::create_dir_all(dir)?;
    } else {
        eprintln!("streaming live view to stdout (Ctrl+C to stop)");
    }
    let interval = fps.map(|r| Duration::from_secs_f64(1.0 / r));
    let mut stdout = out.is_none().then(|| std::io::stdout().lock());
    let t0 = Instant::now();
    let mut count: u64 = 0;
    let mut failures = 0;
    let mut next_due = Instant::now();
    let result = loop {
        if frames.is_some_and(|n| count >= n) {
            break Ok(());
        }
        if let Some(iv) = interval {
            let now = Instant::now();
            // Retry a failed frame at once rather than a whole interval later.
            if failures == 0 && next_due > now {
                std::thread::sleep(next_due - now);
            }
            // Pace from each request's start; after a slow frame or a retry,
            // don't burst to catch up.
            next_due = if failures == 0 {
                next_due.max(now)
            } else {
                now
            } + iv;
        }
        let f = match cam.live_view_frame() {
            Ok(f) => f,
            // Permanent, or already waited for in `live_view_frame`.
            Err(e @ (Error::Disconnected | Error::LiveViewUnavailable { .. })) => {
                break Err(e.into());
            }
            Err(e) => {
                failures += 1;
                if failures >= LIVE_VIEW_MAX_FAILURES {
                    break Err(e.into());
                }
                eprintln!("warning: {e}; retrying");
                if e.needs_recovery() {
                    if let Err(e) = cam.recover() {
                        break Err(e.into());
                    }
                }
                continue;
            }
        };
        // An empty image has nothing to save or stream: retry like a failure.
        if f.jpeg.is_empty() {
            failures += 1;
            if failures >= LIVE_VIEW_MAX_FAILURES {
                break Err("the camera sent empty live-view frames".into());
            }
            eprintln!("warning: empty live-view frame; retrying");
            continue;
        }
        failures = 0;
        match out {
            Some(dir) => {
                // Eight digits keep names in order for 38 days at 30 fps.
                let p = dir.join(format!("lv{count:08}.jpg"));
                if let Err(e) = std::fs::write(&p, &f.jpeg) {
                    break Err(format!("can't write {}: {e}", p.display()).into());
                }
                eprintln!("{} ({} bytes)", p.display(), f.jpeg.len());
            }
            None => {
                let stdout = stdout.as_mut().expect("stdout is locked when streaming");
                let w = stdout.write_all(&f.jpeg).and_then(|()| stdout.flush());
                match w {
                    Ok(()) => {}
                    // The reader is gone (player closed): a normal end.
                    Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => break Ok(()),
                    Err(e) => break Err(e.into()),
                }
            }
        }
        count += 1;
    };
    let s = t0.elapsed().as_secs_f64();
    if count > 0 {
        eprintln!("{count} frame(s) in {s:.2}s ({:.1} fps)", count as f64 / s);
    }
    result
}

fn connect(cli: &Cli) -> Result<(Cam, CameraDevice), BoxErr> {
    if cli.redact && cli.trace_wire.is_some() {
        eprintln!("warning: --redact doesn't apply to --trace-wire; don't share the wire trace.");
    }
    let dev = select_device(cli)?;
    let mut usb = UsbTransport::open(&dev, UsbOptions::default())?;
    if let Some(p) = &cli.trace_wire {
        usb.set_wire_trace(Some(open_writer(p)?));
    }
    let transport: Box<dyn PtpTransport> = match &cli.trace {
        Some(p) => Box::new(RecordingTransport::new(
            usb,
            open_writer(p)?,
            RecordOptions::default().with_redact(cli.redact),
        )),
        None => Box::new(usb),
    };
    let protocol = match cli.protocol {
        Protocol::Auto => ProtocolRequest::PreferV3,
        Protocol::V2 => ProtocolRequest::V2,
    };
    let cam = SonyCamera::connect(transport, ConnectOptions::default().with_protocol(protocol))?;
    Ok((cam, dev))
}

/// The camera to use: the one `--device` names, the only one connected, or
/// (with several and a terminal) the one the user picks.
fn select_device(cli: &Cli) -> Result<CameraDevice, BoxErr> {
    let devs: Vec<CameraDevice> = list_cameras()?
        .into_iter()
        .filter(|d| matches_selector(d, &cli.device))
        .collect();
    let usable: Vec<&CameraDevice> = devs
        .iter()
        .filter(|d| d.mode() == UsbMode::StillImage)
        .collect();
    let describe = |d: &CameraDevice| {
        format!(
            "{} (USB {}:{}, 054c:{:04x})",
            d.label().or(d.product_string()).unwrap_or("Sony camera"),
            d.bus_id(),
            d.address(),
            d.product_id()
        )
    };
    match usable.as_slice() {
        [] => match devs.first() {
            // Only cameras in another USB mode: let open() explain.
            Some(d) => Ok(d.clone()),
            None => Err(Error::NotFound.into()),
        },
        [one] => Ok((*one).clone()),
        many => {
            use std::io::IsTerminal;
            if !std::io::stdin().is_terminal() {
                let list: Vec<String> = many.iter().map(|d| format!("  {}", describe(d))).collect();
                return Err(format!(
                    "{} cameras are connected; choose one with --device BUS:ADDRESS:\n{}",
                    many.len(),
                    list.join("\n")
                )
                .into());
            }
            eprintln!("{} cameras are connected:", many.len());
            for (i, d) in many.iter().enumerate() {
                eprintln!("  {}) {}", i + 1, describe(d));
            }
            loop {
                eprint!("Which one? [1-{}] ", many.len());
                let mut line = String::new();
                if std::io::stdin().read_line(&mut line)? == 0 {
                    return Err("no camera chosen".into());
                }
                match line.trim().parse::<usize>() {
                    Ok(n) if (1..=many.len()).contains(&n) => return Ok(many[n - 1].clone()),
                    _ => eprintln!("enter a number from 1 to {}", many.len()),
                }
            }
        }
    }
}

fn print_info(cam: &Cam, redact: bool) {
    let di = cam.device_info();
    let ext = cam.ext_device_info();
    let hex = |v: &[PropCode]| {
        v.iter()
            .map(|c| format!("{:04x}", c.0))
            .collect::<Vec<_>>()
            .join(" ")
    };
    println!("model:            {} ({:?})", di.model, cam.model());
    println!("manufacturer:     {}", di.manufacturer);
    println!("device version:   {}", di.device_version);
    println!(
        "serial:           {}",
        redact_str(&di.serial_number, redact)
    );
    println!("support tier:     {:?}", cam.support_tier());
    println!(
        "vendor extension: 0x{:08X} v{} {:?}",
        di.vendor_extension_id, di.vendor_extension_version, di.vendor_extension_desc
    );
    println!("protocol:         {:?}", cam.protocol_version());
    let ops: Vec<String> = di
        .operations_supported
        .iter()
        .map(|o| format!("{:04x}", o.0))
        .collect();
    println!("operations ({}): {}", ops.len(), ops.join(" "));
    println!(
        "properties ({}): {}",
        ext.properties.len(),
        hex(&ext.properties)
    );
    println!(
        "controls ({}):   {}",
        ext.controls.len(),
        hex(&ext.controls)
    );
    let s = cam.properties();
    println!(
        "snapshot:         {} descriptors (header says {:?}){}",
        s.len(),
        s.declared_count(),
        s.parse_failure()
            .map(|f| format!(", PARTIAL: {} at offset {}", f.reason, f.offset))
            .unwrap_or_default()
    );
}

fn name_of(code: PropCode, cam: &Cam) -> &'static str {
    if cam.has_control(code) {
        control_name(code.0).or_else(|| property_name(code.0))
    } else {
        property_name(code.0)
    }
    .unwrap_or("")
}

/// A human-readable rendering of the values this crate understands.
fn meaning(code: PropCode, v: &PtpValue) -> Option<String> {
    let i = v.as_i128()?;
    Some(match code {
        PropCode::SHUTTER_SPEED => ShutterSpeed::from_raw(i as u32).to_string(),
        PropCode::F_NUMBER => FNumber::from_raw(i as u16).to_string(),
        PropCode::ISO_SENSITIVITY => Iso::from_raw(i as u32).to_string(),
        PropCode::EXPOSURE_BIAS_COMPENSATION | PropCode::FLASH_COMPENSATION => {
            format!("{:+.1} EV", ev_from_raw(i as i16))
        }
        PropCode::SHOOTING_FILE_INFO => format!("{:?}", ShootingFileInfo::from_raw(i as u16)),
        PropCode::LIVE_VIEW_STATUS => format!("{:?}", LiveViewStatus::from_raw(i as u8)),
        PropCode::FOCUS_INDICATION => format!("{:?}", FocusIndication::from_raw(i as u8)),
        PropCode::STILL_IMAGE_SAVE_DESTINATION => {
            format!("{:?}", SaveDestination::from_raw(i as u16))
        }
        _ => return None,
    })
}

fn form_str(f: &PropertyForm) -> String {
    let list = |v: &[PtpValue]| {
        let s: Vec<String> = v.iter().take(12).map(|x| x.to_string()).collect();
        let more = v.len().saturating_sub(12);
        format!(
            "[{}]{}",
            s.join(", "),
            if more > 0 {
                format!(" +{more}")
            } else {
                String::new()
            }
        )
    };
    match f {
        PropertyForm::None => "-".into(),
        PropertyForm::Range { min, max, step } => format!("range {min}..{max} step {step}"),
        PropertyForm::Enum { settable, readable } if settable == readable => {
            format!("enum{}", list(settable))
        }
        PropertyForm::Enum { settable, readable } => {
            format!("set{} get{}", list(settable), list(readable))
        }
        _ => "?".into(),
    }
}

fn print_desc(d: &PropertyDesc, cam: &Cam) {
    let kind = match d.control_type() {
        Some(t) => format!("{t:?}"),
        None => (if d.settable() { "get/set" } else { "get" }).into(),
    };
    println!(
        "0x{:04X} {:<38} {:<4} {:<8} {:<11} {}{}  {}",
        d.code.0,
        name_of(d.code, cam),
        format!("{:?}", d.data_type),
        kind,
        format!("{:?}", d.enabled()),
        d.current,
        meaning(d.code, &d.current)
            .map(|m| format!(" = {m}"))
            .unwrap_or_default(),
        form_str(&d.form)
    );
}

fn print_props(s: &PropertySnapshot, cam: &Cam) {
    for d in s.iter() {
        print_desc(d, cam);
    }
    if let Some(f) = s.parse_failure() {
        println!(
            "PARTIAL: stopped at offset {} ({:?}): {}",
            f.offset, f.prop, f.reason
        );
    }
}

fn watch(cam: &mut Cam, seconds: Option<u64>, poll_ms: u64) -> Result<(), BoxErr> {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let stop = Arc::new(AtomicBool::new(false));
    if seconds.is_none() {
        let s = stop.clone();
        std::thread::spawn(move || {
            let mut line = String::new();
            let _ = std::io::stdin().read_line(&mut line);
            s.store(true, Ordering::Relaxed);
        });
        eprintln!("watching; press Enter to stop");
    }
    let start = Instant::now();
    let deadline = seconds.map(|s| start + Duration::from_secs(s));
    let poll = (poll_ms > 0).then(|| Duration::from_millis(poll_ms));
    let mut last_read = Instant::now();
    let mut prev = cam.properties().clone();
    let mut pending = false;
    while !stop.load(Ordering::Relaxed) && deadline.is_none_or(|d| Instant::now() < d) {
        let ev = cam.next_event(Duration::from_millis(100))?;
        let ts = start.elapsed().as_secs_f64();
        if let Some(e) = &ev {
            let params: Vec<String> = e.params().iter().map(|p| format!("0x{p:X}")).collect();
            println!(
                "{ts:8.3}s event 0x{:04X} {} [{}]",
                e.code().0,
                event_name(e.code().0).unwrap_or(""),
                params.join(", ")
            );
            pending = true;
        }
        if ev.is_none() && (pending || poll.is_some_and(|p| last_read.elapsed() >= p)) {
            let new = cam.refresh_properties()?.clone();
            last_read = Instant::now();
            pending = false;
            for d in new.iter() {
                let old = prev.get(d.code);
                if old.map(|o| (&o.current, o.is_enabled)) != Some((&d.current, d.is_enabled)) {
                    println!(
                        "{ts:8.3}s 0x{:04X} {}: {} -> {}{}",
                        d.code.0,
                        name_of(d.code, cam),
                        old.map_or("-".into(), |o| o.current.to_string()),
                        d.current,
                        meaning(d.code, &d.current)
                            .map(|m| format!(" ({m})"))
                            .unwrap_or_default()
                    );
                }
            }
            prev = new;
        }
    }
    Ok(())
}

fn save(dir: &Path, files: &[CapturedObject]) -> Result<(), BoxErr> {
    std::fs::create_dir_all(dir)?;
    for f in files {
        let name = Path::new(&f.info.filename)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "shot.bin".into());
        let p = dir.join(&name);
        std::fs::write(&p, &f.data)?;
        println!(
            "{} ({} bytes){}",
            p.display(),
            f.data.len(),
            if f.taken_before_capture {
                " [was already waiting]"
            } else {
                ""
            }
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_frames_accepts_positive_whole_numbers() {
        assert_eq!(parse_frames("1"), Ok(1));
        assert_eq!(parse_frames("720"), Ok(720));
        for bad in ["0", "-1", "1.5", "", "x"] {
            assert!(parse_frames(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn parse_fps_accepts_one_a_day_to_30() {
        assert_eq!(parse_fps("30"), Ok(30.0));
        assert_eq!(parse_fps("0.2"), Ok(0.2));
        assert!(parse_fps("0.0000116").is_ok());
        for bad in ["0", "-1", "30.1", "1e-20", "0.00001", "NaN", "inf", "x"] {
            assert!(parse_fps(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn every_accepted_fps_gives_a_usable_interval() {
        for r in [MIN_FPS, 0.2, 1.0, 30.0] {
            let iv = Duration::try_from_secs_f64(1.0 / r).unwrap();
            assert!(Instant::now().checked_add(iv).is_some());
        }
    }
}
