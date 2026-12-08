# Crash-survivable memory: every fault resets with a record

*13 December 2026*

## A quiet hang

A real flight recorder keeps its data in a crash-survivable memory unit, the
armoured box inside the orange one. The aircraft can be lost and the box still
says what happened. Until now my firmware had nothing like that. A fault left
the board spinning forever, and a stuck control loop left the board running
with nobody flying. When I reran the stack drill on 8 December, the overflow
wrote an address into the attitude filter's reset count, and the loop flew on
as if nothing had happened.

[#201](https://github.com/guy-with-a-why/telemetry-blackbox/issues/201) fixes
those. A guard under the stack turns an overflow into a fault. Every fault and
every panic now writes a short record to memory that a reset doesn't clear,
then resets the chip. A watchdog resets the chip if the loop stops. The next
boot reads the record and says why the last run ended. The work merged as ten
stacked PRs, from
[#244](https://github.com/guy-with-a-why/telemetry-blackbox/pull/244) to
[#259](https://github.com/guy-with-a-why/telemetry-blackbox/pull/259), and
shipped in
[v0.13.0](https://github.com/guy-with-a-why/telemetry-blackbox/releases/tag/v0.13.0).

A fault is the core refusing an instruction, such as a store to memory the
core may not touch. The core then runs HardFault, the catch-all fault handler.
A panic is Rust's own stop on a failed check. Before #201 HardFault was
cortex-m-rt's default, a single `b .` that branches to itself, and a panic
went to `panic-halt`, which spins forever. Both stopped the board without a
word.

I still have no board. Everything here runs in the Renode 1.17 simulator. The
firmware runs on one core, in privileged mode, on one stack. Anything I say
about silicon comes from the reference manuals.

## The stack drill, again

The stack drill from
[weight and balance](2026-11-27-weight-and-balance.md#the-stack-and-the-exception-frame)
is now a cargo feature with a `just` recipe, so you can run the drill
yourself. `just drill stack` builds the firmware with the `stack-drill`
feature and boots the build on the simulated board. Pressing the board's blue
button starts a
[recursive dive](https://github.com/guy-with-a-why/telemetry-blackbox/blob/e8111ae16dbece77d563f266be92ae2038425139/firmware/src/drill.rs#L50-L68)
down the stack, with each frame carrying 16 bytes of `0xAA`.

Statics are the variables that live for the whole run. Two of them matter
here.
[`LOOP_TIMING`](https://github.com/guy-with-a-why/telemetry-blackbox/blob/e8111ae16dbece77d563f266be92ae2038425139/firmware/src/main.rs#L34)
holds the loop's timing counters, and
[`ATTITUDE`](https://github.com/guy-with-a-why/telemetry-blackbox/blob/e8111ae16dbece77d563f266be92ae2038425139/firmware/src/main.rs#L40)
holds the latest attitude estimate. Before #201 the statics sat at the bottom
of SRAM, and the stack grew down from the top towards them. A stack overflow
is the stack growing beyond the space it was given. Nothing stood between the
stack and the statics, so an overflow wrote straight over them.

In November's drill the overflow hit
[`CONTROL_LOOP`'s `RefCell`](https://github.com/guy-with-a-why/telemetry-blackbox/blob/ebc4df1b68fc6a44b8702ca6091bd8ba629dd853/firmware/src/main.rs#L33)
borrow flag. The next tick's `borrow_mut` panicked, and `panic-halt` stopped
the board. On `main` before #201, the failure was quieter.
[#210](https://github.com/guy-with-a-why/telemetry-blackbox/pull/210) had
removed the `RefCell`, so nothing panicked and the loop kept ticking, 3,026
ticks in all.

The loop rewrites the counters and the attitude every millisecond, so the
dive's `0xAA` fill was gone a tick later. The damage stayed in words that the
loop never rewrites. The filter's reset count in `ATTITUDE` read
`0x2000_01B8`, an address rather than a count. Another word in `ATTITUDE` held
`0x0800_1AC7`, a return address in the dive's own code. A corrupted recorder
that keeps flying is worse than one that stops.

## Asking Renode first

#201 asked for [flip-link](https://github.com/knurling-rs/flip-link), a linker
wrapper that moves the stack below the statics, along with a record in
`.uninit` RAM and the watchdog. `.uninit` is RAM that startup leaves alone, so
data there survives a reset. That plan is sound on silicon. But every claim
has to show in Renode, so before writing any of the real thing I wrote a
spike, a throwaway firmware that answers one question per boot and never
merges.

The spike counted its own boots in a few words of `.uninit`, then reset.
Renode reset 5,000 times in half a second of virtual time, and every boot was
convinced it was the first. Renode zeroes all of SRAM on a reset. Silicon
doesn't.

The next answers came quickly. `RCC_CSR`, the register whose flags say what
caused the last reset, read `0x0E00_0000` on every boot. Those are the
power-on, pin and brown-out flags, the register's reset value. In Renode a
watchdog reset and a software reset look the same as switching on. A store
below SRAM didn't fault either. On the F407 the space below `0x2000_0000` is
reserved, so a store there faults on silicon. Renode logs a warning and
carries on.

Two answers went my way. Renode models the independent watchdog and the MPU,
the memory protection unit, which marks regions of memory with access rules
and faults on any instruction that breaks them.

## The record goes in CCM RAM

The F407 has 64 KB of core-coupled memory, CCM RAM, at `0x1000_0000`, on a bus
of its own. DMA can't reach CCM, which is why `memory.x` used to leave CCM
out. The record doesn't need DMA. Startup never touches CCM, and an
overflowing stack can't reach CCM however far down SRAM the stack runs.

Renode doesn't map CCM, so I map the region myself in the platform file, as a
[small Python peripheral](https://github.com/guy-with-a-why/telemetry-blackbox/blob/e8111ae16dbece77d563f266be92ae2038425139/renode/blackbox.repl#L22-L39)
that keeps every word through a reset, as silicon does. The other option was
to bend the firmware around Renode's zeroed SRAM. I'd pick CCM on a real board
too, so I modelled the hardware instead.

[The record](https://github.com/guy-with-a-why/telemetry-blackbox/blob/e8111ae16dbece77d563f266be92ae2038425139/firmware/src/record.rs#L135-L139)
is 26 words, 104 bytes. The words hold a magic number, the kind of stop, the
tick count, the attitude, nine words of fault registers, a panic's file name
and an [FNV-1a](https://www.rfc-editor.org/info/rfc9923/) checksum, a simple
hash in which one changed byte always changes the result. One flipped bit
anywhere fails the checksum, and a record that fails reads as a power-on.
Random RAM after a power cut reads as a power-on too. Property tests with
proptest check both.

My first attempt put the record in a `NOLOAD` section in CCM. Renode's reset
macro reloads the ELF. The log said "Loading block of 104 bytes length at
0x10000000", and the record came back zeroed after every reset. A section in
the image gets loaded, `NOLOAD` or not. Now `memory.x` gives the record 104
bytes of its own outside the image, at the symbol
[`__fault_record`](https://github.com/guy-with-a-why/telemetry-blackbox/blob/e8111ae16dbece77d563f266be92ae2038425139/firmware/memory.x#L17-L19),
and Rust declares the record as an extern static at that symbol. Nothing that
loads the image writes over the record, Renode or a probe.

![Two columns of SRAM, high addresses at the top. Before #201 the top of the stack is 0x2002_0000, the stack has 130,680 bytes and grows down with nothing to stop the stack, and 392 bytes of statics sit at 0x2000_0000 with ATTITUDE at 0x2000_0158 and LOOP_TIMING at 0x2000_0170. After flip-link and the guard, 1,528 bytes of statics sit at the top from 0x2001_FA08, holding BOOT, the fault stack, ATTITUDE and LOOP_TIMING. The stack has 128,520 bytes below them and grows down to a 1 KB no-access guard from 0x2000_0000, where the stack faults. Faults and panics write the 104-byte fault record to CCM RAM at 0x1000_0000, outside the image, which a reset keeps.](../diagrams/stack-guard.svg)

## A guard under the stack

flip-link puts the stack below the statics, so an overflow runs off the bottom
of RAM instead of into `LOOP_TIMING`. One line in
[`firmware/.cargo/config.toml`](https://github.com/guy-with-a-why/telemetry-blackbox/blob/e8111ae16dbece77d563f266be92ae2038425139/firmware/.cargo/config.toml#L8)
makes flip-link the linker, and mise installs flip-link 0.1.12 for CI and for
me.

flip-link alone catches nothing in Renode, because Renode ignores stores below
SRAM. On my first flip-link run the dive went through `0x2000_0000` and kept
going, 150 MB below SRAM, with 35 million warnings in a 4.4 GB log. On silicon
the store would fault, but as an imprecise bus fault. A store goes through a
write buffer, so the fault can land a few instructions after the guilty store,
and the stacked return address points at the wrong place.

So the firmware also sets up
[an MPU guard region](https://github.com/guy-with-a-why/telemetry-blackbox/blob/e8111ae16dbece77d563f266be92ae2038425139/firmware/src/main.rs#L191-L206),
which is no-access memory at the bottom of the stack. The first store into the
guard faults on that exact instruction, in Renode and on silicon. The guard's
base comes from cortex-m-rt's `_stack_end` symbol, which the linker sets for
each build. flip-link sets `_stack_end` to `0x2000_0000` today. If the layout
changes, the next build moves the guard with the stack, as long as flip-link
sets `_stack_end` right, which the
[flip-link section](#cross-checking-flip-links-sums) checks.

I first sized the guard at 32 bytes, the MPU's smallest region. That was
wrong. A function claims its whole frame in one move of the stack pointer,
then stores into the frame in whatever order the compiler picks. A frame over
32 bytes that stores its lowest slot first can step clean over a 32-byte
guard, and #6's telemetry buffers will reach 280 bytes. The guard is now 1 KB,
more than any frame in the firmware, and a test pins the size. 1 KB out of 128
KB of stack buys a fault that lands for every frame the firmware has.

With the guard and no drill, the loop ran 3,000 ticks in 3 s with a worst
jitter of 125 ns, same as before.

## A handler with nowhere to stand

The first guarded run in the spike locked up. The program counter read
`0xEFFF_FFFE`, the core's mark for a lockup. A lockup is a fault inside the
HardFault handler, and nothing can catch that fault, so the core stops dead
until a reset.

On every exception the core pushes eight registers, the exception frame, onto
the current stack before the handler's first instruction runs. With the stack
pointer already in the guard, the core's pushes for the frame hit the guard as
well, and `CFSR`, the register that says which fault happened, set `MSTKERR`,
a fault while stacking. Then my Rust handler pushed onto the same broken
stack. The spike also had `.bss` inside the guard, which made the lockup
certain. The core's pushes into the guard happen in any build.

The spike's first fix moved MSP, the main stack pointer, back to the top of
the main stack. After a shallow fault the frame sits near the top, where the
handler's own pushes would overwrite the frame unread, so I dropped that move
for the real build.

The fix in the real build is
[nine instructions of assembly](https://github.com/guy-with-a-why/telemetry-blackbox/blob/e8111ae16dbece77d563f266be92ae2038425139/firmware/src/failure.rs#L30-L56).
HardFault enters through a naked function, a function with no compiler-made
prologue. The function reads MSP, clears `FPCCR.LSPACT`, then points MSP at a
1 KB fault stack of its own and branches to Rust with the old MSP. A set
`LSPACT` means the core still owes the faulting stack a save of the
floating-point registers, and the handler's first float instruction would make
that save into the guard. Nothing touches the faulting stack now. The record
keeps the old stack pointer, so I still know where the stack died.

The handler reads the stacked frame only when all eight words sit inside the
stack and `CFSR` shows no stacking fault. A frame outside the stack is
recorded as unreadable, never guessed at. I leave MemManage, the fault for an
MPU breach, switched off, so the breach escalates to HardFault and one handler
covers every fault. `HFSR`, HardFault's status register, then shows `FORCED`.

The record also carries the tick count and the attitude at the moment of the
stop. Reading the attitude from a fault handler needed one change first,
flagged in
[a comment on #201](https://github.com/guy-with-a-why/telemetry-blackbox/issues/201#issuecomment-7336551991).
The attitude uses a sequence count. The writer bumps a counter before and
after each write, so a reader that sees an odd count, or a count that moved,
knows the copy was half written.

`read` used to spin until the count settled. The loop writes the attitude at
priority 0, the highest an interrupt can have, and HardFault runs at −1, above
every interrupt. A HardFault handler that stopped the writer mid-write and
then called `read` would spin forever, because the writer can't finish until
the handler returns.
[`try_read`](https://github.com/guy-with-a-why/telemetry-blackbox/blob/e8111ae16dbece77d563f266be92ae2038425139/firmware/src/lib.rs#L122-L137)
makes one attempt and returns `None` on a half-written copy. `read` is now
`try_read` in a loop.

![Four causes on the left. A stack push into the guard and an undefined instruction both enter HardFault, which moves to its own stack. HardFault and a panic both write the fault record in CCM, with the cause, the registers, the tick count and the attitude, then the chip resets. A loop that stops leaves the watchdog unfed for 100 ms, and the watchdog resets the chip with no record written. The next boot reads the record, then marks the run running.](../diagrams/fault-record.svg)

## Reading the record back

The first thing `main` does after setting up the guard is read the record and
`RCC_CSR`. The boot code copies both into a static,
[`BOOT`](https://github.com/guy-with-a-why/telemetry-blackbox/blob/e8111ae16dbece77d563f266be92ae2038425139/firmware/src/main.rs#L69),
clears the reset flags, then marks the record as running. `BOOT` holds both
for [#6](https://github.com/guy-with-a-why/telemetry-blackbox/issues/6) to
send over the wire. A fault or panic handler overwrites the running mark with
the cause. So if the next boot finds the running mark still there, the run
stopped without a handler: the watchdog, a lockup, the reset pin or a debug
probe. Power lost long enough to empty CCM leaves no record at all, so that
run reads as a power-on. On silicon `RCC_CSR` tells the causes apart. In
Renode the running mark is the only way to see that the watchdog fired.

`runMacro $boot` prints what the boot code found. This is `just drill stack`,
then the button, then the macro:

![just drill stack builds the firmware with the stack-drill feature and boots Renode. The green LED log toggles every half second. After gpioPortA.UserButton Press, Renode logs a reset with SYSRESETREQ and the LED starts toggling again. runMacro $boot prints reset flags brown-out, pin, power-on, then last stop fault in exception 3, CFSR 0x00000092, HFSR 0x40000000, MMFAR 0x200003F4, BFAR 0x00000000, SP 0x200003D8, stacked frame outside the stack so not read, and ticks 270 with the attitude after 270 updates. runMacro $timing shows 2,511 ticks with no overruns and a max jitter of 125 ns.](assets/2026-12-13-stack-drill.gif)

Exception 3 is HardFault. `CFSR` `0x92` decodes as three bits: a data access
broke the MPU's rules, the bad address is valid and the fault hit while
stacking. `MMFAR`, the bad address, is `0x2000_03F4`, inside the guard and 12
bytes below the guard's top. The stack pointer, `0x2000_03D8`, sat in the
guard too, so the core's pushes faulted in the guard and the handler left the
frame unread. SYSRESETREQ is the bit that asks the chip to reset itself, and
the next boot was flying again inside the same half second. `$timing` counts
from that boot, and the board ran 2,511 clean ticks after the fault.

Two more drills leave their own marks. `just drill fault` runs `udf`, an
instruction the core refuses on purpose. The record shows `CFSR`
`0x0001_0000`, an undefined instruction, and a stacked return address of
`0x0800_20C6`, which `llvm-objdump` shows is the `udf` itself.
`just drill panic` records the panic's site, `src/drill.rs:47:5`.

## The watchdog

The independent watchdog, the IWDG, counts down on its own 32 kHz oscillator
and resets the chip unless something reloads the count in time. Reloading is
called feeding the watchdog. Once started, the IWDG can't be stopped. `main`
starts the watchdog straight after the clocks come up, so a hang before the
loop's first tick resets the chip too. The loop then feeds the watchdog once a
tick, with a 100 ms timeout. That's 100 missed ticks. The 32 kHz oscillator is
less precise than the clock the loop runs on, so the margin is wide on
purpose. Without a drill, the loop ran 3,000 ticks with no reset.

`just drill stall` enters a critical section that never ends, so TIM3, the
timer whose interrupt runs the loop, never fires and nothing feeds the
watchdog:

![just drill stall builds the firmware with the stall-drill feature and boots Renode. The green LED log toggles every half second. After gpioPortA.UserButton Press, Renode logs iwdg: Watchdog reset triggered!, and the LED starts toggling again. runMacro $boot prints reset flags brown-out, pin, power-on, then last stop no handler ran (watchdog, lockup, reset pin or probe).](assets/2026-12-13-stall-drill.gif)

The watchdog fired 100 ms into the stall, and the LED was toggling again 10 ms
after the reset. The reset flags still say brown-out, pin and power-on,
because Renode's `RCC_CSR` never changes. On silicon the flags would read
watchdog and pin, because every internal reset also pulses the reset pin.

## Cross-checking flip-link's sums

Nothing checked flip-link's `_stack_end`, the guard's base, against the layout
the linker wrote.

flip-link links the firmware twice. The first link is the normal layout, with
the statics at the bottom of RAM. flip-link then reads the `RAM` line in
`memory.x`, works out a smaller region at the top for the statics and links
again, handing the linker `_stack_start` and `_stack_end`. flip-link never
reads back the ELF that the second link writes. If flip-link's idea of `RAM`
and the linker's ever differ, the statics stay at the bottom, `_stack_end`
still points at them and the guard covers `.data` and `.bss`.

So I built that layout on purpose, with rust-lld alone and `_stack_end` moved
onto the statics. The boot code's first write to `BOOT`, at `0x2000_0120`, hit
the guard. HardFault saved the record and reset the chip, and the next boot
did the same, 10,000 times in 1 s of virtual time, all before the watchdog
started. The same firmware linked by flip-link ran with no resets.

Nothing links that way today. flip-link 0.1.12 and its `main` branch both get
this `memory.x` right. Still, I'd rather a bad layout failed the build than
reset a board 10,000 times a second. A check at boot comes too late, because
by then the image is on the board and a reset only faults again.
[`memory.x` now asserts](https://github.com/guy-with-a-why/telemetry-blackbox/blob/e8111ae16dbece77d563f266be92ae2038425139/firmware/memory.x#L21-L25)
that no static lies between `_stack_end` and `_stack_start`, and a link that
breaks the rule stops with an `ERROR(memory.x)` line saying so. Both of
flip-link's links pass. `just test`
[forces the bad link](https://github.com/guy-with-a-why/telemetry-blackbox/blob/e8111ae16dbece77d563f266be92ae2038425139/scripts/stack-range-check.sh)
and expects the error, and the flashed image is the same 22,944 bytes with or
without the check.

My first draft of the check asserted only that `_stack_start` sat at the top
of RAM. A misread can leave `_stack_start` at the real top and the guard on
the statics, and that assertion passes. The forced link in `just test` builds
that layout, so a check like the first draft now fails the test.
[ADR 9](../adr/0009-stack-range-check.md) has the rest of the weighing.

## What's next

The record is waiting for a reader.
[#6](https://github.com/guy-with-a-why/telemetry-blackbox/issues/6) sends
telemetry over the UART, and `BOOT` goes with the first frames, so the ground
station sees the last stop. #201 is closed, and the
[stack drill runbook](../runbooks/stack-drill.md) keeps every run side by
side, from #198's to the 1 KB guard's.
[ADR 8](../adr/0008-guarded-stack-and-fault-record.md) records the CCM record
and the guard, and [ADR 9](../adr/0009-stack-range-check.md) the link-time
check, because every later change sits on that memory layout.

The biggest risk is my CCM model. If the model keeps words that silicon
wouldn't, the drills prove less than they seem to. The fallback is a real
board. Once I buy one, a probe can read CCM after each drill and `RCC_CSR` can
confirm every cause.

## Further reading

- [flip-link](https://github.com/knurling-rs/flip-link): how flip-link swaps
  the stack and the statics, and why the result faults on overflow. Its
  [`src/main.rs`](https://github.com/knurling-rs/flip-link/blob/a14415c3ffbee32231f1ece4175857d69964009e/src/main.rs#L90)
  shows the two links.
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
The guard faults on the exact push, in Renode and on silicon.

</details>

<details>
<summary>Why did the first guarded HardFault lock up?</summary>

The core's pushes for the exception frame hit the guard, then the handler
pushed onto the same stack. A fault inside HardFault is a lockup.

</details>

<details>
<summary>How does the next boot know the watchdog fired, when RCC_CSR never
changes in Renode?</summary>

The boot code marks the record running, and only a handler overwrites the
mark. A running mark at the next boot means no handler ran.

</details>

<details>
<summary>Why does a fault handler need try_read?</summary>

HardFault runs above the loop, so the handler can stop the writer mid-write,
and the writer can't finish until the handler returns. A reader that retries
would spin forever.

</details>

<details>
<summary>What does CFSR 0x92 say?</summary>

A data access broke the MPU's rules, the bad address in `MMFAR` is valid and
the fault hit while stacking the exception frame.

</details>

<details>
<summary>Why does memory.x check the stack's range when flip-link sets
that range?</summary>

flip-link never reads back the ELF its second link writes. If flip-link's
`RAM` and the linker's disagree, the guard lands on the statics and every boot
faults. The `ASSERT` fails that link instead.

</details>
