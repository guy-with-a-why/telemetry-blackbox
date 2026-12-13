//! Drills that break the firmware on purpose. Each drill sits behind a cargo
//! feature that's off by default, and the Discovery's blue button starts the
//! drill.

use embassy_stm32::gpio::Input;
use embassy_time::Timer;

/// Returns once the blue button is down, polling every 10 ms.
pub async fn wait_for_button(button: &Input<'_>) {
    while button.is_low() {
        Timer::after_millis(10).await;
    }
}

/// Dives down the stack with interrupts masked, leaving 16 bytes of `0xAA` in
/// each frame. If the stack starts above `target`, the dive stops at the first
/// frame below it. Otherwise only the end of the stack stops it.
#[cfg(feature = "stack-drill")]
pub fn dive_past(target: *const u8) {
    cortex_m::interrupt::free(|_| {
        let start = core::hint::black_box(0_u8);
        let above = (&raw const start).addr() > target.addr();
        descend(target.addr(), above);
    });
}

#[cfg(feature = "stack-drill")]
#[inline(never)]
fn descend(target: usize, stop_below: bool) {
    let mut fill = [0xAA_u8; 16];
    let here = core::hint::black_box(&mut fill).as_ptr().addr();
    if !(stop_below && here < target) {
        descend(target, stop_below);
    }
    // Using the frame after the call keeps the recursion from becoming a loop.
    core::hint::black_box(&mut fill);
}
