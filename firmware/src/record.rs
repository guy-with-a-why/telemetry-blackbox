//! The fault record: why the last run stopped, in RAM that survives a reset.
//!
//! Boot marks the record running. A fault or panic handler writes the cause
//! over that mark, then resets the chip. The next boot reads one of three
//! things:
//!
//! - A cause: the fault or panic, with what the loop had done.
//! - The running mark: the run stopped with no handler. The watchdog, a lockup,
//!   the reset pin or a debug probe reset the chip.
//! - No valid record: the first boot, or RAM that lost power.

use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

use crate::{Attitude, Published};

/// Words in a record, its checksum included.
pub const RECORD_WORDS: usize = 26;

const MAGIC: u32 = 0xB1AC_B0C5;

// Where each part of a record sits, in words.
const KIND: usize = 1;
const TICKS: usize = 2;
const ATTITUDE: usize = 3;
const DETAIL: usize = 8;
const FILE: usize = 17;
/// A fault keeps its exception number where a panic keeps its file name.
const EXCEPTION: usize = FILE;
const CHECKSUM: usize = RECORD_WORDS - 1;

/// Bytes of a panic's file name a record keeps, from the end.
pub const FILE_BYTES: usize = 4 * (CHECKSUM - FILE);

/// Why the last run stopped.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Stop {
    /// No record: the first boot, or RAM that lost power.
    PowerOn,
    /// The run stopped with no handler: the watchdog, a lockup, the reset pin
    /// or a debug probe.
    Unhandled,
    Fault {
        fault: Fault,
        context: Context,
    },
    Panic {
        site: PanicSite,
        context: Context,
    },
}

impl Stop {
    /// A number for telemetry: 0 power-on, 1 unhandled, 2 fault, 3 panic.
    pub fn code(&self) -> u32 {
        match self {
            Stop::PowerOn => 0,
            Stop::Unhandled => RUNNING,
            Stop::Fault { .. } => FAULT,
            Stop::Panic { .. } => PANIC,
        }
    }
}

const RUNNING: u32 = 1;
const FAULT: u32 = 2;
const PANIC: u32 = 3;

/// What the loop had done when the run stopped.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Context {
    pub ticks: u32,
    /// `None` if a write was under way.
    pub attitude: Option<Published>,
}

/// What the core's fault registers and the stacked frame said.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Fault {
    /// The exception that ran: 3 for HardFault. `DefaultHandler` takes the
    /// rest: 2 for NMI, 11 for SVCall, 14 for PendSV, 15 for SysTick and 16
    /// and up for an interrupt with no handler.
    pub exception: u32,
    pub cfsr: u32,
    pub hfsr: u32,
    pub mmfar: u32,
    pub bfar: u32,
    /// The stack pointer when the fault was taken.
    pub sp: u32,
    /// PC, LR and xPSR from the stacked frame, or `None` if the frame sat
    /// outside the stack.
    pub frame: Option<[u32; 3]>,
}

/// `CFSR`'s bits for a fault while the core stacked a frame: `MSTKERR` and
/// `STKERR`.
const STACKING_FAULTS: u32 = (1 << 4) | (1 << 12);

/// Whether the frame the core stacked at `sp` can be read: every word of it
/// inside `stack`, and no fault while the core stacked it.
pub fn frame_readable(sp: u32, cfsr: u32, stack: core::ops::Range<u32>) -> bool {
    sp.is_multiple_of(4)
        && sp >= stack.start
        && sp.checked_add(32).is_some_and(|end| end <= stack.end)
        && cfsr & STACKING_FAULTS == 0
}

/// Where a panic happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PanicSite {
    pub line: u32,
    pub column: u32,
    /// The end of the file name, if the name is longer than [`FILE_BYTES`].
    pub file: [u8; FILE_BYTES],
    pub file_len: u8,
}

impl PanicSite {
    pub fn new(file: &str, line: u32, column: u32) -> Self {
        let tail = &file.as_bytes()[file.len().saturating_sub(FILE_BYTES)..];
        let mut kept = [0; FILE_BYTES];
        kept[..tail.len()].copy_from_slice(tail);
        Self {
            line,
            column,
            file: kept,
            file_len: tail.len() as u8,
        }
    }

    pub fn file(&self) -> &[u8] {
        &self.file[..usize::from(self.file_len)]
    }
}

/// The record itself. Only boot and the fault and panic handlers write it.
#[repr(C)]
pub struct FaultRecord {
    words: [AtomicU32; RECORD_WORDS],
}

impl FaultRecord {
    pub const fn new() -> Self {
        Self {
            words: [const { AtomicU32::new(0) }; RECORD_WORDS],
        }
    }

