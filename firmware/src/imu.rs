//! A modelled IMU on the board, flying a fixed manoeuvre.
//!
//! The body frame points forward, right and down, and the navigation frame
//! north, east and down. Attitude is yaw, then pitch, then roll. Readings use
//! the units MAVLink's `HIGHRES_IMU` carries.

use core::f32::consts::TAU;

use crate::maths::{cosf, remainderf, sinf};
use crate::{Attitude, LOOP_HZ};

/// Seconds between two readings, one per tick.
pub const DT: f32 = 1.0 / LOOP_HZ as f32;

/// Standard gravity, in m/s².
pub const GRAVITY: f32 = 9.806_65;

/// The Earth's field in the navigation frame, in gauss. 0.49 G at a dip of 66°
/// with no declination, as over southern England.
pub const EARTH_FIELD: [f32; 3] = [0.199_3, 0.0, 0.447_6];

/// One reading from an IMU, in the body frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Reading {
    /// Specific force, in m/s². A level board at rest reads `-GRAVITY` on z.
    pub accel: [f32; 3],
    /// Angular rate, in rad/s.
    pub gyro: [f32; 3],
    /// Magnetic field, in gauss.
    pub mag: [f32; 3],
}

/// Anything that gives one reading per tick.
pub trait Imu {
    fn read(&mut self) -> Reading;
}

/// How far a sensor strays from the truth.
#[derive(Clone, Copy, Debug)]
pub struct Errors {
    /// A constant offset on each gyro axis, in rad/s.
    pub gyro_bias: [f32; 3],
    /// The largest noise on one gyro sample, in rad/s.
    pub gyro_noise: f32,
    /// The largest noise on one accelerometer sample, in m/s².
    pub accel_noise: f32,
    /// The largest noise on one magnetometer sample, in gauss.
    pub mag_noise: f32,
}

impl Errors {
    /// A perfect sensor.
    pub const NONE: Self = Self {
        gyro_bias: [0.0; 3],
        gyro_noise: 0.0,
        accel_noise: 0.0,
        mag_noise: 0.0,
    };

    /// An uncalibrated consumer MEMS part: up to 0.6°/s of gyro bias.
    pub const TYPICAL: Self = Self {
        gyro_bias: [0.010, -0.008, 0.005],
        gyro_noise: 0.005,
        accel_noise: 0.05,
        mag_noise: 0.005,
    };
}

/// One axis of the manoeuvre: a sine of this amplitude and period.
struct Swing {
    amplitude: f32,
    /// Radians the sine advances each tick.
    step: f32,
    phase: f32,
}

impl Swing {
    const fn new(amplitude: f32, period_s: f32) -> Self {
        Self {
            amplitude,
            step: TAU * DT / period_s,
            phase: 0.0,
        }
    }

    fn angle(&self) -> f32 {
        self.amplitude * sinf(self.phase)
    }

    fn rate(&self) -> f32 {
        self.amplitude * self.step / DT * cosf(self.phase)
    }

    fn advance(&mut self) {
        self.phase = wrap(self.phase + self.step);
    }
}

/// An IMU on a board that rocks ±30° in roll every 8 s and ±20° in pitch every
/// 11 s, while it turns at 0.2 rad/s. It rotates about the sensor, so the
/// accelerometer feels only gravity.
pub struct ModelImu {
    roll: Swing,
    pitch: Swing,
    yaw: f32,
    errors: Errors,
    noise: XorShift,
}

/// The constant turn rate, in rad/s.
const YAW_RATE: f32 = 0.2;

impl ModelImu {
    /// A model that reads with these errors. The seed fixes the noise, so two
    /// models with the same seed read the same.
    pub fn new(errors: Errors, seed: u32) -> Self {
        Self {
            roll: Swing::new(30f32.to_radians(), 8.0),
            pitch: Swing::new(20f32.to_radians(), 11.0),
            yaw: 0.0,
            errors,
            noise: XorShift::new(seed),
        }
    }

    /// Where the board points now, which the next reading measures.
    pub fn truth(&self) -> Attitude {
        Attitude {
            roll: self.roll.angle(),
            pitch: self.pitch.angle(),
            yaw: self.yaw,
        }
    }

    fn reading(&self) -> Reading {
        let trig = Trig::of(&self.truth());
        let ((sin_roll, cos_roll), (sin_pitch, cos_pitch)) = (trig.roll, trig.pitch);
        let (roll_rate, pitch_rate) = (self.roll.rate(), self.pitch.rate());

        // Euler rates to body rates, for yaw, then pitch, then roll.
        let gyro = [
            roll_rate - YAW_RATE * sin_pitch,
            pitch_rate * cos_roll + YAW_RATE * cos_pitch * sin_roll,
            -pitch_rate * sin_roll + YAW_RATE * cos_pitch * cos_roll,
        ];
        let gravity = trig.to_body([0.0, 0.0, GRAVITY]);
        Reading {
            accel: gravity.map(|g| -g),
            gyro,
            mag: trig.to_body(EARTH_FIELD),
        }
    }
}

