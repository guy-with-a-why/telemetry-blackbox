//! Every way the firmware can stop saves why to the fault record, then resets
//! the chip. Nothing halts.

use core::panic::PanicInfo;

use cortex_m::peripheral::SCB;
use firmware::guard::guard_top;
use firmware::record::{Context, Fault, PanicSite, frame_readable};

use crate::{_stack_end, _stack_start, ATTITUDE, FAULT_RECORD, LOOP_TIMING};

/// Bytes of the stack the fault handlers run on.
const FAULT_STACK_BYTES: usize = 1024;

/// The fault handlers' own stack, in words of 8 bytes so it's 8-aligned. The
/// main stack may have overflowed into the guard, and it holds the frame the
/// handlers read, so they run here.
static mut FAULT_STACK: [u64; FAULT_STACK_BYTES / 8] = [0; FAULT_STACK_BYTES / 8];

#[expect(unsafe_code, reason = "naked functions and their exports are unsafe")]
mod vectors {
    use core::arch::naked_asm;

    use super::{FAULT_STACK, FAULT_STACK_BYTES, save_fault};

    /// `FPCCR`. Bit 0, `LSPACT`, is set while a lazy save of the FP registers
    /// is still pending, with `FPCAR` pointing into the stack that faulted.
    const FPCCR: u32 = 0xE000_EF34;

    /// Defines a vector that drops any pending lazy FP save, moves to the fault
    /// stack before any Rust runs, and hands `save_fault` the stack pointer the
    /// core stacked its frame at.
    macro_rules! fault_entry {
        ($(#[$doc:meta])* $name:ident, $symbol:literal) => {
            $(#[$doc])*
            #[unsafe(naked)]
            #[unsafe(export_name = $symbol)]
            unsafe extern "C" fn $name() -> ! {
                naked_asm!(
                    "mrs r0, msp",
                    "ldr r1, ={fpccr}",
                    "ldr r2, [r1]",
                    "bic r2, r2, #1",
                    "str r2, [r1]",
                    "ldr r1, ={stack}",
                    "add.w r1, r1, #{bytes}",
                    "msr msp, r1",
                    "b {save}",
                    stack = sym FAULT_STACK,
                    bytes = const FAULT_STACK_BYTES,
                    save = sym save_fault,
                    fpccr = const FPCCR,
                );
            }
        };
    }

    fault_entry!(
        /// The HardFault vector.
        hard_fault,
        "HardFault"
    );
    fault_entry!(
        /// The vector of every exception and interrupt with no handler of its
        /// own: NMI, SVCall, PendSV, SysTick and the interrupts.
        default_handler,
        "DefaultHandler"
    );
}

/// Saves the fault registers, the stacked frame if it can be read and what the
/// loop had done, then resets.
extern "C" fn save_fault(sp: u32) -> ! {
    #[expect(unsafe_code, reason = "dereferencing the SCB's address")]
    // SAFETY: the SCB is always mapped, and reading these registers changes
    // nothing.
    let scb = unsafe { &*SCB::PTR };
    let cfsr = scb.cfsr.read();
    let stack =
        guard_top((&raw const _stack_end).addr() as u32)..(&raw const _stack_start).addr() as u32;
    let frame = frame_readable(sp, cfsr, stack).then(|| {
        let words = sp as *const u32;
        #[expect(unsafe_code, reason = "reading the stacked frame")]
        // SAFETY: frame_readable checked all eight words sit inside the stack.
        // PC is the seventh word, LR the sixth and xPSR the eighth.
        unsafe {
            [6, 5, 7].map(|i| words.add(i).read_volatile())
        }
    });
    let fault = Fault {
        exception: scb.icsr.read() & 0x1FF,
        cfsr,
        hfsr: scb.hfsr.read(),
        mmfar: scb.mmfar.read(),
        bfar: scb.bfar.read(),
        sp,
        frame,
    };
    FAULT_RECORD.save_fault(&fault, &context());
    SCB::sys_reset()
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    cortex_m::interrupt::disable();
    let site = info.location().map_or(PanicSite::new("", 0, 0), |at| {
        PanicSite::new(at.file(), at.line(), at.column())
    });
    FAULT_RECORD.save_panic(&site, &context());
    SCB::sys_reset()
}

/// What the loop had done. Neither read waits, so a handler that stopped the
/// loop mid-write still returns.
fn context() -> Context {
    Context {
        ticks: LOOP_TIMING.snapshot().ticks,
        attitude: ATTITUDE.try_read(),
    }
}