    /// Why the last run stopped, and the record's words as they were.
    pub fn read(&self) -> (Stop, [u32; RECORD_WORDS]) {
        let words = core::array::from_fn(|i| self.words[i].load(Relaxed));
        (decode(&words), words)
    }

    /// Marks this run as running, so a stop with no handler shows.
    pub fn mark_running(&self) {
        self.store(seal(header(RUNNING, &Context::default())));
    }

    pub fn save_fault(&self, fault: &Fault, context: &Context) {
        let mut words = header(FAULT, context);
        let [pc, lr, xpsr] = fault.frame.unwrap_or_default();
        words[DETAIL..DETAIL + 9].copy_from_slice(&[
            fault.cfsr,
            fault.hfsr,
            fault.mmfar,
            fault.bfar,
            fault.sp,
            u32::from(fault.frame.is_some()),
            pc,
            lr,
            xpsr,
        ]);
        words[EXCEPTION] = fault.exception;
        self.store(seal(words));
    }

    pub fn save_panic(&self, site: &PanicSite, context: &Context) {
        let mut words = header(PANIC, context);
        words[DETAIL..DETAIL + 3].copy_from_slice(&[site.line, site.column, site.file_len.into()]);
        for (word, bytes) in words[FILE..CHECKSUM]
            .iter_mut()
            .zip(site.file.as_chunks::<4>().0)
        {
            *word = u32::from_le_bytes(*bytes);
        }
        self.store(seal(words));
    }

    fn store(&self, words: [u32; RECORD_WORDS]) {
        for (slot, word) in self.words.iter().zip(words) {
            slot.store(word, Relaxed);
        }
    }
}

impl Default for FaultRecord {
    fn default() -> Self {
        Self::new()
    }
}

fn header(kind: u32, context: &Context) -> [u32; RECORD_WORDS] {
    let mut words = [0; RECORD_WORDS];
    words[0] = MAGIC;
    words[KIND] = kind;
    words[TICKS] = context.ticks;
    if let Some(Published { attitude, updates }) = context.attitude {
        words[ATTITUDE..DETAIL].copy_from_slice(&[
            1,
            updates,
            attitude.roll.to_bits(),
            attitude.pitch.to_bits(),
            attitude.yaw.to_bits(),
        ]);
    }
    words
}

fn seal(mut words: [u32; RECORD_WORDS]) -> [u32; RECORD_WORDS] {
    words[CHECKSUM] = checksum(&words[..CHECKSUM]);
    words
}

