# 0008. A guarded stack and a fault record in CCM over a silent halt

- **Status:** Accepted
- **Date:** 2026-12-08
- **Issue:** #201

## Context

Every way the firmware could fail ended in silence:

1. A panic went to `panic-halt`, which spins forever. A fault went to
   cortex-m-rt's default `HardFault_`, a `b .` that branches to itself. The
   board stopped and said nothing about why.
2. A stack overflow ran into the statics. In #198 the drill wrote over
   `LOOP_TIMING`, and the loop died in `panic-halt` at P0. Rerun after #210,
   the loop kept flying with corrupt statics, which is worse.
3. Nothing reset a control loop that stopped.
4. `SharedAttitude::read` spins until a write settles. A fault handler that
   preempted the writer mid-write would wait forever (the comment on #201).

I asked Renode what it models before designing anything. A throwaway firmware
answered one question per boot:

- SRAM is zeroed on every reset. 5,000 resets in 0.5 s of virtual time, and
  every boot read as the first.
- `RCC_CSR` is fixed at `0x0E00_0000`: power-on, pin and brown-out, whatever
  caused the reset.
- A store below SRAM is logged, not faulted.
- The MPU and the IWDG are modelled. A push into a no-access region gave CFSR
  `0x92`, and the IWDG logged its reset.
- The `reset` macro reloads the ELF, so anything in the image is rewritten.

The constraints:

- No board yet. Every claim has to show in Renode 1.17.
- On silicon the space below `0x2000_0000` is reserved, and a store there is
  an imprecise bus fault. The fault can land instructions after the store
  that caused it.
- On every exception the core stacks eight registers on the current stack
  before the handler runs. If that stack is the one that faulted, the frame
  goes somewhere broken.
- One core, privileged mode and one stack (MSP). Tasks arrive with #6.
- #6 is the first link out and should report why the last run ended. #213's
  start-up check needs somewhere to fail to.

## Decision

- Every failure resets the chip and leaves a record. Nothing halts.
- flip-link links the firmware, so the stack sits below the statics and an
  overflow runs off the bottom of SRAM. `firmware/.cargo/config.toml`, with
  flip-link pinned in `mise.toml`. #246.
- A 1 KB no-access MPU region guards the bottom of the stack, from
  cortex-m-rt's `_stack_end`. That's more than any frame in the firmware, so
  no frame can step over the guard and an overflow faults inside the guard.
  `firmware/src/guard.rs`, set up first thing in `main`. #246.
- HardFault and `DefaultHandler` enter through naked functions that move MSP
  to a 1 KB fault stack before any Rust runs, and pass the old SP on.
  MemManage stays off, so every fault escalates to HardFault and one entry
  handles all of them. The stacked frame is read only if it sits inside the
  stack and `CFSR` shows no stacking fault. `firmware/src/failure.rs`. #249.
- Faults and panics write a 26-word record with an FNV-1a checksum to CCM RAM
  at `0x1000_0000`, then reset with SYSRESETREQ. A record that fails the
  checksum reads as a power-on. `firmware/src/record.rs`, #247. `memory.x`
  gives the record a 104-byte region of its own, outside the image, and
  places the record by the symbol `__fault_record`. #248.
- Boot reads the record and `RCC_CSR`, clears the flags, publishes both in
  `BOOT` for #6, then marks the run running. A running mark at the next boot
  means no handler ran: the watchdog, a lockup, the reset pin or a probe.
  Power lost long enough to lose CCM leaves no record, so the next boot reads
  as a power-on. #248.
- The IWDG resets the chip after 100 ms without a feed. `main` starts the
  IWDG straight after `embassy_stm32::init`, so a hang before the first tick
  resets too, and the control loop feeds the IWDG every tick. #250.
- Fault paths read shared state with `SharedAttitude::try_read`, which makes
  one attempt. `read` is `try_read` in a loop. #244.
- `renode/blackbox.repl` maps CCM as a Python peripheral that keeps its words
  through a reset, as silicon does. #248.
- Each failure has a drill: `just drill stack` (#245), `fault` and `panic`
  (#249) and `stall` (#250).

## Options I turned down

- **`.uninit` in SRAM.** The section sits in the stack's path, and Renode
  zeroes SRAM, so a record there could never be shown working.
- **flip-link alone.** Renode can't show the fault, and on silicon the bus
  fault is imprecise. The first flip-link-only run dived 150 MB below SRAM
  and wrote a 4.4 GB log.
- **The MPU's smallest region, 32 bytes.** A frame over 32 bytes that
  stores its lowest slot first steps over the guard. #6's MAVLink buffers
  reach 280 bytes.
- **An MPU guard alone, with the stack above the statics.** If the guard is
  ever off or misconfigured, an overflow runs straight into the statics again.
- **HardFault in plain Rust.** Its first push lands on the faulting stack. The
  spike locked up with PC `0xEFFF_FFFE`.
- **Moving MSP back to the top of the main stack.** After a shallow fault the
  frame sits there, and the handler would overwrite the frame before
  reading it.
- **A separate MemManage handler.** A second entry point to keep correct, for
  a cause `CFSR` already records.
- **A `NOLOAD` section in CCM.** The section is still part of the image, and
  Renode's reload zeroed the record on every reset.
- **Backup SRAM (4K at `0x4002_4000`).** The region survives power loss with
  VBAT, but needs the PWR clock and a write unlock at boot, and Renode doesn't
  map the region.
  More moving parts for no gain until there's a battery.
- **Trusting `RCC_CSR` alone.** The reset flags work on silicon, not in Renode.
- **Halting for a debugger.** Fine on a bench, useless in flight.

## Consequences

- The stack gives up 2,160 bytes, from 130,680 to 128,520: 1,024 to the
  guard, 1,024 to the fault stack and 112 to `BOOT`. The statics grow from 392
  to 1,528 bytes. CCM holds 104 bytes.
- No measured cost to the loop. A normal flight ran 3,000 ticks in 3 s with a
  worst jitter of 125 ns, as before.
- flip-link joins the toolchain, in CI and the release job too.
  embassy-stm32's `unstable-pac` feature is on to read `RCC_CSR`, so an
  embassy bump may break the build.
- A panic no longer halts on the bench. I read the record instead of a halted
  core.
- A fault that repeats at boot becomes a reset loop. The record shows each
  fault, but nothing breaks the loop yet.
- Renode's CCM persistence is my model. A real board has to confirm CCM keeps
  its words through a reset.
- On silicon `RCC_CSR` and the record read together. Every internal reset
  pulses NRST, so the pin flag comes with each:
  - Software and pin with a fault or panic: a handler reset the chip.
  - Software and pin with a running mark: a probe reset the chip. probe-rs
    resets with SYSRESETREQ.
  - Watchdog and pin with a running mark: the loop stopped.
  - Pin alone with a running mark: the reset button, or a probe driving the
    reset line.
  - Power-on with no record: the power went.
- #236's control-flow hijack runs against this guard.
- I'd revisit this if #6's tasks need stacks and guards of their own, if a
  frame outgrows the guard, if a reset loop shows up, if a real board
  disagrees with the CCM model or if a battery makes backup SRAM worth it.

## References

- [flip-link](https://github.com/knurling-rs/flip-link)
- cortex-m-rt's [`#[exception]`](https://docs.rs/cortex-m-rt/0.7.7/cortex_m_rt/attr.exception.html):
  HardFault, `DefaultHandler` and the linker symbols
- [ARMv7-M Architecture Reference Manual](https://developer.arm.com/documentation/ddi0403/latest/):
  exception entry, `MSTKERR` and lockup
- [Cortex-M4 Devices Generic User Guide](https://developer.arm.com/documentation/dui0553/latest/):
  `MPU_RASR`, `CFSR` and `HFSR`
- [RM0090](https://www.st.com/resource/en/reference_manual/rm0090-stm32f405415-stm32f407417-stm32f427437-and-stm32f429439-advanced-armbased-32bit-mcus-stmicroelectronics.pdf):
  the memory map, `RCC_CSR` and the IWDG
- Renode's [platform descriptions](https://renode.readthedocs.io/en/latest/basic/describing_platforms.html)
