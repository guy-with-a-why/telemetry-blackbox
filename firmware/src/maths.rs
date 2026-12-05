//! Float maths for the board's single-precision FPU.
//!
//! Sine and cosine call micromath through its trait, so the host tests run the
//! same maths as the board, not std's.

pub use libm::{atan2f, remainderf, sqrtf};
use micromath::F32Ext;

/// The largest error micromath gives for a sine or cosine.
#[cfg(test)]
pub const TRIG_ERROR: f32 = 0.002;

pub fn sinf(x: f32) -> f32 {
    F32Ext::sin(x)
}

pub fn cosf(x: f32) -> f32 {
    F32Ext::cos(x)
}
