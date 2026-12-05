//! Feeds the recorder arbitrary ticks. After each one it checks what must
//! hold whatever the counting rules, then every published count against the
//! rules restated in wide integers.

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

/// Checks one tick's change to the counts against what holds whatever the
/// counting rules.
fn check_step(before: Snapshot, after: Snapshot, overran: bool) {
    assert_eq!(after.ticks, before.ticks + 1);
    assert_eq!(after.overruns, before.overruns + u32::from(overran));
    assert!(after.max_jitter >= before.max_jitter);
    let measured = (after.missed, after.max_jitter) != (before.missed, before.max_jitter);
    if after.anomalies != before.anomalies {
        assert_eq!(after.anomalies, before.anomalies + 1);
        assert!(!measured, "an anomaly also counted missed ticks or jitter");
    }
    // A tick either follows lost ticks or measures jitter, never both.
    assert!(after.missed == before.missed || after.max_jitter == before.max_jitter);
    // A gap of half the clock's range or more is an anomaly, not lost ticks.
    let added = after.missed.wrapping_sub(before.missed);
    assert!(u64::from(added) <= CLOCK / 2 / PERIOD_US);
}

fuzz_target!(|inputs: Vec<Input>| {
    let timing = LoopTiming::new();
    let mut recorder = timing.recorder().unwrap();
    let mut model = Model::default();
    let mut start_us = 0u32;
    for input in inputs {
        let before = timing.snapshot();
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
        let ticks = recorder.record(tick);
        let after = timing.snapshot();
        assert_eq!(ticks, after.ticks);
        check_step(before, after, tick.overran);
        model.record(tick);
        assert_eq!(after, model.counts);
    }
});
