//! Firmware for the STM32F407VG.

#![no_std]
#![no_main]

use core::cell::Cell;
use core::num::NonZeroU32;

use cortex_m::interrupt::Mutex;
#[cfg(feature = "drill")]
use embassy_stm32::gpio::{Input, Pull};
use embassy_stm32::gpio::{Level, Output, Speed};
use embassy_stm32::interrupt::{self, InterruptExt, Priority};
use embassy_stm32::peripherals::{IWDG, TIM3, TIM5};
use embassy_stm32::time::Hertz;
use embassy_stm32::timer::low_level::{RoundTo, Timer};
use embassy_stm32::wdg::IndependentWatchdog;
use firmware::filter::ComplementaryFilter;
use firmware::guard::{GUARD_ATTRIBUTES, MPU_ENABLE, guard_base};
use firmware::imu::{Errors, Imu, ModelImu};
use firmware::record::{BootReport, FaultRecord};
use firmware::{
    AttitudeWriter, LOOP_HZ, LoopTiming, Recorder, SharedAttitude, Tick, update_attitude,
};

#[cfg(feature = "drill")]
mod drill;
mod failure;

/// The loop's timing, for telemetry to read. Only the control loop's
/// recorder writes it. The name isn't mangled, so Renode's monitor can find it.
#[expect(unsafe_code, reason = "no_mangle is unsafe if two symbols clash")]
#[unsafe(no_mangle)]
static LOOP_TIMING: LoopTiming = LoopTiming::new();

/// The control loop's latest attitude, for telemetry to read. Unmangled, like
/// `LOOP_TIMING`.
#[expect(unsafe_code, reason = "no_mangle is unsafe if two symbols clash")]
#[unsafe(no_mangle)]
static ATTITUDE: SharedAttitude = SharedAttitude::new();

#[expect(unsafe_code, reason = "the linker, not Rust, places the record")]
unsafe extern "C" {
    /// Why the last run stopped. memory.x puts the record at the start of CCM
    /// RAM, outside the image, so start-up, a reset and loading the image all
    /// leave the record alone. Only boot and the fault and panic handlers
    /// write the record.
    #[link_name = "__fault_record"]
    safe static FAULT_RECORD: FaultRecord;
}

// memory.x gives the record exactly this many bytes.
const _: () = assert!(size_of::<FaultRecord>() == 104);

#[expect(unsafe_code, reason = "the linker, not Rust, defines these")]
unsafe extern "C" {
    /// The lowest address the stack may use. Under flip-link that's the start
    /// of RAM. Zero-sized, because only the address is used and the guard
    /// makes the byte there unreadable.
    safe static _stack_end: [u8; 0];
    /// The stack's top, where the stack starts. Zero-sized, like `_stack_end`.
    safe static _stack_start: [u8; 0];
}

/// What boot found in `FAULT_RECORD` and `RCC_CSR`, for telemetry to send.
/// Unmangled, like `LOOP_TIMING`.
#[expect(unsafe_code, reason = "no_mangle is unsafe if two symbols clash")]
#[unsafe(no_mangle)]
static BOOT: BootReport = BootReport::new();

/// `RCC_CSR`'s reset flags: low-power, window watchdog, independent watchdog,
/// software, power-on, pin and brown-out.
const RESET_FLAGS: u32 = 0xFE00_0000;

/// The watchdog resets the chip if the loop stops feeding it for this long, in
/// microseconds: 100 ticks. Its own oscillator is far less precise than the
/// loop's, so the margin is wide.
const WATCHDOG_TIMEOUT_US: u32 = 100_000;

/// The filter trusts the gyro over this long, in seconds.
const TIME_CONSTANT_S: f32 = 0.5;

/// What the control loop owns. TIM3 takes it once, before its first tick.
struct ControlLoop {
    timer: Timer<'static, TIM3>,
    /// Counts of TIM3 in one period.
    period: NonZeroU32,
    /// A free-running microsecond clock that needs no interrupt.
    clock: Timer<'static, TIM5>,
    led: Output<'static>,
    /// The only writer of `LOOP_TIMING`.
    recorder: Recorder<'static>,
    imu: ModelImu,
    filter: ComplementaryFilter,
    /// The only writer of `ATTITUDE`.
    attitude: AttitudeWriter<'static>,
    /// Running since boot. The loop feeds it once a tick.
    watchdog: IndependentWatchdog<'static, IWDG>,
}

/// Carries the control loop from `main` to TIM3. It's empty once TIM3 has
/// taken it.
static HANDOFF: Mutex<Cell<Option<ControlLoop>>> = Mutex::new(Cell::new(None));

