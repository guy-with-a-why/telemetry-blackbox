//! Logic for the STM32F407VG firmware that doesn't touch the hardware.

#![no_std]

#[cfg(test)]
extern crate std;

use core::num::NonZeroU32;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering::Acquire, Ordering::Relaxed};
use core::sync::atomic::{Ordering::Release, fence};

use filter::ComplementaryFilter;
use imu::Reading;

pub mod filter;
pub mod guard;
pub mod imu;
mod maths;
pub mod record;

/// The control loop runs at this rate.
pub const LOOP_HZ: u32 = 1_000;

/// Which way the board points, in radians: yaw from north, then pitch, then
/// roll.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Attitude {
    pub roll: f32,
    pub pitch: f32,
    pub yaw: f32,
}

impl Attitude {
    /// Whether every angle is a number, not infinite or NaN.
    pub fn is_finite(&self) -> bool {
        self.roll.is_finite() && self.pitch.is_finite() && self.yaw.is_finite()
    }
}

/// An attitude and how many writes had published one when it was read.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Published {
    pub attitude: Attitude,
    /// It wraps after 2³¹.
    pub updates: u32,
}

/// The latest finite attitude, for telemetry to read.
///
/// Only the [`AttitudeWriter`] that [`SharedAttitude::writer`] hands out
/// writes the attitude. A reader the writer interrupts can copy a torn
/// attitude, with some angles from the last write and the rest from the new
/// one. A count around each write lets the reader spot the tear and read
/// again. [`read`](Self::read) waits for a write to finish, so call `read`
/// only from code the writer can preempt. Code that can preempt the writer,
/// such as a fault handler, calls [`try_read`](Self::try_read). The fields
/// stay in this order, so a debugger or Renode can read them at fixed offsets.
#[repr(C)]
pub struct SharedAttitude {
    /// Odd while a write is under way. Halved, it counts the writes.
    sequence: AtomicU32,
    roll: AtomicU32,
    pitch: AtomicU32,
    yaw: AtomicU32,
    /// The filter's resets, as the loop last published them. It wraps after
    /// 2³².
    resets: AtomicU32,
    /// Whether the writer has been handed out.
    taken: AtomicBool,
}

// renode/attitude.py reads the fields at these offsets.
const _: () = {
    use core::mem::offset_of;
    assert!(offset_of!(SharedAttitude, sequence) == 0);
    assert!(offset_of!(SharedAttitude, roll) == 4);
    assert!(offset_of!(SharedAttitude, pitch) == 8);
    assert!(offset_of!(SharedAttitude, yaw) == 12);
    assert!(offset_of!(SharedAttitude, resets) == 16);
};

impl SharedAttitude {
    /// Level and facing north until the first write.
    pub const fn new() -> Self {
        Self {
            sequence: AtomicU32::new(0),
            roll: AtomicU32::new(0),
            pitch: AtomicU32::new(0),
            yaw: AtomicU32::new(0),
            resets: AtomicU32::new(0),
            taken: AtomicBool::new(false),
        }
    }

    /// Hands out the only writer. Every call after the first returns `None`.
    pub fn writer(&self) -> Option<AttitudeWriter<'_>> {
        if self.taken.swap(true, Relaxed) {
            return None;
        }
        Some(AttitudeWriter {
            shared: self,
            sequence: 0,
        })
    }

    /// The latest attitude, never one half-written, with the write that
    /// published it.
    ///
    /// `read` spins and tries again while a write is under way, and returns
    /// only once the writer finishes. A caller that preempted the writer
    /// spins for good, because the writer can't run until that caller
    /// returns. Such a caller uses [`try_read`](Self::try_read).
    pub fn read(&self) -> Published {
        loop {
            if let Some(published) = self.try_read() {
                return published;
            }
            core::hint::spin_loop();
        }
    }

    /// The latest attitude, or `None` if a write was under way. `try_read`
    /// never waits, because a caller that preempted the writer would wait
    /// forever.
    pub fn try_read(&self) -> Option<Published> {
        let before = self.sequence.load(Acquire);
        let attitude = Attitude {
            roll: f32::from_bits(self.roll.load(Relaxed)),
            pitch: f32::from_bits(self.pitch.load(Relaxed)),
            yaw: f32::from_bits(self.yaw.load(Relaxed)),
        };
        fence(Acquire);
        (before.is_multiple_of(2) && self.sequence.load(Relaxed) == before).then_some(Published {
            attitude,
            updates: before / 2,
        })
    }

    /// Writes so far. It wraps after 2³¹.
    pub fn updates(&self) -> u32 {
        self.sequence.load(Relaxed) / 2
    }

    /// Filter resets, as of the last one.
    pub fn resets(&self) -> u32 {
        self.resets.load(Relaxed)
    }
}

