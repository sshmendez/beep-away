use std::collections::VecDeque;
use std::f64::consts::TAU;

pub const SAMPLE_RATE: usize = 48_000;
pub const FRAME_MS: usize = 10;
pub type Frame<const SAMPLES: usize> = [f32; SAMPLES];
const LOOKAHEAD_FRAMES: usize = 4;
const BIN_SPACING_HZ: u32 = 50;

pub struct Gate<const SAMPLES: usize> {
    window: [f64; SAMPLES],
    window_sum: f64,
    bins: Vec<(u32, f64)>,
    min_power: f64,
    min_tonality: f64,
    hold_frames: usize,
    tail: usize,
    muted: bool,
    previous_hz: Option<u32>,
    queue: VecDeque<Frame<SAMPLES>>,
}

pub enum Event {
    Muted(u32),
    Resumed,
}

impl<const SAMPLES: usize> Gate<SAMPLES> {
    pub fn new(low_hz: u32, high_hz: u32, min_db: f64, tonality: f64, hold_ms: usize) -> Self {
        let rate = SAMPLES * 1000 / FRAME_MS;
        let window = std::array::from_fn(|i| 0.5 - 0.5 * (TAU * i as f64 / SAMPLES as f64).cos());
        let bins = (low_hz..high_hz)
            .step_by(BIN_SPACING_HZ as usize)
            .chain(std::iter::once(high_hz))
            .map(|hz| (hz, 2.0 * (TAU * f64::from(hz) / rate as f64).cos()))
            .collect();
        Self {
            window_sum: window.iter().sum(),
            window,
            bins,
            min_power: 10.0_f64.powf(min_db / 10.0),
            min_tonality: tonality,
            hold_frames: hold_ms.div_ceil(FRAME_MS),
            tail: 0,
            muted: false,
            previous_hz: None,
            queue: VecDeque::with_capacity(LOOKAHEAD_FRAMES),
        }
    }

    pub fn process(&mut self, mut frame: Frame<SAMPLES>) -> (Frame<SAMPLES>, Option<Event>) {
        let candidate = self.tone(&frame);
        let confirmed = candidate.filter(|hz| {
            self.previous_hz
                .is_some_and(|previous| previous.abs_diff(*hz) <= BIN_SPACING_HZ * 2)
        });
        self.previous_hz = candidate;

        let was_muted = self.muted;
        self.muted = confirmed.is_some() || self.tail > 0;
        let event = if let Some(hz) = confirmed {
            let event = if !was_muted {
                // The first window can miss a partial onset. Clear the queued audio
                // as well as this frame before any of it reaches the virtual mic.
                self.queue.iter_mut().for_each(|queued| queued.fill(0.0));
                Some(Event::Muted(hz))
            } else {
                None
            };
            self.tail = self.hold_frames;
            event
        } else {
            self.tail = self.tail.saturating_sub(1);
            (was_muted && !self.muted).then_some(Event::Resumed)
        };
        if self.muted {
            frame.fill(0.0);
        }

        let output = if self.queue.len() == LOOKAHEAD_FRAMES {
            self.queue.pop_front().unwrap()
        } else {
            [0.0; SAMPLES]
        };
        self.queue.push_back(frame);
        (output, event)
    }

    fn tone(&self, frame: &Frame<SAMPLES>) -> Option<u32> {
        let mut power = 0.0;
        let mut samples = [0.0; SAMPLES];
        for ((weighted, &sample), &window) in samples.iter_mut().zip(frame).zip(&self.window) {
            let sample = f64::from(sample);
            *weighted = sample * window;
            power += sample * *weighted;
        }
        if power < self.min_power * self.window_sum {
            return None;
        }
        // Normalize the strongest Goertzel bin to the windowed signal power.
        let (hz, energy) = self
            .bins
            .iter()
            .map(|&(hz, coefficient)| {
                let (mut prev, mut prev2) = (0.0, 0.0);
                for &sample in &samples {
                    (prev, prev2) = (sample + coefficient * prev - prev2, prev);
                }
                (hz, prev * prev + prev2 * prev2 - coefficient * prev * prev2)
            })
            .max_by(|a, b| a.1.total_cmp(&b.1))?;
        (2.0 * energy >= self.min_tonality * self.window_sum * power).then_some(hz)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME_SAMPLES: usize = SAMPLE_RATE * FRAME_MS / 1000;

    fn frame<const SAMPLES: usize>(hz: f64, amplitude: f64, start: usize) -> Frame<SAMPLES> {
        let mut frame = [0.0; SAMPLES];
        let rate = SAMPLES * 1000 / FRAME_MS;
        for (i, sample) in frame.iter_mut().enumerate().skip(start) {
            *sample = (amplitude * (TAU * hz * i as f64 / rate as f64).sin()) as f32;
        }
        frame
    }

    fn gate(hold_ms: usize) -> Gate<FRAME_SAMPLES> {
        Gate::new(2800, 3800, -45.0, 0.65, hold_ms)
    }

    #[test]
    fn passes_out_of_band_and_quiet_tones() {
        for input in [frame(440.0, 0.3, 0), frame(3100.0, 0.003, 0)] {
            let mut gate = gate(20);
            for i in 0..10 {
                let (output, event) = gate.process(input);
                assert!(event.is_none());
                assert_eq!(
                    output,
                    if i < LOOKAHEAD_FRAMES {
                        [0.0; FRAME_SAMPLES]
                    } else {
                        input
                    }
                );
            }
        }
    }

    #[test]
    fn mutes_a_partial_onset_and_resumes_after_hold() {
        let mut gate = gate(20);
        let chirp = frame(3170.0, 0.3, 0);
        let partial = frame(3170.0, 0.3, FRAME_SAMPLES * 4 / 5);
        let voice = frame(440.0, 0.12, 0);
        for _ in 0..6 {
            gate.process(voice);
        }

        assert!(gate.process(partial).1.is_none());
        assert!(gate.process(chirp).1.is_none());
        let (output, event) = gate.process(chirp);
        assert_eq!(output, [0.0; FRAME_SAMPLES]);
        assert!(matches!(event, Some(Event::Muted(3150))));
        assert!(gate.process(chirp).1.is_none());
        for _ in 0..2 {
            let (output, event) = gate.process(voice);
            assert_eq!(output, [0.0; FRAME_SAMPLES]);
            assert!(event.is_none());
        }
        let (output, event) = gate.process(voice);
        assert_eq!(output, [0.0; FRAME_SAMPLES]);
        assert!(matches!(event, Some(Event::Resumed)));
        for _ in 1..LOOKAHEAD_FRAMES {
            assert_eq!(gate.process(voice).0, [0.0; FRAME_SAMPLES]);
        }
        assert_eq!(gate.process(voice).0, voice);
    }

    #[test]
    fn hold_can_be_zero() {
        let mut gate = gate(0);
        let chirp = frame(3200.0, 0.3, 0);
        assert!(gate.process(chirp).1.is_none());
        assert!(matches!(gate.process(chirp).1, Some(Event::Muted(3200))));
        assert!(gate.process(chirp).1.is_none());
        assert!(matches!(
            gate.process([0.0; FRAME_SAMPLES]).1,
            Some(Event::Resumed)
        ));
    }

    #[test]
    fn detects_chirps_at_44100_hz() {
        let mut gate = Gate::<441>::new(2800, 3800, -45.0, 0.65, 180);
        let chirp = frame(3300.0, 0.3, 0);
        assert!(gate.process(chirp).1.is_none());
        assert!(matches!(gate.process(chirp).1, Some(Event::Muted(3300))));
    }
}
