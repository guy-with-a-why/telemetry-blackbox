# Crash-survivable memory: every fault resets with a record

*8 December 2026*

## A quiet hang

A real flight recorder keeps its data in a crash-survivable memory unit, the
armoured box inside the orange one. The aircraft can be lost and the box still
says what happened. Until today my firmware had nothing like that. A fault
left the board spinning in a loop that did nothing, and a stuck control loop
left the board running with nobody flying.

[#201](https://github.com/guy-with-a-why/telemetry-blackbox/issues/201) fixes
both. Every fault and every panic now writes a short record to memory that a
reset doesn't clear, then resets the chip. A watchdog resets the chip if the
loop stops. The next boot reads the record and says why the last run ended.
The work is in seven stacked PRs, from
[#244](https://github.com/guy-with-a-why/telemetry-blackbox/pull/244) to
[#250](https://github.com/guy-with-a-why/telemetry-blackbox/pull/250).

Some words first. A fault is the core refusing an instruction, such as a store
to memory the core may not touch. The core then runs an exception handler, the
function the vector table names for that exception. A panic is Rust's own stop,
from a failed check. Before #201 a panic went to `panic-halt`, which spins
forever, and a fault went to cortex-m-rt's default `HardFault_`, a single
`b .` that branches to itself. Both stop the board without a word.

I still have no board. Everything here runs on Renode 1.17, the simulator the
firmware already flies on, with one core in privileged mode and one stack.
Where I say what silicon does, that comes from the reference manuals.

## The stack drill, again

The stack drill from
[weight and balance](2026-11-27-weight-and-balance.md#the-stack-and-the-exception-frame)
is now a cargo feature with a `just` recipe, so anyone can run the drill.
`just drill stack` builds the firmware with the `stack-drill` feature and
boots the build on the simulated board. Pressing the board's blue button starts a
recursive dive down the stack, each frame carrying 16 bytes of `0xAA`.

The stack grows down from the top of SRAM, and the statics sit below the stack.
Statics are the variables that live for the whole run, such as `LOOP_TIMING`,
the loop's timing counters, and `ATTITUDE`, the latest attitude estimate. A
stack overflow is the stack growing past its bottom, and nothing stops the
stack from writing straight over the statics.

On today's `main` the drill ran into a quieter failure than in November. The
loop no longer panics on a corrupt borrow flag, because
[#210](https://github.com/guy-with-a-why/telemetry-blackbox/pull/210) removed
the `RefCell`. So the loop kept ticking, 3,026 ticks, and the `0xAA` fill
vanished. The loop rewrites the counters and the attitude every millisecond, so
the fill was painted over a tick later. The damage stayed in words the loop
never rewrites. `ATTITUDE`'s reset count read `0x2000_01B8`, an address, and
one word held `0x0800_1AC7`, a return address in the dive's own code. A
corrupted recorder that keeps flying is worse than one that stops.

## Asking Renode first

The issue asked for flip-link, a record in `.uninit` RAM and the watchdog.
`.uninit` is RAM that startup leaves alone, so the contents survive a reset.
That plan is sound on silicon. But every claim has to show in Renode, so before
writing any of the real thing I wrote a spike, a throwaway firmware that
answers one question per boot and never merges.

The spike counted its own boots in a few words of `.uninit`, then reset. Renode
reset 5,000 times in half a second of virtual time, and every boot was
convinced it was the first. Renode zeroes all of SRAM on a reset. Silicon
doesn't.

The next answers came quickly. `RCC_CSR`, the register whose flags say what
caused the last reset, read `0x0E00_0000` on every boot: power-on, pin and
brown-out, the register's reset value. A watchdog reset and a software reset
look the same as switching on. A store below SRAM didn't fault either. On the
F407 the space below `0x2000_0000` is reserved, so a store there faults on
silicon. Renode logs a warning and carries on.

Two answers went my way. Renode models the independent watchdog and the MPU,
the memory protection unit that marks regions of memory with
access rules and faults on any instruction that breaks them. Those two
answers shaped the whole design.

## The record goes in CCM RAM

The F407 has 64K of core-coupled memory, CCM RAM, at `0x1000_0000`. CCM sits on
its own bus, and DMA can't reach CCM, which is why `memory.x` left CCM out.
The record doesn't need DMA. Startup never touches CCM, and a stack
overflowing down through SRAM can't reach CCM however far the stack goes.

Renode doesn't map CCM, so I map CCM myself in the platform file as a small
Python peripheral that keeps every word through a reset, as silicon does.
I weighed bending the firmware to Renode's zeroed SRAM instead, and passed. The
peripheral models the hardware, and I'd pick CCM on a real board too. The one
risk is that the CCM model is mine, not Renode's. A real board settles that.

The record is 26 words, 104 bytes. The words hold a magic number, the kind of
stop, the tick count, the attitude, nine words of fault registers, a panic's
file name and an FNV-1a checksum, a simple hash in which one changed byte
always changes the result. One flipped bit anywhere fails the checksum, and a record that fails
reads as a power-on. Random RAM after a power cut reads as a power-on too.
Property tests with proptest check both.

My first attempt put the record in a `NOLOAD` section in CCM. Renode's reset
macro reloads the ELF, which logged "Loading block of 104 bytes length at
0x10000000" and zeroed the record on every reset. A section in the image gets
loaded, `NOLOAD` or not. Now `memory.x` only names an address,
`__fault_record`, and Rust declares the record as an extern static at that
symbol. The record sits outside the image, so neither Renode nor a probe ever
writes over the record.

![Two columns of SRAM, high addresses at the top. Before #201 the top of the stack is 0x2002_0000, the stack has 130,680 bytes and grows down with nothing to stop the stack, and 392 bytes of statics sit at 0x2000_0000 with ATTITUDE at 0x2000_0158 and LOOP_TIMING at 0x2000_0170. After flip-link and the guard, 1,528 bytes of statics sit at the top from 0x2001_FA08, holding BOOT, the fault stack, ATTITUDE and LOOP_TIMING. The stack has 128,520 bytes below them and grows down to a 1 KB no-access guard from 0x2000_0000, where the stack faults. Faults and panics write the 104-byte fault record to CCM RAM at 0x1000_0000, outside the image, which a reset keeps.](../diagrams/stack-guard.svg)

## A guard under the stack

[flip-link](https://github.com/knurling-rs/flip-link) is a linker wrapper that
puts the stack below the statics instead of above them. An overflow then runs
off the bottom of RAM instead of into `LOOP_TIMING`. One line in
`firmware/.cargo/config.toml` makes flip-link the linker, and mise installs
flip-link 0.1.12 for CI and for me.

flip-link on its own doesn't work in Renode, because Renode ignores stores
below SRAM. My first flip-link run proved the point. The dive went through
`0x2000_0000` and kept going, 150 MB below SRAM, with 35 million warnings in a
4.4 GB log. On silicon the store would fault, but as an imprecise bus fault.
A store goes through a write buffer, so the fault can land a few instructions
after the store that caused the fault, and the stacked return address points
at the wrong place.

So the firmware also sets up an MPU guard region, no-access memory at the very
bottom of the stack. The first store into the guard faults on that exact
instruction, in Renode and on silicon. The guard's base comes from
cortex-m-rt's `_stack_end` symbol, which flip-link sets to `0x2000_0000`, so
the guard follows the stack if the layout ever moves.

I first sized the guard at 32 bytes, the MPU's smallest region. That was
wrong. A function claims its whole frame in one move of the stack pointer,
then stores into the frame in whatever order the compiler picks. A frame over
32 bytes that stores its lowest slot first lands below a 32-byte guard
without ever touching the guard, and #6's MAVLink buffers will reach 280
bytes. The guard is now 1 KB, more than any frame in the firmware, and a test
pins the size. 1 KB out of 128 KB of stack buys a fault that always lands. A
normal flight with the guard ran 3,000 ticks in 3 s with a worst jitter of
125 ns, same as before.

## A handler with nowhere to stand

The first guarded run in the spike locked up. The program counter read
`0xEFFF_FFFE`, the core's mark for a lockup, a fault inside the HardFault
handler. HardFault is the catch-all fault, and nothing sits above HardFault to
catch a second fault, so the core stops dead until a reset.

Here's why. On every exception the core pushes eight registers onto the
current stack before the handler's first instruction. That push is the
exception frame, and the core does the push in hardware. With the stack
pointer already in the guard, the frame went into the guard as well, and
`CFSR`, the register that says which fault happened, set `MSTKERR`, a fault
while stacking. Then my Rust handler pushed onto the same broken stack. The
spike also had `.bss` inside the guard, which made the lockup certain, but the
core stacking into the guard is real in any build.

The fix is four instructions of assembly. HardFault enters through a naked
function, a function with no compiler-made prologue, that reads the main stack
pointer, MSP, then points MSP at a 1 KB fault stack of its own and branches to
Rust with the old value. Nothing touches the faulting stack. The record keeps
the old stack pointer, so I still know where the stack died. The spike moved
MSP back to the top of the main stack, and I dropped that for the real build:
after a shallow fault the frame sits near the top, and the handler's own
pushes would overwrite the frame before the handler read the frame.

The handler reads the stacked frame only when all eight words sit inside the
stack and `CFSR` shows no stacking fault. A frame outside the stack is
recorded as unreadable, never guessed at. I leave MemManage, the fault for an
MPU breach, switched off, so the breach escalates to HardFault and one entry
handles every fault. `HFSR`, HardFault's status register, then shows `FORCED`.

![Four causes on the left. A stack push into the guard and an undefined instruction both enter HardFault, which moves to its own stack. HardFault and a panic both write the fault record in CCM, with the cause, the registers, the tick count and the attitude, then the chip resets. A loop that stops leaves the watchdog unfed for 100 ms, and the watchdog resets the chip with no record written. The next boot reads the record, then marks the run running.](../diagrams/fault-record.svg)

## Reading the record back

The first thing `main` does after setting up the guard is read the record and
`RCC_CSR`. Boot keeps both in a static, `BOOT`, for
[#6](https://github.com/guy-with-a-why/telemetry-blackbox/issues/6) to send
over the wire later, clears the reset flags, then marks the record as running.
A fault or panic handler overwrites the running mark with the cause. So if the
next boot finds the running mark still there, the run stopped without a
handler: the watchdog, a lockup, the reset pin or a debug probe. Power lost
long enough to empty CCM leaves no record at all, so that run reads as a
power-on. On silicon `RCC_CSR` tells the causes apart. In Renode the running
mark is the only way to see that the watchdog fired.

Every record also carries the tick count and the attitude at the moment of the
stop. Reading the attitude from a fault handler needed a change from
[the comment on #201](https://github.com/guy-with-a-why/telemetry-blackbox/issues/201#issuecomment-7336551991).
The attitude uses a sequence count. The writer bumps a counter before and
after each write, so a reader that sees an odd count, or a count that moved,
knows the copy was half written. `read` used to spin until the count
settled. A fault handler runs above P0, the loop's own priority, so a handler
that stopped the writer mid-write would spin forever, because the writer can't
finish until the handler returns. `try_read` makes one attempt and returns
`None` on a torn copy. `read` is now `try_read` in a loop.

`runMacro $boot` prints what boot found. This is `just drill stack`, then the
button, then the macro:

![just drill stack builds the firmware with the stack-drill feature and boots Renode. The green LED log toggles every half second. After gpioPortA.UserButton Press, Renode logs a reset with SYSRESETREQ and the LED starts toggling again. runMacro $boot prints reset flags brown-out, pin, power-on, then last stop fault in exception 3, CFSR 0x00000092, HFSR 0x40000000, MMFAR 0x200003F4, BFAR 0x00000000, SP 0x200003D8, stacked frame outside the stack so not read, and ticks 270 with the attitude after 270 updates. runMacro $timing shows 2,511 ticks with no overruns and a max jitter of 125 ns.](assets/2026-12-08-stack-drill.gif)

Exception 3 is HardFault. `CFSR` `0x92` decodes as three bits: a data access
broke the MPU's rules, the bad address is valid and the fault hit while
stacking. `MMFAR`, the bad address, is `0x2000_03F4`, inside the guard and
12 bytes below the guard's top. The stack pointer, `0x2000_03D8`, sat in the
guard too, so the core's frame landed in the guard and the handler didn't read
the frame. SYSRESETREQ is the bit that asks the chip to reset itself, and the
next boot was flying again inside the same half second. `$timing` counts from
that boot, and the board ran 2,511 clean ticks after the fault.

The other two drills leave their own marks. `just drill fault` runs `udf`, an
instruction the core refuses on purpose. The record shows `CFSR` `0x0001_0000`,
an undefined instruction, and a stacked return address of `0x0800_20C6`, which
`llvm-objdump` shows is the `udf` itself. `just drill panic` records the panic's
site, `src/drill.rs:46:5`.

## The watchdog

The independent watchdog, the IWDG, counts down on its own 32 kHz oscillator
and resets the chip unless something reloads the count in time. Reloading is
called feeding the watchdog. Once started, the IWDG can't be stopped. `main`
starts the watchdog straight after the clocks come up, so a hang before the
loop's first tick resets the chip too. The loop then feeds the watchdog once a
tick, with a 100 ms timeout. That's 100 missed ticks. The oscillator is far
less precise than the clock the loop runs on, so the margin is wide on
purpose. A normal flight ran 3,000 ticks with no reset.

`just drill stall` enters a critical section that never ends, so TIM3 never
runs and nothing feeds the watchdog:

![just drill stall builds the firmware with the stall-drill feature and boots Renode. The green LED log toggles every half second. After gpioPortA.UserButton Press, Renode logs iwdg: Watchdog reset triggered!, and the LED starts toggling again. runMacro $boot prints reset flags brown-out, pin, power-on, then last stop no handler ran (watchdog, lockup, reset pin or probe).](assets/2026-12-08-stall-drill.gif)

The watchdog fired 100 ms into the stall, and the LED was toggling again 10 ms
after the reset. The reset flags still say brown-out, pin and power-on, because
Renode's `RCC_CSR` never changes. On silicon they would read watchdog and pin,
because every internal reset also pulses the reset pin.

## What's next

The record is waiting for a reader.
[#6](https://github.com/guy-with-a-why/telemetry-blackbox/issues/6) sends
telemetry over the UART, and `BOOT` goes with the first frames, so the ground
station sees the last stop. Before that, I'm writing a runbook for the stack
drill with the #198 run and today's, and the runbook closes #201. The CCM choice and the guard get their own ADR,
because both change the memory layout every later change sits on.

The biggest risk is my CCM model. If the model keeps words that silicon
wouldn't, the drills prove less than they seem to. The fallback is a real
board, where a probe can read CCM after each drill and `RCC_CSR` can confirm
every cause.

## Further reading

- [flip-link](https://github.com/knurling-rs/flip-link): how flip-link swaps
  the stack and the statics, and why the result faults on overflow.
- Arm's [ARMv7-M Architecture Reference Manual](https://developer.arm.com/documentation/ddi0403/latest/):
  exception entry, stacking faults and lockup.
- Arm's [Cortex-M4 Devices Generic User Guide](https://developer.arm.com/documentation/dui0553/latest/):
  `MPU_RASR`, `CFSR` and `HFSR`, bit by bit.
- [RM0090](https://www.st.com/resource/en/reference_manual/rm0090-stm32f405415-stm32f407417-stm32f427437-and-stm32f429439-advanced-armbased-32bit-mcus-stmicroelectronics.pdf):
  the memory map with CCM and the reserved space below SRAM, `RCC_CSR` and the
  IWDG.
- cortex-m-rt's [`#[exception]`](https://docs.rs/cortex-m-rt/0.7.7/cortex_m_rt/attr.exception.html)
  docs: HardFault, `DefaultHandler` and the linker symbols.
- Memfault on [debugging a HardFault](https://interrupt.memfault.com/blog/cortex-m-fault-debug)
  and [the MPU](https://interrupt.memfault.com/blog/fix-bugs-and-secure-firmware-with-the-mpu):
  reading a fault from the stacked frame, and a guard region in practice.
- Renode on [describing platforms](https://renode.readthedocs.io/en/latest/basic/describing_platforms.html),
  the platform file the CCM peripheral lives in.

## Quiz

The questions this post set out to answer. Open one for my answer.

<details>
<summary>Why does the record live in CCM RAM instead of .uninit?</summary>

Renode zeroes SRAM on every reset, and CCM is out of the stack's reach.
Startup never touches CCM, and the record doesn't need DMA.

</details>

<details>
<summary>Why add an MPU guard when flip-link already moves the stack?</summary>

Renode ignores stores below SRAM, and on silicon the bus fault is imprecise.
The guard faults on the exact push, on both.

</details>

<details>
<summary>Why did the first guarded HardFault lock up?</summary>

The core stacked the exception frame into the guard, then the handler pushed
onto the same stack. A fault inside HardFault is a lockup.

</details>

<details>
<summary>How does the next boot know the watchdog fired, when RCC_CSR never
changes in Renode?</summary>

Boot marks the record running and only a handler overwrites the mark. A
running mark at the next boot means no handler ran.

</details>

<details>
<summary>Why does a fault handler need try_read?</summary>

The handler can stop the writer mid-write, and the writer can't finish until
the handler returns. A reader that retries would spin forever.

</details>

<details>
<summary>What does CFSR 0x92 say?</summary>

A data access broke the MPU's rules, the bad address in `MMFAR` is valid and
the fault hit while stacking the exception frame.

</details>