impl Default for SharedAttitude {
    fn default() -> Self {
        Self::new()
    }
}

/// The one writer of a [`SharedAttitude`].
pub struct AttitudeWriter<'a> {
    shared: &'a SharedAttitude,
    sequence: u32,
}

impl AttitudeWriter<'_> {
    pub fn write(&mut self, attitude: Attitude) {
        let shared = self.shared;
        self.sequence = self.sequence.wrapping_add(1);
        shared.sequence.store(self.sequence, Relaxed);
        fence(Release);
        shared.roll.store(attitude.roll.to_bits(), Relaxed);
        shared.pitch.store(attitude.pitch.to_bits(), Relaxed);
        shared.yaw.store(attitude.yaw.to_bits(), Relaxed);
        self.sequence = self.sequence.wrapping_add(1);
        shared.sequence.store(self.sequence, Release);
    }

    pub fn set_resets(&mut self, resets: u32) {
        self.shared.resets.store(resets, Relaxed);
    }
}

/// Folds one reading into the filter and publishes the estimate if it's
/// finite. Otherwise the last finite one stays, and the filter's resets are
/// published instead.
pub fn update_attitude(
    filter: &mut ComplementaryFilter,
    reading: &Reading,
    writer: &mut AttitudeWriter<'_>,
) {
    let estimate = filter.update(reading);
    if estimate.is_finite() {
        writer.write(estimate);
    } else {
        writer.set_resets(filter.resets());
    }
}

/// One period of the loop, in microseconds.
const PERIOD_US: u32 = 1_000_000 / LOOP_HZ;

/// What the timer interrupt measured at the start of one tick.
#[derive(Clone, Copy, Debug)]
pub struct Tick {
    /// A free-running clock when the tick started, in microseconds. It may
    /// wrap.
    pub start_us: u32,
    /// How far the loop's timer had counted since the update event that
    /// released this tick.
    pub latency: u32,
    /// Counts of the loop's timer in one period. It can't be zero, so
    /// recording a tick can't panic.
    pub period: NonZeroU32,
    /// Whether the next update event came before the tick's work finished.
    pub overran: bool,
}

/// How well the control loop keeps its deadline.
///
/// Only the [`Recorder`] writes these counters, and [`LoopTiming::recorder`]
/// hands out one. Everyone else reads them with plain loads, so a
/// lower-priority reader never blocks the timer interrupt. Latency and jitter
/// are in counts of the loop's timer. The counters stay first and in this
/// order, so a debugger or Renode can read them at fixed offsets.
#[repr(C)]
pub struct LoopTiming {
    ticks: AtomicU32,
    overruns: AtomicU32,
    missed: AtomicU32,
    max_jitter: AtomicU32,
    anomalies: AtomicU32,
    /// Whether the recorder has been handed out.
    taken: AtomicBool,
}

// renode/timing.py reads the counters at these offsets.
const _: () = {
    use core::mem::offset_of;
    assert!(offset_of!(LoopTiming, ticks) == 0);
    assert!(offset_of!(LoopTiming, overruns) == 4);
    assert!(offset_of!(LoopTiming, missed) == 8);
    assert!(offset_of!(LoopTiming, max_jitter) == 12);
    assert!(offset_of!(LoopTiming, anomalies) == 16);
};