impl Imu for ModelImu {
    /// Measures where the board points, then moves it on one tick.
    fn read(&mut self) -> Reading {
        let mut reading = self.reading();
        let errors = self.errors;
        for axis in 0..3 {
            reading.gyro[axis] += errors.gyro_bias[axis] + self.noise.next(errors.gyro_noise);
            reading.accel[axis] += self.noise.next(errors.accel_noise);
            reading.mag[axis] += self.noise.next(errors.mag_noise);
        }

        self.roll.advance();
        self.pitch.advance();
        self.yaw = wrap(self.yaw + YAW_RATE * DT);
        reading
    }
}

/// The sine and cosine of each angle of an attitude.
struct Trig {
    roll: (f32, f32),
    pitch: (f32, f32),
    yaw: (f32, f32),
}

impl Trig {
    fn of(attitude: &Attitude) -> Self {
        let sin_cos = |angle| (sinf(angle), cosf(angle));
        Self {
            roll: sin_cos(attitude.roll),
            pitch: sin_cos(attitude.pitch),
            yaw: sin_cos(attitude.yaw),
        }
    }

    /// Turns a vector in the navigation frame into the body frame.
    fn to_body(&self, [x, y, z]: [f32; 3]) -> [f32; 3] {
        let (sin, cos) = self.yaw;
        let (x, y) = (x * cos + y * sin, y * cos - x * sin);
        let (sin, cos) = self.pitch;
        let (x, z) = (x * cos - z * sin, x * sin + z * cos);
        let (sin, cos) = self.roll;
        let (y, z) = (y * cos + z * sin, z * cos - y * sin);
        [x, y, z]
    }
}

/// Turns a vector in the navigation frame into the body frame.
#[cfg(test)]
pub(crate) fn to_body(attitude: &Attitude, vector: [f32; 3]) -> [f32; 3] {
    Trig::of(attitude).to_body(vector)
}

/// Wraps an angle into -π to π, by as many turns as it takes. An infinite
/// angle gives NaN.
pub fn wrap(angle: f32) -> f32 {
    use core::f32::consts::PI;
    if (-PI..=PI).contains(&angle) {
        angle
    } else {
        remainderf(angle, TAU)
    }
}

/// Marsaglia's xorshift32: fast, small and the same on every target.
struct XorShift(u32);

impl XorShift {
    const fn new(seed: u32) -> Self {
        // Zero is the one state xorshift never leaves.
        Self(if seed == 0 { 1 } else { seed })
    }

    /// A uniform sample from -limit to limit.
    fn next(&mut self, limit: f32) -> f32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        let unit = (x >> 8) as f32 / (1u32 << 24) as f32;
        (2.0 * unit - 1.0) * limit
    }
}

#[cfg(test)]
mod tests {
    use core::f32::consts::PI;

    use proptest::prelude::*;

    use super::*;
    use crate::maths::TRIG_ERROR;

    const EPS: f32 = 1e-5;

