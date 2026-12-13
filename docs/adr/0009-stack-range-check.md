# 0009. A link-time check on the stack's range over trusting flip-link's layout

- **Status:** Accepted
- **Date:** 2026-12-13
- **Issue:** #201

## Context

ADR 8 puts a 1 KB no-access MPU region at `_stack_end`, and flip-link sets
`_stack_end`. Nothing checked that value against the layout the linker wrote.

- flip-link links twice. The first link is the normal layout, with the statics
  at the bottom of RAM. flip-link then reads the `RAM` line in `memory.x`,
  works out a smaller region at the top and relinks with `--defsym` for
  `_stack_start` and `_stack_end`.
- flip-link reads `memory.x` line by line and never reads back the ELF the
  second link writes. Its source carries a `TODO` to assert where the stack
  starts. [knurling-rs/flip-link#103](https://github.com/knurling-rs/flip-link/issues/103)
  is a `memory.x` that flip-link misread and still linked.
- If flip-link's `RAM` and the linker's ever differ, the statics stay at the
  bottom of RAM and `_stack_end` still points there. The guard then covers
  `.data` and `.bss`.
- I linked the #201 stack that way, with rust-lld alone and
  `--defsym=_stack_end=__sdata`, and booted it in Renode. Boot's first write
  to `BOOT` faulted at `0x2000_0120`. HardFault saved the record and reset the
  chip, 10,000 times in 1 s of virtual time, before the IWDG started. The same
  firmware linked by flip-link ran with no resets.
- Without the guard the same layout leaves the stack above the statics, and an
  overflow writes over them as the drill did in #198.
- Nothing in the #201 stack links that way today. flip-link 0.1.12 and its
  `main` branch give the same correct layout for this `memory.x`.

## Decision

- `firmware/memory.x` asserts that no static lies between `_stack_end` and
  `_stack_start`, with `__euninit <= _stack_end || __sdata >= _stack_start`.
  A link that breaks the rule fails with an `ERROR(memory.x)` message that
  names the stack's range.
- Both of flip-link's links pass. The first has `_stack_end` after the
  statics, and the second has `_stack_start` below them.
- `scripts/stack-range-check.sh` links with rust-lld alone and
  `--defsym=_stack_end=__sdata`, and expects the `ASSERT` to fail. `just test`
  runs the script.

## Options I turned down

- **Trusting flip-link with its version pinned.** A pin keeps out new
  flip-link bugs and keeps the ones the pinned version has. Every edit to
  `memory.x` still goes through the same line-by-line reader.
- **Asserting `_stack_start == ORIGIN(RAM) + LENGTH(RAM) || __sdata >= _stack_start`.**
  That was my first draft. A misread that puts `_stack_start` at the real top
  of RAM passes this check and still leaves the guard on the statics.
- **A check in `guard_stack` at boot.** The image is already on the board by
  then, and the only way out is a reset, which is the loop above.
- **A CI step that reads the ELF with `llvm-nm`.** It catches the same layouts
  in CI alone. The `ASSERT` stops every build, local and drill builds
  included.
- **Dropping flip-link for the guard alone.** ADR 8 turned this down. The
  check keeps flip-link's layout and makes a wrong one fail the build.

## Consequences

- A layout with statics in the stack's range fails the link, with flip-link
  or without it.
- The `ASSERT` sees only the link it runs in.
- The image doesn't change. A correct link gives the same layout as before.
- `just test` links the firmware once more, in
  `firmware/target/stack-range-check`. The first run takes about 15 s and
  later runs take under 1 s.
- The check names cortex-m-rt 0.7.7's `__sdata`, `__euninit` and
  `_stack_end`. A cortex-m-rt release that renames them breaks the link, and
  the check moves with the new names.
- I'd revisit this if flip-link starts checking its own output. The `ASSERT`
  can stay as a second check, since it costs nothing at run time.

## References

- [ADR 8](0008-guarded-stack-and-fault-record.md): the guard at `_stack_end`
- flip-link's [`src/main.rs`](https://github.com/knurling-rs/flip-link/blob/a14415c3ffbee32231f1ece4175857d69964009e/src/main.rs#L90):
  the two links and the `TODO` on `_stack_start`
- [knurling-rs/flip-link#103](https://github.com/knurling-rs/flip-link/issues/103):
  a `memory.x` flip-link misread and still linked
- cortex-m-rt's [`_stack_start` and `_stack_end`](https://docs.rs/cortex-m-rt/0.7.7/cortex_m_rt/):
  the symbols the check compares
- [`ASSERT` in linker scripts](https://sourceware.org/binutils/docs/ld/Miscellaneous-Commands.html)
