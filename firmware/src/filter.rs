//! A complementary filter. The gyro follows quick turns, and gravity and the
//! Earth's field pull the estimate back as the gyro drifts.

use crate::Attitude;
use crate::imu::{DT, Reading, wrap};
use crate::maths::{atan2f, cosf, sinf, sqrtf};

/// Estimates attitude from one IMU reading per tick. Pitch must stay well
/// inside ±90°, where roll and yaw are still defined.
pub struct ComplementaryFilter {
    /// The share of the gyro's estimate each tick keeps.
    gain: f32,
    attitude: Option<Attitude>,
    /// Finite estimates lost to a reading. It wraps after 2³².
    resets: u32,
}

impl ComplementaryFilter {
    /// Trusts the gyro over this many seconds, and the accelerometer and
    /// magnetometer beyond.
    pub const fn new(time_constant_s: f32) -> Self {
        Self {
            gain: time_constant_s / (time_constant_s + DT),
            attitude: None,
            resets: 0,
        }
    }

    /// Folds in one reading and returns the new estimate. The first reading,
    /// or the first after a non-finite estimate, sets the attitude outright.
    pub fn update(&mut self, reading: &Reading) -> Attitude {
        let attitude = match self.attitude {
            Some(last) if last.is_finite() => {
                let attitude = self.blend(last, reading);
                if !attitude.is_finite() {
                    self.resets = self.resets.wrapping_add(1);
                }
                attitude
            }
            _ => measure(reading),
        };
        self.attitude = Some(attitude);
        attitude
    }

    /// Finite estimates lost to a reading so far. The next finite reading
    /// starts again from scratch.
    pub fn resets(&self) -> u32 {
        self.resets
    }

    fn blend(&self, last: Attitude, reading: &Reading) -> Attitude {
        let [p, q, r] = reading.gyro;
        let (sin_roll, cos_roll) = (sinf(last.roll), cosf(last.roll));
        let (sin_pitch, cos_pitch) = (sinf(last.pitch), cosf(last.pitch));

        // Body rates to Euler rates, for yaw, then pitch, then roll.
        let across = q * sin_roll + r * cos_roll;
        let roll = last.roll + (p + across * sin_pitch / cos_pitch) * DT;
        let pitch = last.pitch + (q * cos_roll - r * sin_roll) * DT;
        let yaw = last.yaw + across / cos_pitch * DT;

        let (roll_seen, pitch_seen) = tilt(reading.accel);
        let roll = self.mix(roll, roll_seen);
        let pitch = self.mix(pitch, pitch_seen);
        let yaw = self.mix(yaw, heading(reading.mag, roll, pitch));
        Attitude { roll, pitch, yaw }
    }

    /// Moves a predicted angle toward a measured one, the short way round.
    fn mix(&self, predicted: f32, measured: f32) -> f32 {
        wrap(predicted + (1.0 - self.gain) * wrap(measured - predicted))
    }
}

/// The attitude one reading shows on its own, without the gyro.
pub fn measure(reading: &Reading) -> Attitude {
    let (roll, pitch) = tilt(reading.accel);
    Attitude {
        roll,
        pitch,
        yaw: heading(reading.mag, roll, pitch),
    }
}

/// Roll and pitch from the direction of gravity.
fn tilt([x, y, z]: [f32; 3]) -> (f32, f32) {
    (atan2f(-y, -z), atan2f(x, sqrtf(y * y + z * z)))
}

/// Yaw from the field, once roll and pitch are taken out.
fn heading([x, y, z]: [f32; 3], roll: f32, pitch: f32) -> f32 {
    let (sin_roll, cos_roll) = (sinf(roll), cosf(roll));
    let (sin_pitch, cos_pitch) = (sinf(pitch), cosf(pitch));
    let north = x * cos_pitch + (y * sin_roll + z * cos_roll) * sin_pitch;
    let east = y * cos_roll - z * sin_roll;
    atan2f(-east, north)
}

#[cfg(test)]
mod tests {
    use core::f32::consts::PI;

    use proptest::array::uniform3;
    use proptest::collection::vec;
    use proptest::prelude::*;

    use super::*;
    use crate::imu::{EARTH_FIELD, Errors, GRAVITY, Imu, ModelImu, to_body};

    const TIME_CONSTANT_S: f32 = 0.5;

    /// How far one reading's roll or pitch can stray, from the trig error in
    /// making the reading and in measuring it. The worst across ±80° pitch is
    /// 0.0013 rad.
    const TILT_ERROR: f32 = 0.0015;

