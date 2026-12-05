//! Feeds the recorder arbitrary ticks and checks every published count against
//! a model that works in wide integers.

#![no_main]

use core::num::NonZeroU32;

use firmware::{LOOP_HZ, LoopTiming, Snapshot, Tick};
use libfuzzer_sys::arbitrary::{self, Arbitrary};
use libfuzzer_sys::fuzz_target;

const PERIOD_US: u64 = 1_000_000 / LOOP_HZ as u64;
const CLOCK: u64 = 1 << 32;

/// How far the clock moved since the last tick started.
#[derive(Arbitrary, Debug)]
enum Gap {
    /// Close to a few periods, either way.
    Near(i16),
    Any(u32),
}

#[derive(Arbitrary, Debug)]
struct Input {
    gap: Gap,
    latency: u32,
    period: NonZeroU32,
    overran: bool,
}

/// The counting rules, restated.
#[derive(Default)]
struct Model {
    counts: Snapshot,
    /// The release and latency the next tick is measured against.
    last: Option<(u64, u32)>,
    stray: bool,
}

impl Model {
    fn record(&mut self, tick: Tick) {
        let latency_us = u64::from(tick.latency) * PERIOD_US / u64::from(tick.period.get());
        let release = (u64::from(tick.start_us) + CLOCK - latency_us % CLOCK) % CLOCK;
        let mut keep = true;
        if let Some((last_release, last_latency)) = self.last {
            let elapsed = (release + CLOCK - last_release) % CLOCK;
            if elapsed >= CLOCK / 2 {
                self.counts.anomalies += 1;
                keep = self.stray;
                self.stray = !self.stray;
            } else {
                self.stray = false;
                // The nearest whole number of periods.
                let periods = ((elapsed + PERIOD_US / 2) / PERIOD_US) as u32;
                if periods > 1 {
                    self.counts.missed = self.counts.missed.wrapping_add(periods - 1);
                } else {
                    let jitter = tick.latency.abs_diff(last_latency);
                    self.counts.max_jitter = self.counts.max_jitter.max(jitter);
                }
            }
        }
        if keep {
            self.last = Some((release, tick.latency));
        }
        self.counts.ticks += 1;
        self.counts.overruns += u32::from(tick.overran);
    }
}

fuzz_target!(|inputs: Vec<Input>| {
    let timing = LoopTiming::new();
    let mut recorder = timing.recorder().unwrap();
    let mut model = Model::default();
    let mut start_us = 0u32;
    for input in inputs {
        start_us = start_us.wrapping_add(match input.gap {
            Gap::Near(us) => i32::from(us).cast_unsigned(),
            Gap::Any(us) => us,
        });
        let tick = Tick {
            start_us,
            latency: input.latency,
            period: input.period,
            overran: input.overran,
        };
        model.record(tick);
        assert_eq!(recorder.record(tick), model.counts.ticks);
        assert_eq!(timing.snapshot(), model.counts);
    }
});