#[embassy_executor::main]
async fn main(_spawner: embassy_executor::Spawner) {
    let core =
        cortex_m::Peripherals::take().expect("nothing takes the core peripherals before main");
    guard_stack(&core.MPU);
    read_last_stop();

    // The default clocks run the core from the 16 MHz internal oscillator.
    let mut config = embassy_stm32::Config::default();
    // DMA would share the loop's priority by default, so it waits a level below.
    config.dma_interrupt_priority = Priority::P1;
    let p = embassy_stm32::init(config);

    // From here a hang resets the chip, before the loop's first tick too.
    let mut watchdog = IndependentWatchdog::new(p.IWDG, WATCHDOG_TIMEOUT_US);
    watchdog.unleash();

    // The Discovery board's green LED is on PD12.
    let led = Output::new(p.PD12, Level::Low, Speed::Low);

    // TIM3 overflows once a millisecond. The prescaler comes from the real
    // timer clock, so changing the clocks keeps the rate.
    let timer = Timer::new(p.TIM3);
    timer.set_frequency(Hertz(LOOP_HZ), RoundTo::Slower);
    timer.generate_update_event();
    let period = NonZeroU32::MIN.saturating_add(u32::from(timer.regs_core().arr().read().arr()));

    // TIM5 is 32-bit and counts microseconds for 71 minutes before it wraps.
    // embassy-time can't do this job: its clock relies on TIM2's interrupt,
    // which a loop that overruns at P0 starves.
    let mut clock = Timer::new(p.TIM5);
    clock.set_tick_freq(Hertz(1_000_000));
    clock.regs_gp32().arr().write_value(u32::MAX);
    clock.start();
    // TIM3 stays stopped until its interrupt holds the loop, so no tick waits
    // on the hand-off.
    timer.enable_update_interrupt(true);

    let recorder = LOOP_TIMING
        .recorder()
        .expect("nothing takes the recorder before main");
    let attitude = ATTITUDE
        .writer()
        .expect("nothing takes the attitude writer before main");

    cortex_m::interrupt::free(|cs| {
        HANDOFF.borrow(cs).set(Some(ControlLoop {
            timer,
            period,
            clock,
            led,
            recorder,
            imu: ModelImu::new(Errors::TYPICAL, 1),
            filter: ComplementaryFilter::new(TIME_CONSTANT_S),
            attitude,
            watchdog,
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
    // SAFETY: called outside any critical section, and HANDOFF is already
    // Some.
    unsafe {
        interrupt::TIM3.enable();
    }
    // Enter TIM3 once now, to take the loop and start its timer.
    interrupt::TIM3.pend();

    // From here the interrupt runs the loop, and the executor sleeps until
    // other tasks have work.

    #[cfg(feature = "drill")]
    {
        let button = Input::new(p.PA0, Pull::Down);
        drill::wait_for_button(&button).await;
        drill::run();
    }
}

/// Puts a no-access MPU region at the bottom of the stack, so an overflow
/// faults before leaving the stack.
fn guard_stack(mpu: &cortex_m::peripheral::MPU) {
    let base = guard_base((&raw const _stack_end).addr() as u32);
    #[expect(unsafe_code, reason = "a wrong MPU region can fault any access")]
    // SAFETY: region 0 covers only the bottom of the stack, and the default
    // map stays behind region 0 for everything else.
    unsafe {
        mpu.rnr.write(0);
        mpu.rbar.write(base);
        mpu.rasr.write(GUARD_ATTRIBUTES);
        mpu.ctrl.write(MPU_ENABLE);
    }
    cortex_m::asm::dsb();
    cortex_m::asm::isb();
}

/// Publishes why the last run stopped, clears the reset flags and marks this
/// run as running.
fn read_last_stop() {
    let rcc = embassy_stm32::pac::RCC;
    let reset_flags = rcc.csr().read().0 & RESET_FLAGS;
    rcc.csr().modify(|w| w.set_rmvf(true));
    let (stop, record) = FAULT_RECORD.read();
    BOOT.publish(&stop, reset_flags, &record);
    FAULT_RECORD.mark_running();
}

/// One tick of the control loop.
#[cortex_m_rt::interrupt]
fn TIM3() {
    // Only this handler can name it, so each tick gets it without a lock.
    static mut CONTROL: Option<ControlLoop> = None;

    let control = match CONTROL {
        Some(control) => control,
        None => {
            take_control(CONTROL);
            return;
        }
    };
    let regs = control.timer.regs_core();

    // An entry with no update event, such as a second pend, isn't a tick. It
    // leaves before reading the counts, so an overflow can't land mid-read.
    if !regs.sr().read().uif() {
        return;
    }
    // How far the timer has counted since its update event: the time this
    // tick waited to start.
    let latency = u32::from(regs.cnt().read().cnt());
    // TIM3's count wraps each period, but TIM5's runs on, so it shows a tick
    // that started more than a period late.
    let start_us = control.clock.regs_gp32().cnt().read();
    // A flag clears when written 0 and ignores a 1, so one write clears UIF
    // alone.
    regs.sr().write(|w| {
        w.0 = !0;
        w.set_uif(false);
    });

    update_attitude(
        &mut control.filter,
        &control.imu.read(),
        &mut control.attitude,
    );

    // The LED blinks at 1 Hz to show the loop is alive.
    if control.recorder.ticks().is_multiple_of(LOOP_HZ / 2) {
        control.led.toggle();
    }

    control.watchdog.pet();

    // If the timer has overflowed again, this tick missed its deadline.
    let overran = regs.sr().read().uif();
    control.recorder.record(Tick {
        start_us,
        latency,
        period: control.period,
        overran,
    });
}

/// Takes the loop from `main` and starts its timer. `main`
/// enters TIM3 once for this before the timer counts, so it's the only
/// critical section the loop runs.
fn take_control(slot: &mut Option<ControlLoop>) {
    let Some(control) = cortex_m::interrupt::free(|cs| HANDOFF.borrow(cs).take()) else {
        // There's no loop to run, so stop the interrupt. Nothing feeds the
        // watchdog, so it resets the chip.
        interrupt::TIM3.disable();
        return;
    };
    control.timer.start();
    *slot = Some(control);
}
