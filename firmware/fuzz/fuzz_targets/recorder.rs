//! Feeds the recorder ticks. After each one it checks what must hold whatever
//! the counting rules. Arbitrary ticks are then checked against the rules
//! restated in wide integers, and a steady timer's against counts known in
//! advance.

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

/// One tick of a timer that keeps time.
#[derive(Arbitrary, Debug)]
struct Step {
    /// Releases lost since the last tick.
    lost: u8,
    latency: u32,
    overran: bool,
}

#[derive(Arbitrary, Debug)]
enum Run {
    /// Any ticks, most of which no working timer produces, checked against the
    /// restated rules.
    Any(Vec<Input>),
    /// A timer whose period never changes and whose releases fall whole
    /// periods apart, checked against counts known in advance.
    Steady {
        first_us: u32,
        period: NonZeroU32,
        steps: Vec<Step>,
    },
}

fuzz_target!(|run: Run| match run {
    Run::Any(inputs) => any(inputs),
    Run::Steady {
        first_us,
        period,
        steps,
    } => steady(first_us, period, steps),
});

fn any(inputs: Vec<Input>) {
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
}

fn steady(first_us: u32, period: NonZeroU32, steps: Vec<Step>) {
    let timing = LoopTiming::new();
    let mut recorder = timing.recorder().unwrap();
    let mut expected = Snapshot::default();
    let mut release_us = first_us;
    let mut last_latency = None;
    for step in steps {
        let before = timing.snapshot();
        let latency = step.latency % period;
        if let Some(last) = last_latency {
            let periods = u32::from(step.lost) + 1;
            release_us = release_us.wrapping_add(periods * PERIOD_US as u32);
            expected.missed += u32::from(step.lost);
            if step.lost == 0 {
                expected.max_jitter = expected.max_jitter.max(latency.abs_diff(last));
            }
        }
        last_latency = Some(latency);
        expected.ticks += 1;
        expected.overruns += u32::from(step.overran);

        let latency_us = u64::from(latency) * PERIOD_US / u64::from(period.get());
        let tick = Tick {
            start_us: release_us.wrapping_add(latency_us as u32),
            latency,
            period,
            overran: step.overran,
        };
        recorder.record(tick);
        let after = timing.snapshot();
        check_step(before, after, step.overran);
        assert_eq!(after, expected);
    }
}
