use std::fs::OpenOptions;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, Host, SampleFormat, StreamConfig, SupportedStreamConfigRange};
use ringbuf::HeapRb;
use ringbuf::traits::{Consumer, Observer, Producer, Split};

use crate::gate::{FRAME_MS, Frame, SAMPLE_RATE};
use crate::{Args, report};

const LOOPBACK: &str = "BlackHole 2ch";
const RATE_48K: usize = SAMPLE_RATE;
const RATE_44K: usize = 44_100;

pub fn list_sources() -> Result<String> {
    cpal::default_host()
        .input_devices()?
        .map(|device| Ok(device.description()?.name().to_owned()))
        .collect::<Result<Vec<_>>>()
        .map(|names| names.join("\n"))
}

fn named_device(devices: impl Iterator<Item = Device>, name: &str) -> Result<Option<Device>> {
    let mut found = None;
    for device in devices {
        if device.description()?.name() == name {
            ensure!(
                found.is_none(),
                "more than one audio device is named {name:?}"
            );
            found = Some(device);
        }
    }
    Ok(found)
}

fn input_device(host: &Host, name: Option<&str>) -> Result<Device> {
    match name {
        Some(name) => named_device(host.input_devices()?, name)?.with_context(|| {
            format!("input {name:?} is unavailable. Run beep-away --list-sources")
        }),
        None => host.default_input_device().context("no default microphone"),
    }
}

fn config(configs: &[SupportedStreamConfigRange], rate: u32) -> Option<StreamConfig> {
    configs
        .iter()
        .filter(|range| range.sample_format() == SampleFormat::F32)
        .find_map(|range| range.try_with_sample_rate(rate))
        .map(|supported| supported.config())
}

pub fn run(args: &Args, stop: &AtomicBool) -> Result<()> {
    let host = cpal::default_host();
    let input = input_device(&host, args.source.as_deref())?;
    let name = input.description()?.name().to_owned();
    let output = if args.dry_run {
        None
    } else {
        let device = named_device(host.output_devices()?, LOOPBACK)?
            .context("BlackHole 2ch is unavailable. Install it with brew install --cask blackhole-2ch and reboot")?;
        ensure!(
            input.id()? != device.id()?,
            "choose a different --source to avoid feeding BlackHole into itself"
        );
        Some(device)
    };

    let input_configs = input.supported_input_configs()?.collect::<Vec<_>>();
    let output_configs = output
        .as_ref()
        .map(|device| {
            device
                .supported_output_configs()
                .map(|configs| configs.collect::<Vec<_>>())
        })
        .transpose()?;
    let mut rates = [RATE_48K, RATE_44K];
    if input
        .default_input_config()
        .is_ok_and(|cfg| cfg.sample_rate() == RATE_44K as u32)
    {
        rates.reverse();
    }

    for rate in rates {
        let Some(input_config) = config(&input_configs, rate as u32) else {
            continue;
        };
        let playback = match (&output, &output_configs) {
            (Some(device), Some(configs)) => {
                let Some(output_config) = config(configs, rate as u32) else {
                    continue;
                };
                Some((device, output_config))
            }
            _ => None,
        };
        let _lock = if playback.is_some() {
            let file = OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(std::env::temp_dir().join("beep-away-blackhole-2ch.lock"))?;
            file.try_lock()
                .context("BlackHole 2ch is already in use by another beep-away instance")?;
            Some(file)
        } else {
            None
        };
        eprintln!("Listening to {name}");
        if args.dry_run {
            eprintln!("Dry run. Ctrl+C to quit.");
        } else {
            eprintln!("Select {LOOPBACK} as your app's microphone. Ctrl+C to quit.");
        }
        return if rate == RATE_48K {
            run_streams::<{ RATE_48K * FRAME_MS / 1000 }>(
                args,
                stop,
                &input,
                input_config,
                playback,
            )
        } else {
            run_streams::<{ RATE_44K * FRAME_MS / 1000 }>(
                args,
                stop,
                &input,
                input_config,
                playback,
            )
        };
    }
    bail!(
        "the selected devices need to support 44.1 or 48 kHz. Check Audio MIDI Setup or choose another microphone"
    );
}

fn run_streams<const SAMPLES: usize>(
    args: &Args,
    stop: &AtomicBool,
    input: &Device,
    input_config: StreamConfig,
    playback: Option<(&Device, StreamConfig)>,
) -> Result<()> {
    let (capture_tx, capture_rx) = mpsc::sync_channel::<Frame<SAMPLES>>(8);
    let (error_tx, error_rx) = mpsc::sync_channel(1);
    let input_errors = error_tx.clone();
    let input_channels = usize::from(input_config.channels);
    let mut frame = [0.0; SAMPLES];
    let mut cursor = 0;
    let capture = input
        .build_input_stream(
            &input_config,
            move |data: &[f32], _| {
                for channels in data.chunks_exact(input_channels) {
                    frame[cursor] = channels.iter().sum::<f32>() / input_channels as f32;
                    cursor += 1;
                    if cursor == SAMPLES {
                        let _ = capture_tx.try_send(frame);
                        cursor = 0;
                    }
                }
            },
            move |error| {
                let _ = input_errors.try_send(error);
            },
            None,
        )
        .context("opening the microphone. Check Microphone permissions in System Settings")?;

    let mut producer = None;
    let _output = if let Some((device, output_config)) = playback {
        let (tx, mut rx) = HeapRb::<Frame<SAMPLES>>::new(6).split();
        producer = Some(tx);
        let output_channels = usize::from(output_config.channels);
        let mut frame = [0.0; SAMPLES];
        let mut cursor = SAMPLES;
        let mut buffering = true;
        let stream = device
            .build_output_stream(
                &output_config,
                move |data: &mut [f32], _| {
                    for channels in data.chunks_exact_mut(output_channels) {
                        if cursor == SAMPLES {
                            // Leave two frames of headroom for independent device clocks.
                            if buffering && rx.occupied_len() < 2 {
                                channels.fill(0.0);
                                continue;
                            }
                            let Some(next) = rx.try_pop() else {
                                buffering = true;
                                channels.fill(0.0);
                                continue;
                            };
                            buffering = false;
                            frame = next;
                            cursor = 0;
                        }
                        channels.fill(frame[cursor]);
                        cursor += 1;
                    }
                },
                move |error| {
                    let _ = error_tx.try_send(error);
                },
                None,
            )
            .context("opening BlackHole playback")?;
        stream.play().context("starting BlackHole playback")?;
        Some(stream)
    } else {
        None
    };
    capture.play().context("starting microphone capture")?;
    let mut gate = args.gate::<SAMPLES>();
    while !stop.load(Ordering::Relaxed) {
        if let Ok(error) = error_rx.try_recv() {
            return Err(error).context("Core Audio stream failed");
        }
        match capture_rx.recv_timeout(Duration::from_millis(100)) {
            Ok(frame) => {
                let (filtered, event) = gate.process(frame);
                report(event);
                if let Some(tx) = &mut producer {
                    let _ = tx.try_push(filtered);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => bail!("microphone capture ended"),
        }
    }
    Ok(())
}
