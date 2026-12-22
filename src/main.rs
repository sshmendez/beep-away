#[cfg(not(any(target_os = "linux", target_os = "macos")))]
compile_error!("beep-away requires Linux or macOS");

mod gate;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "linux")]
mod pulse;

#[cfg(target_os = "macos")]
use macos as audio;
#[cfg(target_os = "linux")]
use pulse as audio;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result, ensure};
use clap::Parser;

use gate::{Event, Gate};

#[derive(Parser)]
#[command(version, about)]
struct Args {
    /// Input source name. Defaults to the current default mic.
    #[arg(short, long)]
    source: Option<String>,

    /// List audio sources and exit.
    #[arg(long, conflicts_with_all = ["source", "dry_run"])]
    list_sources: bool,

    /// Log detected chirps without creating a virtual mic.
    #[arg(long)]
    dry_run: bool,

    /// Lower edge of the tone search band in Hz.
    #[arg(long, default_value_t = 2800, value_parser = clap::value_parser!(u32).range(200..=10_000))]
    low_hz: u32,

    /// Upper edge of the tone search band in Hz.
    #[arg(long, default_value_t = 3800, value_parser = clap::value_parser!(u32).range(200..=10_000))]
    high_hz: u32,

    /// Minimum input level in dBFS.
    #[arg(long, default_value_t = -45.0, allow_negative_numbers = true)]
    min_db: f64,

    /// Minimum share of the signal power in one tone (0–1).
    #[arg(long, default_value_t = 0.65)]
    tonality: f64,

    /// Milliseconds to stay muted after a detected tone.
    #[arg(long, default_value_t = 180, value_parser = clap::value_parser!(u32).range(0..=5_000))]
    hold_ms: u32,
}

fn main() -> Result<()> {
    let args = Args::parse();
    if args.list_sources {
        println!("{}", audio::list_sources()?);
        return Ok(());
    }
    ensure!(
        args.low_hz < args.high_hz,
        "--low-hz must be below --high-hz"
    );
    ensure!(
        (-100.0..=0.0).contains(&args.min_db),
        "--min-db must be between -100 and 0"
    );
    ensure!(
        (0.1..=1.0).contains(&args.tonality),
        "--tonality must be between 0.1 and 1"
    );

    let stop = Arc::new(AtomicBool::new(false));
    let signal = Arc::clone(&stop);
    ctrlc::set_handler(move || signal.store(true, Ordering::Relaxed))
        .context("could not install shutdown handler")?;
    audio::run(&args, &stop)
}

impl Args {
    fn gate<const SAMPLES: usize>(&self) -> Gate<SAMPLES> {
        Gate::new(
            self.low_hz,
            self.high_hz,
            self.min_db,
            self.tonality,
            self.hold_ms as usize,
        )
    }
}

fn report(event: Option<Event>) {
    match event {
        Some(Event::Muted(hz)) => eprintln!("beep detected near {hz} Hz. mic muted."),
        Some(Event::Resumed) => eprintln!("mic resumed."),
        None => {}
    }
}