/// A copy of the counters, taken outside the interrupt.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// Ticks the loop has run.
    pub ticks: u32,
    /// Ticks whose work ran past the next deadline.
    pub overruns: u32,
    /// Update events that never ran a tick, because an earlier one was still
    /// running or started a whole period late.
    pub missed: u32,
    /// The largest change in start latency between two consecutive ticks, in
    /// timer counts. It equals the worst distance of a period from nominal.
    pub max_jitter: u32,
    /// Ticks released before the tick ahead of them, which a working clock
    /// never shows. They count neither missed ticks nor jitter. One alone is
    /// set aside as a glitch. A second in a row means the clock moved back,
    /// and counting picks up from it. A gap of 2³¹ µs, about 36 minutes, looks
    /// the same.
    pub anomalies: u32,
}

impl LoopTiming {
    pub const fn new() -> Self {
        Self {
            ticks: AtomicU32::new(0),
            overruns: AtomicU32::new(0),
            missed: AtomicU32::new(0),
            max_jitter: AtomicU32::new(0),
            anomalies: AtomicU32::new(0),
            taken: AtomicBool::new(false),
        }
    }

    /// Hands out the only writer. Every call after the first returns `None`.
    pub fn recorder(&self) -> Option<Recorder<'_>> {
        if self.taken.swap(true, Relaxed) {
            return None;
        }
        Some(Recorder {
            timing: self,
            counts: Snapshot::default(),
            last_latency: 0,
            last_release_us: 0,
            stray: false,
        })
    }

    /// Ticks the loop has run, in one load.
    pub fn ticks(&self) -> u32 {
        self.ticks.load(Relaxed)
    }

    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            ticks: self.ticks.load(Relaxed),
            overruns: self.overruns.load(Relaxed),
            missed: self.missed.load(Relaxed),
            max_jitter: self.max_jitter.load(Relaxed),
            anomalies: self.anomalies.load(Relaxed),
        }
    }
}

impl Default for LoopTiming {
    fn default() -> Self {
        Self::new()
    }
}

/// The one writer of a [`LoopTiming`]. It keeps its own copy of the counters
/// and the state between ticks, so it never reads back what it published.
///
/// A release is the update event that makes a tick due. The tick starts once
/// its interrupt runs, [`Tick::latency`] later.
pub struct Recorder<'a> {
    timing: &'a LoopTiming,
    counts: Snapshot,
    last_latency: u32,
    last_release_us: u32,
    /// Whether the last tick was an anomaly set aside as a glitch.
    stray: bool,
}

impl Recorder<'_> {
    /// Records one tick and returns how many ticks have run, this one
    /// included.
    pub fn record(&mut self, tick: Tick) -> u32 {
        // When the update event fired. The timer's count wraps each period,
        // but the free-running clock doesn't, so whole periods between two
        // releases show any update events that merged into one.
        let latency_us =
            u64::from(tick.latency) * u64::from(PERIOD_US) / u64::from(tick.period.get());
        let release_us = tick.start_us.wrapping_sub(latency_us as u32);

        let counts = &mut self.counts;
        let mut resync = true;
        if counts.ticks > 0 {
            let elapsed = release_us.wrapping_sub(self.last_release_us);
            if elapsed.cast_signed() < 0 {
                counts.anomalies = counts.anomalies.wrapping_add(1);
                resync = self.stray;
                self.stray = !self.stray;
            } else {
                self.stray = false;
                let periods = (elapsed + PERIOD_US / 2) / PERIOD_US;
                if periods > 1 {
                    counts.missed = counts.missed.wrapping_add(periods - 1);
                } else {
                    let jitter = tick.latency.abs_diff(self.last_latency);
                    counts.max_jitter = counts.max_jitter.max(jitter);
                }
            }
        }
        if resync {
            self.last_latency = tick.latency;
            self.last_release_us = release_us;
        }

        if tick.overran {
            counts.overruns = counts.overruns.wrapping_add(1);
        }
        counts.ticks = counts.ticks.wrapping_add(1);

        let timing = self.timing;
        timing.overruns.store(counts.overruns, Relaxed);
        timing.missed.store(counts.missed, Relaxed);
        timing.max_jitter.store(counts.max_jitter, Relaxed);
        timing.anomalies.store(counts.anomalies, Relaxed);
        timing.ticks.store(counts.ticks, Relaxed);
        counts.ticks
    }

    /// Ticks the loop has run, without touching the shared counters.
    pub fn ticks(&self) -> u32 {
        self.counts.ticks
    }
}

