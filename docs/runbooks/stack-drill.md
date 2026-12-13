# Overflow the stack and read why the board reset

The stack drill overflows the stack on purpose with a recursive dive. Before
#201 the overflow wrote over the statics, the flight recorder's own counters
first, and the board either stopped dead or kept flying on corrupt data. Now
the dive faults at a guard below the stack, HardFault saves a record of the
fault in CCM RAM and the chip resets. The next boot reads the record and says
why the last run ended. [ADR 8](../adr/0008-guarded-stack-and-fault-record.md)
has the reasons.

I last ran the drill on 10 December 2026. The board reset the moment the
button went down, and the next boot read the fault from the record. Two
seconds later the loop had flown 1,997 clean ticks.

Everything runs in Renode, in one terminal. No board.

## Before I start

- The firmware includes #201: `main`, or the #201 stack until the stack merges.
- `mise install` has run, for flip-link, which links the firmware:

  ```bash
  mise ls | grep flip-link
  ```

- `renode --version` says 1.17.
- I'm at the repo root.

## Steps

### 1. Boot the drill build

```bash
just drill stack
```

The recipe builds the firmware with the `stack-drill` feature and boots the
simulated board. The green LED log toggles every 500 ms, and the monitor
shows the `(blackbox)` prompt.

I check that the run starts clean:

```text
runMacro $boot
runMacro $timing
```

`$boot` reports `last stop: none recorded (power-on)`, because a fresh Renode
starts with empty CCM. I run `$timing` a second time a second later. The ticks
climb by about 1,000 with no overruns.

### 2. Press the button

```text
gpioPortA.UserButton Press
```

The dive starts at once. Renode logs
`nvic: Resetting platform with SYSRESETREQ`, then the LED starts toggling
again. There's no 100 ms pause. HardFault saves the record and resets the chip
itself, so the watchdog plays no part.

### 3. Read the record

```text
runMacro $boot
```

The record shows the fault:

- `fault in exception 3`: HardFault.
- `CFSR 0x00000092`: an MPU data access violation (`DACCVIOL`), with the
  address recorded (`MMARVALID`), raised while stacking (`MSTKERR`).
- `HFSR 0x40000000`: `FORCED`. MemManage is off, so the fault escalated to
  HardFault.
- `MMFAR` between `0x20000000` and `0x200003FF`, inside the guard.
- `SP` below `0x20000400`, the top of the guard.
- `stacked frame outside the stack, so not read`.
- The ticks and the attitude from just before the press.

`reset flags: brown-out, pin, power-on` is expected. Renode's `RCC_CSR` never
changes. On silicon boot clears the flags every run and every internal reset
pulses NRST, so this would read software and pin.

```text
runMacro $timing
```

The ticks count from the new boot, with no overruns and a worst jitter of
125 ns.

### 4. Clean up

```text
quit
```

The drill build replaced the release ELF that `just fly` and the Renode
scripts boot, so I rebuild without the drill:

```bash
cd firmware && cargo build --release
```

## What I saw

### Run from #198, 27 November 2026

