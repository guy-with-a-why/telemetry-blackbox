//! Firmware for the STM32F407VG.

#![no_std]
#![no_main]

use core::cell::RefCell;

use cortex_m::interrupt::Mutex;
use embassy_stm32::gpio::{Level, Output, Speed};
use embassy_stm32::interrupt::{self, InterruptExt, Priority};
use embassy_stm32::peripherals::{TIM3, TIM5};
use embassy_stm32::time::Hertz;
use embassy_stm32::timer::low_level::{RoundTo, Timer};
use firmware::{LOOP_HZ, LoopTiming, Recorder, Tick};
use panic_halt as _;

/// The loop's timing, for telemetry to read. Only the control loop's
/// recorder writes it. The name isn't mangled, so Renode's monitor can find it.
#[expect(unsafe_code, reason = "no_mangle is unsafe if two symbols clash")]
#[unsafe(no_mangle)]
static LOOP_TIMING: LoopTiming = LoopTiming::new();

/// What the control loop owns. The timer interrupt takes it once at start-up.
struct ControlLoop {
    timer: Timer<'static, TIM3>,
    /// Counts of TIM3 in one period.
    period: u32,
    /// A free-running microsecond clock that needs no interrupt.
    clock: Timer<'static, TIM5>,
    led: Output<'static>,
    /// The only writer of `LOOP_TIMING`.
    recorder: Recorder<'static>,
}

static CONTROL_LOOP: Mutex<RefCell<Option<ControlLoop>>> = Mutex::new(RefCell::new(None));

#[embassy_executor::main]
async fn main(_spawner: embassy_executor::Spawner) {
    // The default clocks run the core from the 16 MHz internal oscillator.
    let mut config = embassy_stm32::Config::default();
    // DMA would share the loop's priority by default, so it waits a level below.
    config.dma_interrupt_priority = Priority::P1;
    let p = embassy_stm32::init(config);

    // The Discovery board's green LED is on PD12.
    let led = Output::new(p.PD12, Level::Low, Speed::Low);

    // TIM3 overflows once a millisecond. The prescaler comes from the real
    // timer clock, so changing the clocks keeps the rate.
    let timer = Timer::new(p.TIM3);
    timer.set_frequency(Hertz(LOOP_HZ), RoundTo::Slower);
    timer.generate_update_event();
    let period = u32::from(timer.regs_core().arr().read().arr()) + 1;

    // TIM5 is 32-bit and counts microseconds for 71 minutes before it wraps.
    // embassy-time can't do this job: its clock relies on TIM2's interrupt,
    // which a loop that overruns at P0 starves.
    let mut clock = Timer::new(p.TIM5);
    clock.set_tick_freq(Hertz(1_000_000));
    clock.regs_gp32().arr().write_value(u32::MAX);
    clock.start();
    timer.enable_update_interrupt(true);
    // The NVIC line is still masked, so the first update waits for the
    // hand-off below.
    timer.start();

    let recorder = LOOP_TIMING
        .recorder()
        .expect("nothing takes the recorder before main");

    cortex_m::interrupt::free(|cs| {
        CONTROL_LOOP.borrow(cs).replace(Some(ControlLoop {
            timer,
            period,
            clock,
            led,
            recorder,
        }));
    });

    // The loop's deadline outranks every other interrupt. embassy-time's TIM2
    // starts at the same top priority, so it moves a level down. A critical
    // section still masks P0, so embassy's TIM2 handler and any
    // CriticalSectionRawMutex channel set the floor for jitter. Keep them
    // short.
    interrupt::TIM2.set_priority(Priority::P1);
    interrupt::TIM3.set_priority(Priority::P0);
    #[expect(unsafe_code, reason = "unmasking can break a critical section")]
    // SAFETY: called outside any critical section, and CONTROL_LOOP is
    // already Some.
    unsafe {
        interrupt::TIM3.enable();
    }

    // From here the interrupt runs the loop, and the executor sleeps until
    // other tasks have work.
}

/// One tick of the control loop.
#[cortex_m_rt::interrupt]
fn TIM3() {
    cortex_m::interrupt::free(|cs| {
        let mut control = CONTROL_LOOP.borrow(cs).borrow_mut();
        let Some(control) = control.as_mut() else {
            // Nothing can clear the update flag, so stop the interrupt
            // re-entering forever.
            interrupt::TIM3.disable();
            return;
        };
        let regs = control.timer.regs_core();

        // How far the timer has counted since its update event: the time this
        // tick waited to start.
        let latency = u32::from(regs.cnt().read().cnt());
        // TIM3's count wraps each period, but TIM5's runs on, so it shows a
        // tick that started more than a period late.
        let start_us = control.clock.regs_gp32().cnt().read();
        control.timer.clear_update_interrupt();

        // The work of the loop goes here. For now it blinks the LED at 1 Hz.
        if control.recorder.ticks().is_multiple_of(LOOP_HZ / 2) {
            control.led.toggle();
        }

        // If the timer has overflowed again, this tick missed its deadline.
        let overran = regs.sr().read().uif();
        control.recorder.record(Tick {
            start_us,
            latency,
            period: control.period,
            overran,
        });
    });
}