    fn close(a: [f32; 3], b: [f32; 3], eps: f32) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < eps)
    }

    fn norm_squared(v: [f32; 3]) -> f32 {
        v.iter().map(|x| x * x).sum()
    }

    fn attitude(roll: f32, pitch: f32, yaw: f32) -> Attitude {
        Attitude { roll, pitch, yaw }
    }

    #[test]
    fn starts_level_facing_north() {
        let mut imu = ModelImu::new(Errors::NONE, 1);
        assert_eq!(imu.truth(), Attitude::default());
        let reading = imu.read();
        assert!(close(reading.accel, [0.0, 0.0, -GRAVITY], EPS));
        assert!(close(reading.mag, EARTH_FIELD, EPS));
        // Both swings start at their fastest.
        let roll_rate = 30f32.to_radians() * TAU / 8.0;
        let pitch_rate = 20f32.to_radians() * TAU / 11.0;
        assert!(close(reading.gyro, [roll_rate, pitch_rate, YAW_RATE], EPS));
    }

    #[test]
    fn feels_gravity_and_the_field_at_full_strength() {
        let mut imu = ModelImu::new(Errors::NONE, 1);
        // Each rotation's sine and cosine can stretch a vector by the trig
        // error, and there are three.
        let stretch = (1.0 + TRIG_ERROR) * (1.0 + TRIG_ERROR) * (1.0 + TRIG_ERROR);
        let limit = stretch * stretch - 1.0;
        for _ in 0..20_000 {
            let reading = imu.read();
            let gravity = norm_squared(reading.accel) / (GRAVITY * GRAVITY);
            let field = norm_squared(reading.mag) / norm_squared(EARTH_FIELD);
            assert!((gravity - 1.0).abs() < limit, "gravity {gravity}");
            assert!((field - 1.0).abs() < limit, "field {field}");
        }
    }

    #[test]
    fn tilts_gravity_into_the_body_frame() {
        let down = [0.0, 0.0, GRAVITY];
        let (half, most) = (GRAVITY / 2.0, GRAVITY * 0.866_025);
        let limit = 2.0 * TRIG_ERROR * GRAVITY;
        // Nose up, gravity pulls back along x.
        let gravity = to_body(&attitude(0.0, 30f32.to_radians(), 1.0), down);
        assert!(close(gravity, [-half, 0.0, most], limit));
        // Right wing down, gravity pulls along y.
        let gravity = to_body(&attitude(30f32.to_radians(), 0.0, -2.0), down);
        assert!(close(gravity, [0.0, half, most], limit));
    }

    #[test]
    fn turns_the_field_with_the_heading() {
        // Facing east, north is off the left wing.
        let field = to_body(
            &attitude(0.0, 0.0, core::f32::consts::FRAC_PI_2),
            EARTH_FIELD,
        );
        assert!(close(field, [0.0, -EARTH_FIELD[0], EARTH_FIELD[2]], EPS));
    }

    #[test]
    fn gyro_integrates_to_the_truth() {
        // A rate is right if summing it over a turn lands on the new heading.
        let mut imu = ModelImu::new(Errors::NONE, 1);
        let mut yaw = 0.0;
        for _ in 0..5_000 {
            let start = imu.truth();
            let [_, q, r] = imu.read().gyro;
            let (sin_roll, cos_roll) = (sinf(start.roll), cosf(start.roll));
            yaw += (q * sin_roll + r * cos_roll) / cosf(start.pitch) * DT;
        }
        assert!((yaw - imu.truth().yaw).abs() < 1e-3);
    }

    #[test]
    fn yaw_wraps_at_pi() {
        let mut imu = ModelImu::new(Errors::NONE, 1);
        // 0.2 rad/s passes π after 15.7 s.
        for _ in 0..16_000 {
            imu.read();
        }
        let yaw = imu.truth().yaw;
        assert!((-core::f32::consts::PI..0.0).contains(&yaw));
    }

    #[test]
    fn adds_bias_and_bounded_noise() {
        let mut ideal = ModelImu::new(Errors::NONE, 7);
        let mut real = ModelImu::new(Errors::TYPICAL, 7);
        let errors = Errors::TYPICAL;
        let mut offset = [0.0f32; 3];
        let n = 10_000;
        for _ in 0..n {
            let (ideal, real) = (ideal.read(), real.read());
            for axis in 0..3 {
                let gyro = real.gyro[axis] - ideal.gyro[axis];
                assert!((gyro - errors.gyro_bias[axis]).abs() <= errors.gyro_noise + EPS);
                assert!((real.accel[axis] - ideal.accel[axis]).abs() <= errors.accel_noise + EPS);
                assert!((real.mag[axis] - ideal.mag[axis]).abs() <= errors.mag_noise + EPS);
                offset[axis] += gyro / n as f32;
            }
        }
        // The noise averages out and leaves the bias.
        assert!(close(offset, errors.gyro_bias, 2e-4));
    }

    #[test]
    fn the_same_seed_reads_the_same() {
        let mut a = ModelImu::new(Errors::TYPICAL, 42);
        let mut b = ModelImu::new(Errors::TYPICAL, 42);
        let mut c = ModelImu::new(Errors::TYPICAL, 43);
        let (a, b, c) = (a.read(), b.read(), c.read());
        assert_eq!(a, b);
        assert_ne!(a, c);
    }

    #[test]
    fn a_zero_seed_still_makes_noise() {
        let mut noise = XorShift::new(0);
        assert_ne!(noise.next(1.0), noise.next(1.0));
    }

    #[test]
    fn wraps_angles_into_range() {
        assert!((wrap(PI + 0.5) - (0.5 - PI)).abs() < EPS);
        assert!((wrap(-PI - 0.5) - (PI - 0.5)).abs() < EPS);
        assert!((wrap(-79.3) - (13.0 * TAU - 79.3)).abs() < EPS);
        assert_eq!(wrap(1.0), 1.0);
    }

    fn finite() -> impl Strategy<Value = f32> {
        any::<f32>().prop_filter("finite", |angle| angle.is_finite())
    }

    proptest! {
        #[test]
        fn wraps_any_finite_angle_into_range(angle in finite()) {
            prop_assert!((-PI..=PI).contains(&wrap(angle)), "{} wraps to {}", angle, wrap(angle));
        }

        #[test]
        fn wraps_by_whole_turns(angle in -1e6f32..1e6) {
            // Below 2²⁰ the difference is exact in f64.
            let turns = (f64::from(angle) - f64::from(wrap(angle))) / f64::from(TAU);
            prop_assert!((turns - turns.round()).abs() < 1e-6, "{} turns", turns);
        }

        #[test]
        fn leaves_an_angle_in_range_alone(angle in -PI..=PI) {
            prop_assert_eq!(wrap(angle), angle);
        }
    }
}