/// FNV-1a over the words' bytes, little-endian.
fn checksum(words: &[u32]) -> u32 {
    words
        .iter()
        .flat_map(|word| word.to_le_bytes())
        .fold(0x811C_9DC5, |hash, byte| {
            (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
        })
}

fn decode(words: &[u32; RECORD_WORDS]) -> Stop {
    if words[0] != MAGIC || words[CHECKSUM] != checksum(&words[..CHECKSUM]) {
        return Stop::PowerOn;
    }
    let context = Context {
        ticks: words[TICKS],
        attitude: (words[ATTITUDE] == 1).then(|| Published {
            updates: words[ATTITUDE + 1],
            attitude: Attitude {
                roll: f32::from_bits(words[ATTITUDE + 2]),
                pitch: f32::from_bits(words[ATTITUDE + 3]),
                yaw: f32::from_bits(words[ATTITUDE + 4]),
            },
        }),
    };
    let detail = &words[DETAIL..FILE];
    match words[KIND] {
        RUNNING => Stop::Unhandled,
        FAULT => Stop::Fault {
            fault: Fault {
                exception: words[EXCEPTION],
                cfsr: detail[0],
                hfsr: detail[1],
                mmfar: detail[2],
                bfar: detail[3],
                sp: detail[4],
                frame: (detail[5] == 1).then_some([detail[6], detail[7], detail[8]]),
            },
            context,
        },
        PANIC => {
            let mut file = [0; FILE_BYTES];
            for (bytes, word) in file
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(&words[FILE..CHECKSUM])
            {
                *bytes = word.to_le_bytes();
            }
            Stop::Panic {
                site: PanicSite {
                    line: detail[0],
                    column: detail[1],
                    file,
                    file_len: detail[2].min(FILE_BYTES as u32) as u8,
                },
                context,
            }
        }
        _ => Stop::PowerOn,
    }
}

/// What boot found, for telemetry and Renode to read. The fields stay in this
/// order: the stop's code, `RCC_CSR`'s reset flags, then the record's words.
#[repr(C)]
pub struct BootReport {
    stop: AtomicU32,
    reset_flags: AtomicU32,
    record: [AtomicU32; RECORD_WORDS],
}

impl BootReport {
    pub const fn new() -> Self {
        Self {
            stop: AtomicU32::new(0),
            reset_flags: AtomicU32::new(0),
            record: [const { AtomicU32::new(0) }; RECORD_WORDS],
        }
    }

    pub fn publish(&self, stop: &Stop, reset_flags: u32, record: &[u32; RECORD_WORDS]) {
        self.stop.store(stop.code(), Relaxed);
        self.reset_flags.store(reset_flags, Relaxed);
        for (slot, &word) in self.record.iter().zip(record) {
            slot.store(word, Relaxed);
        }
    }

    pub fn stop(&self) -> u32 {
        self.stop.load(Relaxed)
    }

    pub fn reset_flags(&self) -> u32 {
        self.reset_flags.load(Relaxed)
    }
}

impl Default for BootReport {
    fn default() -> Self {
        Self::new()
    }
}

// renode/boot.py reads the report at these offsets.
const _: () = {
    use core::mem::offset_of;
    assert!(offset_of!(BootReport, stop) == 0);
    assert!(offset_of!(BootReport, reset_flags) == 4);
    assert!(offset_of!(BootReport, record) == 8);
};

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn context() -> Context {
        Context {
            ticks: 1_050,
            attitude: Some(Published {
                attitude: Attitude {
                    roll: 0.1,
                    pitch: -0.2,
                    yaw: 3.0,
                },
                updates: 1_050,
            }),
        }
    }

    #[test]
    fn reads_power_on_from_blank_ram() {
        assert_eq!(FaultRecord::new().read().0, Stop::PowerOn);
    }

    #[test]
    fn reads_a_run_that_stopped_with_no_handler() {
        let record = FaultRecord::new();
        record.mark_running();
        assert_eq!(record.read().0, Stop::Unhandled);
    }

    #[test]
    fn keeps_a_fault() {
        let record = FaultRecord::new();
        for frame in [Some([0x0800_1AC6, 0x0800_1ACD, 0x0100_0000]), None] {
            let fault = Fault {
                exception: 3,
                cfsr: 0x92,
                hfsr: 0x4000_0000,
                mmfar: 0x2000_000C,
                bfar: 0,
                sp: 0x1FFF_FFE8,
                frame,
            };
            record.save_fault(&fault, &context());
            let context = context();
            assert_eq!(record.read().0, Stop::Fault { fault, context });
        }
    }

    #[test]
    fn reads_a_frame_only_inside_the_stack() {
        let stack = 0x2000_0020..0x2001_FE78;
        assert!(frame_readable(0x2001_FE58, 0x0001_0000, stack.clone()));
        assert!(!frame_readable(0x2001_FE5C, 0, stack.clone()));
        assert!(!frame_readable(0x2000_001C, 0, stack.clone()));
        assert!(!frame_readable(0x1FFF_FFE8, 0, stack.clone()));
        assert!(!frame_readable(0x2000_1000, 0x92, stack.clone()));
        assert!(!frame_readable(0x2000_1002, 0, stack.clone()));
        assert!(!frame_readable(u32::MAX - 3, 0, 0..u32::MAX));
    }

    #[test]
    fn keeps_a_panic_without_an_attitude() {
        let record = FaultRecord::new();
        let site = PanicSite::new("src/main.rs", 120, 5);
        let context = Context {
            ticks: 7,
            attitude: None,
        };
        record.save_panic(&site, &context);
        let Stop::Panic {
            site: read,
            context: kept,
        } = record.read().0
        else {
            panic!("expected a panic");
        };
        assert_eq!((read, kept), (site, context));
        assert_eq!(read.file(), b"src/main.rs");
    }

    #[test]
    fn keeps_the_end_of_a_long_file_name() {
        let file = "a/very/long/path/to/the/firmware/src/main.rs";
        let site = PanicSite::new(file, 1, 1);
        assert_eq!(site.file(), &file.as_bytes()[file.len() - FILE_BYTES..]);
    }

    #[test]
    fn publishes_what_boot_found() {
        let record = FaultRecord::new();
        record.mark_running();
        let (stop, words) = record.read();
        let report = BootReport::new();
        report.publish(&stop, 0x0C00_0000, &words);
        assert_eq!((report.stop(), report.reset_flags()), (1, 0x0C00_0000));
    }

    proptest! {
        #[test]
        fn reads_power_on_if_any_bit_flips(index in 0..RECORD_WORDS, bit in 0..32u32) {
            let record = FaultRecord::new();
            record.save_panic(&PanicSite::new("src/main.rs", 120, 5), &context());
            record.words[index].fetch_xor(1 << bit, Relaxed);
            prop_assert_eq!(record.read().0, Stop::PowerOn);
        }

        #[test]
        fn reads_power_on_from_random_ram(words in any::<[u32; RECORD_WORDS]>()) {
            let record = FaultRecord::new();
            record.store(words);
            let stop = record.read().0;
            prop_assert!(stop == Stop::PowerOn || words[0] == MAGIC);
        }
    }
}