#[cfg(test)]
mod tests {
    use proptest::collection::vec;
    use proptest::prelude::*;

    use super::*;
    use crate::imu::{Errors, Imu, ModelImu};

    /// At 16 MHz one period is 16,000 counts, and 16 counts are 1 µs.
    const PERIOD: NonZeroU32 = NonZeroU32::new(16_000).unwrap();

    fn tick(start_us: u32, latency: u32, overran: bool) -> Tick {
        Tick {
            start_us,
            latency,
            period: PERIOD,
            overran,
        }
    }

    #[test]
    fn counts_ticks() {
        let timing = LoopTiming::new();
        let mut recorder = timing.recorder().unwrap();
        assert_eq!(recorder.record(tick(0, 4, false)), 1);
        assert_eq!(recorder.record(tick(1_000, 4, false)), 2);
        assert_eq!(timing.ticks(), 2);
        assert_eq!(recorder.ticks(), 2);
    }

    #[test]
    fn hands_out_one_recorder() {
        let timing = LoopTiming::new();
        let recorder = timing.recorder();
        assert!(recorder.is_some());
        assert!(timing.recorder().is_none());
    }

    #[test]
    fn first_tick_has_no_jitter() {
        let timing = LoopTiming::new();
        let mut recorder = timing.recorder().unwrap();
        recorder.record(tick(0, 40, false));
        assert_eq!(timing.snapshot().max_jitter, 0);
    }

    #[test]
    fn keeps_the_worst_jitter_either_way() {
        let timing = LoopTiming::new();
        let mut recorder = timing.recorder().unwrap();
        for (n, latency) in [10, 13, 9, 11].into_iter().enumerate() {
            recorder.record(tick(n as u32 * 1_000, latency, false));
        }
        // 13 to 9 is the largest step, and it's a step down.
        assert_eq!(timing.snapshot().max_jitter, 4);
    }

    #[test]
    fn counts_overruns() {
        let timing = LoopTiming::new();
        let mut recorder = timing.recorder().unwrap();
        recorder.record(tick(0, 4, false));
        recorder.record(tick(1_000, 4, true));
        // The overrun made this tick start 0.5 ms late, but no update event
        // was lost.
        recorder.record(tick(2_500, 8_000, true));
        assert_eq!(
            timing.snapshot(),
            Snapshot {
                ticks: 3,
                overruns: 2,
                missed: 0,
                max_jitter: 8_000 - 4,
                anomalies: 0,
            }
        );
    }

    #[test]
    fn counts_update_events_a_long_tick_swallowed() {
        let timing = LoopTiming::new();
        let mut recorder = timing.recorder().unwrap();
        recorder.record(tick(0, 4, true));
        // The first tick ran 3.25 ms, so the updates at 1 ms and 2 ms merged
        // and the next tick starts 0.25 ms after the one at 3 ms.
        recorder.record(tick(3_250, 4_000, false));
        let snapshot = timing.snapshot();
        assert_eq!((snapshot.overruns, snapshot.missed), (1, 2));
        // A lost tick says nothing about jitter.
        assert_eq!(snapshot.max_jitter, 0);
    }

    #[test]
    fn sees_a_tick_released_a_whole_period_late() {
        let timing = LoopTiming::new();
        let mut recorder = timing.recorder().unwrap();
        recorder.record(tick(0, 4, false));
        // Masked for 1.2 ms, the tick starts after its timer wrapped, so its
        // latency looks small. Only the free-running clock shows the gap.
        recorder.record(tick(2_200, 3_200, false));
        assert_eq!(timing.snapshot().missed, 1);
    }

    #[test]
    fn sets_aside_one_stray_release() {
        let timing = LoopTiming::new();
        let mut recorder = timing.recorder().unwrap();
        recorder.record(tick(5_000, 0, false));
        recorder.record(tick(1_000, 0, false));
        recorder.record(tick(6_000, 0, false));
        let snapshot = timing.snapshot();
        assert_eq!((snapshot.missed, snapshot.anomalies), (0, 1));
    }

