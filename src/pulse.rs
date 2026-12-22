use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener};
use std::process::{Child, Command, Stdio};

use anyhow::{Context, Result, bail};

use std::io::{self, Read, Write};
use std::os::fd::AsFd;
use std::sync::atomic::{AtomicBool, Ordering};

use nix::errno::Errno;
use nix::poll::{PollFd, PollFlags, poll};

use crate::gate::{FRAME_MS, SAMPLE_RATE};
use crate::{Args, report};

const FRAME_SAMPLES: usize = SAMPLE_RATE * FRAME_MS / 1000;
const FRAME_BYTES: usize = FRAME_SAMPLES * 2;

const SINK: &str = "beep_away_output";
pub const SOURCE: &str = "beep_away";

fn pactl(args: &[&str]) -> Result<String> {
    let output = Command::new("pactl")
        .args(args)
        .output()
        .context("could not run pactl (install your distribution's PulseAudio client tools)")?;
    if !output.status.success() {
        bail!(
            "pactl {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8(output.stdout)?.trim_end().to_owned())
}

pub fn list_sources() -> Result<String> {
    pactl(&["list", "short", "sources"])
}

fn has_name(list: &str, name: &str) -> bool {
    list.lines()
        .any(|line| line.split('\t').nth(1) == Some(name))
}

fn input_source(requested: Option<&str>) -> Result<String> {
    let name = match requested {
        Some(name) => name.to_owned(),
        None => pactl(&["get-default-source"])?,
    };
    if name == SOURCE || name == format!("{SINK}.monitor") {
        bail!("choose a physical input with --source to avoid feeding Beep Away into itself");
    }
    if !has_name(&list_sources()?, &name) {
        bail!("input source {name:?} is unavailable. Run beep-away --list-sources");
    }
    Ok(name)
}

struct Module(u32);

impl Module {
    fn load(name: &str, options: &[&str]) -> Result<Self> {
        let mut args = vec!["load-module", name];
        args.extend(options);
        let id = pactl(&args)?
            .trim()
            .parse()
            .context("invalid PulseAudio module ID")?;
        Ok(Self(id))
    }
}

impl Drop for Module {
    fn drop(&mut self) {
        if let Err(err) = pactl(&["unload-module", &self.0.to_string()]) {
            eprintln!("beep-away: {err:#}");
        }
    }
}

pub struct VirtualMic {
    // Fields are dropped in order. Release the lock after removing both modules.
    _source: Module,
    _sink: Module,
    _lock: UnixListener,
}

impl VirtualMic {
    pub fn create() -> Result<Self> {
        // A fixed name lets apps remember their selected input between runs.
        let address =
            SocketAddr::from_abstract_name(format!("beep-away-{}", nix::unistd::getuid()))?;
        let lock = UnixListener::bind_addr(&address).context(
            "could not reserve the Beep Away virtual mic (is beep-away already running?)",
        )?;
        if has_name(&list_sources()?, SOURCE)
            || has_name(&pactl(&["list", "short", "sinks"])?, SINK)
        {
            bail!(
                "Beep Away audio devices already exist. Unload the old modules or restart your audio session"
            );
        }
        let sink = Module::load(
            "module-null-sink",
            &[
                &format!("sink_name={SINK}"),
                r#"sink_properties="device.description='Beep Away (internal output)' priority.session=-10000""#,
                &format!("rate={SAMPLE_RATE}"),
                "channels=1",
                "channel_map=mono",
            ],
        )?;
        let source = Module::load(
            "module-remap-source",
            &[
                &format!("source_name={SOURCE}"),
                &format!("master={SINK}.monitor"),
                r#"source_properties="device.description='Beep Away' priority.session=-10000""#,
                &format!("rate={SAMPLE_RATE}"),
                "channels=1",
                "channel_map=mono",
            ],
        )?;
        Ok(Self {
            _source: source,
            _sink: sink,
            _lock: lock,
        })
    }
}

pub struct Stream(pub Child);

impl Stream {
    fn open(program: &str, device: &str, stdin: Stdio, stdout: Stdio) -> Result<Self> {
        let child = Command::new(program)
            .args([
                "--raw",
                "--format=s16le",
                &format!("--rate={SAMPLE_RATE}"),
                "--channels=1",
                "--channel-map=mono",
                "--latency-msec=20",
                "--process-time-msec=10",
                "--client-name=beep-away",
                "--property=node.dont-reconnect=true",
                &format!("--device={device}"),
            ])
            .stdin(stdin)
            .stdout(stdout)
            .spawn()
            .with_context(|| {
                format!(
                    "could not run {program} (install your distribution's PulseAudio client tools)"
                )
            })?;
        Ok(Self(child))
    }

    pub fn capture(device: &str) -> Result<Self> {
        Self::open("parec", device, Stdio::null(), Stdio::piped())
    }

    pub fn playback() -> Result<Self> {
        Self::open("pacat", SINK, Stdio::piped(), Stdio::null())
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub fn run(args: &Args, stop: &AtomicBool) -> Result<()> {
    let source = input_source(args.source.as_deref())?;
    let _virtual_mic = (!args.dry_run).then(VirtualMic::create).transpose()?;
    let mut capture = Stream::capture(&source)?;
    let mut playback = (!args.dry_run).then(Stream::playback).transpose()?;
    let input = capture.0.stdout.as_mut().unwrap();
    let mut output = playback.as_mut().and_then(|stream| stream.0.stdin.as_mut());

    eprintln!("Listening to {source}");
    if args.dry_run {
        eprintln!("Dry run. Ctrl+C to quit.");
    } else {
        eprintln!("Select Beep Away as your app's microphone. Ctrl+C to quit.");
    }

    let mut gate = args.gate::<FRAME_SAMPLES>();
    let mut frame = [0; FRAME_BYTES];
    while read_frame(input, &mut frame, stop)? {
        let samples = std::array::from_fn(|i| {
            f32::from(i16::from_le_bytes([frame[2 * i], frame[2 * i + 1]])) / 32768.0
        });
        let (filtered, event) = gate.process(samples);
        report(event);
        if let Some(out) = output.as_deref_mut() {
            if !wait_for(out, PollFlags::POLLOUT, stop)? {
                break;
            }
            for (bytes, sample) in frame.chunks_exact_mut(2).zip(filtered) {
                bytes.copy_from_slice(&((sample * 32768.0) as i16).to_le_bytes());
            }
            if let Err(err) = out.write_all(&frame) {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                return Err(err).context("writing to Beep Away virtual mic");
            }
        }
    }
    Ok(())
}

fn read_frame(
    input: &mut (impl Read + AsFd),
    mut frame: &mut [u8],
    stop: &AtomicBool,
) -> Result<bool> {
    while !frame.is_empty() {
        if !wait_for(input, PollFlags::POLLIN, stop)? {
            return Ok(false);
        }
        match input.read(frame) {
            Ok(0) if stop.load(Ordering::Relaxed) => return Ok(false),
            Ok(0) => bail!("microphone capture ended"),
            Ok(bytes) => frame = &mut frame[bytes..],
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err).context("reading microphone capture"),
        }
    }
    Ok(true)
}

fn wait_for(fd: &impl AsFd, events: PollFlags, stop: &AtomicBool) -> Result<bool> {
    let mut fds = [PollFd::new(fd.as_fd(), events)];
    while !stop.load(Ordering::Relaxed) {
        match poll(&mut fds, 100_u16) {
            Ok(0) | Err(Errno::EINTR) => continue,
            Ok(_) => return Ok(!stop.load(Ordering::Relaxed)),
            Err(err) => return Err(err).context("waiting for audio stream"),
        }
    }
    Ok(false)
}