    /// The same for yaw, which inherits the tilt error. The worst is 0.0045
    /// rad, and it barely moves with pitch.
    const HEADING_ERROR: f32 = 0.0055;

    /// The properties keep pitch inside this, where roll and yaw are defined.
    const MAX_PITCH: f32 = 80f32.to_radians();

    /// A MEMS gyro's usual full scale, 2,000°/s.
    const MAX_RATE: f32 = 2_000f32.to_radians();

    /// Fifteen time constants leave under a millionth of any starting gap,
    /// even on yaw, which waits for roll and pitch to settle.
    const SETTLED: usize = (15.0 * TIME_CONSTANT_S / DT) as usize;

    /// What a perfect IMU reads at rest in this attitude.
    fn still(attitude: Attitude) -> Reading {
        Reading {
            accel: to_body(&attitude, [0.0, 0.0, GRAVITY]).map(|g| -g),
            gyro: [0.0; 3],
            mag: to_body(&attitude, EARTH_FIELD),
        }
    }

    /// The error on each axis, in radians.
    fn errors(estimate: Attitude, truth: Attitude) -> [f32; 3] {
        [
            estimate.roll - truth.roll,
            estimate.pitch - truth.pitch,
            estimate.yaw - truth.yaw,
        ]
        .map(|e| wrap(e).abs())
    }

    /// The largest error on any axis, in radians.
    fn error(estimate: Attitude, truth: Attitude) -> f32 {
        errors(estimate, truth).into_iter().fold(0.0, f32::max)
    }

    /// Whether every axis is as close as one reading can show.
    fn as_measured(estimate: Attitude, truth: Attitude) -> bool {
        let [roll, pitch, yaw] = errors(estimate, truth);
        roll < TILT_ERROR && pitch < TILT_ERROR && yaw < HEADING_ERROR
    }

    fn degrees(roll: f32, pitch: f32, yaw: f32) -> Attitude {
        Attitude {
            roll: roll.to_radians(),
            pitch: pitch.to_radians(),
            yaw: yaw.to_radians(),
        }
    }

    #[test]
    fn reads_level_and_north_at_rest() {
        let mut filter = ComplementaryFilter::new(TIME_CONSTANT_S);
        for _ in 0..1_000 {
            filter.update(&still(Attitude::default()));
        }
        assert!(
            error(
                filter.update(&still(Attitude::default())),
                Attitude::default()
            ) < 1e-6
        );
    }

    #[test]
    fn measures_a_tilted_heading() {
        let truth = degrees(25.0, -15.0, 115.0);
        assert!(as_measured(measure(&still(truth)), truth));
    }

    #[test]
    fn starts_from_the_first_reading() {
        let truth = degrees(-10.0, 5.0, -60.0);
        let mut filter = ComplementaryFilter::new(TIME_CONSTANT_S);
        assert!(as_measured(filter.update(&still(truth)), truth));
    }

    #[test]
    fn settles_on_gravity_over_the_time_constant() {
        let mut filter = ComplementaryFilter::new(TIME_CONSTANT_S);
        filter.update(&still(Attitude::default()));
        // Tilted with no rotation the gyro could see, as a gyro that missed it.
        let tilted = still(degrees(20.0, 0.0, 0.0));
        let ticks = (TIME_CONSTANT_S / DT) as usize;
        let mut roll = 0.0;
        for _ in 0..ticks {
            roll = filter.update(&tilted).roll;
        }
        // One time constant closes 1 - 1/e of the gap.
        let closed = roll / 20f32.to_radians();
        assert!((closed - 0.632).abs() < 0.01, "closed {closed}");
        for _ in 0..4 * ticks {
            roll = filter.update(&tilted).roll;
        }
        assert!((roll / 20f32.to_radians() - 1.0).abs() < 0.01);
    }

    #[test]
    fn holds_gyro_bias_to_a_small_offset() {
        let mut filter = ComplementaryFilter::new(TIME_CONSTANT_S);
        let mut reading = still(Attitude::default());
        let bias = 0.01;
        reading.gyro = [bias; 3];
        // Integrated alone, this bias drifts 0.6 rad in a minute.
        let mut attitude = Attitude::default();
        for _ in 0..60_000 {
            attitude = filter.update(&reading);
        }
        // Roll and pitch settle at the bias times the time constant. At a 66°
        // dip, each radian of tilt error adds 2.2 of heading error.
        let settled = bias * TIME_CONSTANT_S;
        let [roll, pitch, yaw] = errors(attitude, Attitude::default());
        assert!(
            roll < 1.2 * settled && pitch < 1.2 * settled,
            "{roll} {pitch}"
        );
        assert!(yaw < 4.0 * settled, "yaw {yaw}");
    }