A throwaway branch dived until its fill sat below `LOOP_TIMING`. The counters
read `0xAAAAAAAA`: 2,863,311,530 overruns and a worst jitter of 179 seconds.
The dive also overwrote a `RefCell` borrow flag, so the next tick panicked and
`panic-halt` spun inside TIM3 at P0. The LED stopped and nothing ran again.
[Weight and balance](../blog/2026-11-27-weight-and-balance.md#the-stack-and-the-exception-frame)
has the full run.

### Rerun before flip-link, 8 December 2026

The same dive, as the `stack-drill` feature, on the firmware after #210. With
the `RefCell` gone the loop kept ticking, 3,026 ticks, but worst jitter went
from 125 ns to 232 µs while the dive masked interrupts. The loop repainted the
fill every tick. The scars stayed in words the loop never rewrites:

| Word | Value | What the value is |
|---|---|---|
| `ATTITUDE.resets` | `0x2000_01B8` | an address |
| `ATTITUDE`'s taken word | `0x0800_1AC7` | a return address into the dive |
| `LOOP_TIMING`'s taken word | `0x2000_019C` | an address |

A recorder that keeps flying on corrupt data is worse than one that stops.

### With a 32-byte guard, 8 December 2026

These steps, at 20:11. Before the press:

```text
reset flags: brown-out, pin, power-on
last stop: none recorded (power-on)
ticks 1069, overruns 0, missed 0, max jitter 125 ns, anomalies 0
ticks 2064, overruns 0, missed 0, max jitter 125 ns, anomalies 0
```

The press, then the record and the new boot's timing:

```text
[20:11:42.3326] [INFO] nvic: Resetting platform with SYSRESETREQ
reset flags: brown-out, pin, power-on
last stop: fault in exception 3, CFSR 0x00000092, HFSR 0x40000000, MMFAR 0x20000014, BFAR 0x00000000, SP 0x1FFFFFF8
  stacked frame outside the stack, so not read
  ticks 2580, attitude after 2580 updates: roll 27.19, pitch 19.56, yaw 30.31 deg
ticks 1992, overruns 0, missed 0, max jitter 125 ns, anomalies 0
```

The fault hit at `0x2000_0014`, 20 bytes into the guard. The record kept the
tick count and the attitude from the moment of the fault. A frame over 32 bytes
that stores its lowest slot first could step over a guard that small, so the
guard grew to 1 KB.

### With the 1 KB guard, 10 December 2026

These steps, at 20:19. Before the press:

```text
reset flags: brown-out, pin, power-on
last stop: none recorded (power-on)
ticks 138, overruns 0, missed 0, max jitter 0 ns, anomalies 0
ticks 955, overruns 0, missed 0, max jitter 125 ns, anomalies 0
```

The press, then the record and the new boot's timing:

```text
[20:19:10.7528] [INFO] nvic: Resetting platform with SYSRESETREQ
reset flags: brown-out, pin, power-on
last stop: fault in exception 3, CFSR 0x00000092, HFSR 0x40000000, MMFAR 0x200003F4, BFAR 0x00000000, SP 0x200003D8
  stacked frame outside the stack, so not read
  ticks 1470, attitude after 1470 updates: roll 27.65, pitch 14.56, yaw 17.38 deg
ticks 1997, overruns 0, missed 0, max jitter 125 ns, anomalies 0
```

The fault hit at `0x2000_03F4`, 12 bytes below the guard's top. The core
stacked its frame inside the guard this time, at `0x2000_03D8`, instead of
below SRAM.

## Why the record survives

- flip-link puts the stack below the statics, so the dive runs down towards
  the bottom of SRAM, away from them.
- A 1 KB no-access MPU region at `_stack_end` (`0x2000_0000`) is bigger than
  any frame, so the dive can't step over the guard and faults inside it.
  Renode ignores stores below SRAM, and silicon would raise an imprecise bus
  fault some instructions later, so the fault has to come from the guard.
- The core stacks its exception frame on the faulting stack, which is already
  in the guard. HardFault moves MSP to its own 1 KB stack before any Rust runs.
- The record sits in CCM RAM at `0x1000_0000`, outside the image. Neither
  start-up nor Renode's ELF reload writes there, and `renode/blackbox.repl`
  models CCM keeping its words through a reset.
- Boot reads the record and `RCC_CSR`, publishes both in `BOOT`, then marks
  the run running for the next boot.

## When the drill goes wrong

### `$boot` says power-on after the press

CCM was lost. I check that `renode/blackbox.repl` still maps `ccm`, and that
the record is still placed by the `__fault_record` symbol, not in a section
the ELF reload writes.

### Renode floods "WriteDoubleWord to non existing peripheral"

The guard is off, and the dive is running below SRAM. I `quit` at once,
because the log grows by gigabytes. Then I check that `main` still calls
`guard_stack` straight after taking the core peripherals.

### The LED stops and doesn't come back

The core locked up, with PC `0xEFFF_FFFE`, because a handler faulted. The
watchdog should reset the chip within 100 ms. If the chip doesn't reset, the
watchdog never started.

### `$boot` says no handler ran

The run stopped without a handler: the watchdog, a lockup, the reset pin or a
probe. The dive faults well inside 100 ms, so if nothing outside reset the
board, something changed: the drill, the guard or the watchdog timeout.

### What I don't do

I never run the drill without the guard to see the old behaviour. The run
above shows the old behaviour, and below SRAM Renode writes a warning for
every store. For a before and after, I build the commit before #246 in its
own worktree.

The other drills work the same way: `just drill fault`, `just drill panic` and
`just drill stall` each leave their own cause in `$boot`.
