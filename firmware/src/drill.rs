//! Drills that break the firmware on purpose. Each sits behind a cargo
//! feature that's off by default, and the Discovery's blue button starts it.

use embassy_stm32::gpio::Input;
use embassy_time::Timer;

/// Returns once the blue button is down. It polls every 10 ms.
pub async fn wait_for_button(button: &Input<'_>) {
    while button.is_low() {
        Timer::after_millis(10).await;
    }
}

/// Runs the drills this build has. Each that stops the firmware stops it
/// there, so with several only the first runs.
pub fn run() {
    #[cfg(feature = "stack-drill")]
    dive();
    #[cfg(feature = "fault-drill")]
    fault();
    #[cfg(feature = "panic-drill")]
    panic_now();
    #[cfg(feature = "stall-drill")]
    stall();
}

/// Runs an undefined instruction, which faults.
#[cfg(feature = "fault-drill")]
fn fault() {
    cortex_m::asm::udf();
}

/// Enters a critical section that never ends, so TIM3 never runs again and
/// nothing feeds the watchdog.
#[cfg(feature = "stall-drill")]
fn stall() {
    cortex_m::interrupt::free(|_| {
        loop {
            cortex_m::asm::nop();
        }
    });
}

#[cfg(feature = "panic-drill")]
fn panic_now() {
    panic!("the panic drill");
}

/// Dives down the stack with interrupts masked, leaving 16 bytes of `0xAA` in
/// each frame, until the guard stops it.
#[cfg(feature = "stack-drill")]
fn dive() {
    cortex_m::interrupt::free(|_| descend());
}

#[cfg(feature = "stack-drill")]
#[inline(never)]
fn descend() {
    let mut fill = [0xAA_u8; 16];
    // The compiler can't see that this is always true, so the recursion has no
    // end it can prove.
    if core::hint::black_box(true) {
        descend();
    }
    // Using the frame after the call keeps the recursion from becoming a loop.
    core::hint::black_box(&mut fill);
}