    #[test]
    fn mixes_yaw_the_short_way_across_pi() {
        let mut filter = ComplementaryFilter::new(TIME_CONSTANT_S);
        filter.update(&still(degrees(0.0, 0.0, 179.0)));
        let yaw = filter.update(&still(degrees(0.0, 0.0, -179.0))).yaw;
        // A long-way mix would swing toward zero.
        assert!(yaw.abs() > 179f32.to_radians(), "yaw {yaw}");
    }

    #[test]
    fn tracks_the_model_through_the_manoeuvre() {
        let mut imu = ModelImu::new(Errors::TYPICAL, 1);
        let mut filter = ComplementaryFilter::new(TIME_CONSTANT_S);
        let mut worst = [0.0f32; 3];
        // A minute crosses ±π in yaw twice.
        for tick in 0..60_000 {
            let truth = imu.truth();
            let estimate = filter.update(&imu.read());
            if tick > 2_000 {
                let errors = errors(estimate, truth);
                worst = core::array::from_fn(|axis| worst[axis].max(errors[axis]));
            }
        }
        let [roll, pitch, yaw] = worst.map(f32::to_degrees);
        // Yaw inherits the tilt error, scaled up by the dip.
        assert!(roll < 0.5 && pitch < 0.5, "roll {roll}°, pitch {pitch}°");
        assert!(yaw < 1.5, "yaw {yaw}°");
    }

    #[test]
    fn recovers_after_a_bad_reading() {
        let mut filter = ComplementaryFilter::new(TIME_CONSTANT_S);
        let truth = degrees(10.0, 10.0, 10.0);
        filter.update(&still(truth));
        let mut bad = still(truth);
        bad.gyro[0] = f32::NAN;
        assert!(!filter.update(&bad).is_finite());
        assert_eq!(filter.resets(), 1);
        assert!(as_measured(filter.update(&still(truth)), truth));
    }

    #[test]
    fn counts_no_reset_without_an_estimate() {
        let mut filter = ComplementaryFilter::new(TIME_CONSTANT_S);
        let mut bad = still(Attitude::default());
        bad.accel[0] = f32::NAN;
        assert!(!filter.update(&bad).is_finite());
        assert_eq!(filter.resets(), 0);
    }

    #[test]
    fn keeps_angles_in_range() {
        let mut imu = ModelImu::new(Errors::TYPICAL, 9);
        let mut filter = ComplementaryFilter::new(TIME_CONSTANT_S);
        for _ in 0..40_000 {
            let attitude = filter.update(&imu.read());
            for angle in [attitude.roll, attitude.pitch, attitude.yaw] {
                assert!((-PI..=PI).contains(&angle));
            }
        }
    }

    fn attitude() -> impl Strategy<Value = Attitude> {
        (-PI..PI, -MAX_PITCH..=MAX_PITCH, -PI..PI).prop_map(|(roll, pitch, yaw)| Attitude {
            roll,
            pitch,
            yaw,
        })
    }

    proptest! {
        #[test]
        fn measures_any_still_attitude(truth in attitude()) {
            let estimate = measure(&still(truth));
            prop_assert!(as_measured(estimate, truth), "errors {:?}", errors(estimate, truth));
        }

        #[test]
        fn settles_on_any_still_attitude(start in attitude(), truth in attitude()) {
            let mut filter = ComplementaryFilter::new(TIME_CONSTANT_S);
            filter.update(&still(start));
            let reading = still(truth);
            let mut estimate = start;
            for _ in 0..SETTLED {
                estimate = filter.update(&reading);
            }
            prop_assert!(as_measured(estimate, truth), "errors {:?}", errors(estimate, truth));
        }

        #[test]
        fn stays_finite_and_in_range(
            readings in vec((attitude(), uniform3(-MAX_RATE..=MAX_RATE)), 1..256),
        ) {
            let mut filter = ComplementaryFilter::new(TIME_CONSTANT_S);
            for (attitude, gyro) in readings {
                let estimate = filter.update(&Reading { gyro, ..still(attitude) });
                prop_assert!(estimate.is_finite(), "{:?}", estimate);
                for angle in [estimate.roll, estimate.pitch, estimate.yaw] {
                    prop_assert!((-PI..=PI).contains(&angle), "{:?}", estimate);
                }
                // Roll and yaw are undefined near ±90° pitch.
                if estimate.pitch.abs() > MAX_PITCH {
                    break;
                }
            }
        }
    }
}