    #[test]
    fn picks_up_after_the_clock_moves_back() {
        let timing = LoopTiming::new();
        let mut recorder = timing.recorder().unwrap();
        recorder.record(tick(5_000, 0, false));
        recorder.record(tick(1_000, 0, false));
        recorder.record(tick(2_000, 0, false));
        recorder.record(tick(3_000, 0, false));
        let snapshot = timing.snapshot();
        assert_eq!((snapshot.missed, snapshot.anomalies), (0, 2));
    }

    #[test]
    fn reads_the_latest_attitude() {
        let shared = SharedAttitude::new();
        assert_eq!(shared.read().attitude, Attitude::default());
        let mut writer = shared.writer().unwrap();
        let attitude = Attitude {
            roll: 0.1,
            pitch: -0.2,
            yaw: 3.0,
        };
        writer.write(Attitude::default());
        writer.write(attitude);
        assert_eq!(
            shared.read(),
            Published {
                attitude,
                updates: 2
            }
        );
    }

    #[test]
    fn gives_up_while_a_write_is_under_way() {
        let shared = SharedAttitude::new();
        let mut writer = shared.writer().unwrap();
        let attitude = Attitude {
            roll: 0.1,
            pitch: -0.2,
            yaw: 3.0,
        };
        writer.write(attitude);
        let published = Published {
            attitude,
            updates: 1,
        };
        assert_eq!(shared.try_read(), Some(published));

        // A writer stopped between its two counts leaves the count odd.
        shared.sequence.store(3, Relaxed);
        assert_eq!(shared.try_read(), None);
        shared.sequence.store(2, Relaxed);
        assert_eq!(shared.try_read(), Some(published));
    }

    #[test]
    fn keeps_the_last_good_attitude() {
        let shared = SharedAttitude::new();
        let mut writer = shared.writer().unwrap();
        let mut imu = ModelImu::new(Errors::TYPICAL, 1);
        let mut filter = ComplementaryFilter::new(0.5);
        update_attitude(&mut filter, &imu.read(), &mut writer);
        let good = shared.read().attitude;

        // NaN gravity spoils the blend and the measurement, so two in a row
        // are one reset.
        for _ in 0..2 {
            let mut bad = imu.read();
            bad.accel[0] = f32::NAN;
            update_attitude(&mut filter, &bad, &mut writer);
            assert_eq!(shared.read().attitude, good);
            assert_eq!(shared.updates(), 1);
            assert_eq!(shared.resets(), 1);
        }

        update_attitude(&mut filter, &imu.read(), &mut writer);
        let recovered = shared.read().attitude;
        assert!(recovered.is_finite() && recovered != good);
        assert_eq!(shared.updates(), 2);
        assert_eq!(shared.resets(), 1);
    }

    /// One tick of a run the recorder should count exactly.
    #[derive(Clone, Debug)]
    struct Step {
        /// Whole periods since the last release. Above one, update events
        /// were lost.
        periods: u32,
        latency: u32,
        overran: bool,
    }

    fn step() -> impl Strategy<Value = Step> {
        (1..=4u32, 0..PERIOD.get(), any::<bool>()).prop_map(|(periods, latency, overran)| Step {
            periods,
            latency,
            overran,
        })
    }

    /// When a tick released at `release_us` with this latency starts.
    fn started(release_us: u32, latency: u32) -> u32 {
        release_us.wrapping_add(latency * PERIOD_US / PERIOD)
    }

    proptest! {
        #[test]
        fn counts_every_tick_lost_and_late(
            first_us in any::<u32>(),
            first_latency in 0..PERIOD.get(),
            steps in vec(step(), 0..64),
        ) {
            let timing = LoopTiming::new();
            let mut recorder = timing.recorder().unwrap();
            recorder.record(tick(started(first_us, first_latency), first_latency, false));

            let mut expected = Snapshot { ticks: 1, ..Snapshot::default() };
            let (mut release_us, mut last_latency) = (first_us, first_latency);
            for step in &steps {
                release_us = release_us.wrapping_add(step.periods * PERIOD_US);
                recorder.record(tick(started(release_us, step.latency), step.latency, step.overran));
                expected.ticks += 1;
                expected.overruns += u32::from(step.overran);
                expected.missed += step.periods - 1;
                if step.periods == 1 {
                    expected.max_jitter = expected.max_jitter.max(step.latency.abs_diff(last_latency));
                }
                last_latency = step.latency;
            }
            prop_assert_eq!(timing.snapshot(), expected);
        }

        #[test]
        fn sets_aside_a_release_before_the_last(
            first_us in any::<u32>(),
            back_us in 1..=i32::MAX as u32,
            latency in 0..PERIOD.get(),
        ) {
            let timing = LoopTiming::new();
            let mut recorder = timing.recorder().unwrap();
            recorder.record(tick(first_us, 0, false));
            recorder.record(tick(started(first_us.wrapping_sub(back_us), latency), latency, false));
            recorder.record(tick(first_us.wrapping_add(PERIOD_US), 0, false));
            let snapshot = timing.snapshot();
            prop_assert_eq!(snapshot, Snapshot { ticks: 3, anomalies: 1, ..Snapshot::default() });
        }

        #[test]
        fn reads_back_every_bit_written(writes in vec(any::<[u32; 3]>(), 1..32)) {
            let shared = SharedAttitude::new();
            let mut writer = shared.writer().unwrap();
            for &[roll, pitch, yaw] in &writes {
                writer.write(Attitude {
                    roll: f32::from_bits(roll),
                    pitch: f32::from_bits(pitch),
                    yaw: f32::from_bits(yaw),
                });
            }
            let read = shared.read().attitude;
            let bits = [read.roll, read.pitch, read.yaw].map(f32::to_bits);
            prop_assert_eq!(&bits, writes.last().unwrap());
            prop_assert_eq!(shared.updates() as usize, writes.len());
        }

        #[test]
        fn publishes_only_finite_attitudes(
            seed in any::<u32>(),
            spoilt in vec(prop_oneof![3 => Just(None), 1 => (0..3usize, 0..3usize).prop_map(Some)], 1..256),
        ) {
            let shared = SharedAttitude::new();
            let mut writer = shared.writer().unwrap();
            let mut imu = ModelImu::new(Errors::TYPICAL, seed);
            let mut filter = ComplementaryFilter::new(0.5);

            // The filter blends only from a finite estimate. A NaN gyro spoils
            // the blend but not a measurement, and any other NaN spoils both.
            let (mut estimating, mut updates, mut resets) = (false, 0, 0);
            for &nan in &spoilt {
                let mut reading = imu.read();
                let finite = match nan {
                    None => true,
                    Some((sensor, axis)) => {
                        [&mut reading.accel, &mut reading.gyro, &mut reading.mag][sensor][axis] = f32::NAN;
                        sensor == 1 && !estimating
                    }
                };
                update_attitude(&mut filter, &reading, &mut writer);
                resets += u32::from(estimating && !finite);
                updates += u32::from(finite);
                estimating = finite;
                prop_assert!(shared.read().attitude.is_finite());
            }
            prop_assert_eq!(shared.updates(), updates);
            prop_assert_eq!(shared.resets(), resets);
        }
    }

    #[test]
    fn hands_out_one_attitude_writer() {
        let shared = SharedAttitude::new();
        let writer = shared.writer();
        assert!(writer.is_some());
        assert!(shared.writer().is_none());
    }

    #[test]
    fn never_reads_a_torn_attitude() {
        let shared = SharedAttitude::new();
        let mut writer = shared.writer().unwrap();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                for n in 0..200_000u32 {
                    let angle = n as f32;
                    writer.write(Attitude {
                        roll: angle,
                        pitch: angle,
                        yaw: angle,
                    });
                }
            });
            for _ in 0..200_000 {
                let read = shared.read();
                for Published { attitude, updates } in
                    [Some(read), shared.try_read()].into_iter().flatten()
                {
                    assert_eq!(attitude.roll, attitude.pitch);
                    assert_eq!(attitude.roll, attitude.yaw);
                    assert_eq!(attitude.roll, updates.saturating_sub(1) as f32);
                }
            }
        });
    }

    #[test]
    fn copes_with_the_clock_wrapping() {
        let timing = LoopTiming::new();
        let mut recorder = timing.recorder().unwrap();
        recorder.record(tick(u32::MAX - 499, 0, false));
        recorder.record(tick(500, 0, false));
        assert_eq!(timing.snapshot().missed, 0);
    }
}
