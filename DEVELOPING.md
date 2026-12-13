# Developing

How I set up a machine, build the project and check a change. The rules for
branches, commits and pull requests are in [CONTRIBUTING.md](CONTRIBUTING.md).

## Set up

You need Linux with KVM and about 11 GB of free memory.

```bash
mise install    # just, D2, uv, kubectl, Helm, mdBook, gitleaks and the cargo tools
just bench      # checks the tools mise doesn't install
```

Rust is pinned in `rust-toolchain.toml`, with the `thumbv7em-none-eabihf`
target. Multipass, Renode, probe-rs and the ClickHouse client are installed by
hand.

## Build and test

```bash
just lint       # rustfmt, Clippy and Ruff, warnings as errors
just test       # host tests, a firmware build and the bbcheck tests
just coverage   # line coverage across Rust and Python
```

The host crates (`gateway/`, `pipeline/`) share the root workspace. The
firmware has its own workspace in `firmware/`, because it only builds for the
microcontroller. bbcheck is a uv project in `tools/bbcheck/`.

## Fuzz

```bash
just fuzz       # fuzz the loop's recorder for 60 s; just fuzz 600 for longer
```

cargo-fuzz needs nightly, so `firmware/fuzz/` pins a dated one, which rustup
installs on first use. After each tick the target checks the recorder's counts
against invariants that hold whatever the counting rules. It then checks
arbitrary ticks against the rules restated in wide integers, and a steady
timer's against counts known in advance. The corpus and any input that fails
stay under `firmware/fuzz/target/`. To replay a failure:

```bash
cd firmware/fuzz && cargo fuzz run recorder target/artifacts/<file> -- -artifact_prefix=target/artifacts/
```

CI fuzzes for 60 s on a pull request that touches `firmware/` and for 10 minutes
on Mondays.

## Fly the firmware

```bash
just fly        # build the firmware and boot it on the simulated board
```

The control loop toggles the board's green LED every 500 ticks, and Renode
logs each change. `runMacro $timing` at the monitor prompt prints the ticks,
overruns, missed ticks, worst jitter and anomalies so far.
`runMacro $attitude` prints the latest roll, pitch and yaw the loop estimated
from its modelled IMU, how many ticks have updated them and how often the
filter has reset. `runMacro $boot` prints why the last run stopped and the
reset flags boot found. Renode zeroes its RAM on every reset, but the board
model keeps CCM RAM, where the fault record lives, as the chip does. Type
`quit` to stop Renode.

## Drills

```bash
just drill stack   # overflow the stack into its guard
just drill fault   # run an undefined instruction
just drill panic   # panic
just drill stall   # mask interrupts for good, so the loop stops feeding the watchdog
```

A drill breaks the firmware on purpose, behind a cargo feature that's off by
default. `gpioPortA.UserButton Press` in the monitor starts the drill. The
stack drill dives down the stack with interrupts masked, 32 bytes a frame,
until a 1 KB no-access MPU region at the bottom of the stack stops the dive
with a fault. flip-link puts the stack below the statics, so the dive never
reaches them.

Every fault and panic saves why to the fault record, then resets the chip.
The independent watchdog runs from boot and the loop feeds it every tick, so
the watchdog resets the chip 100 ms after the loop stops. After a drill,
`runMacro $boot` shows what the last run saved. A stall leaves no cause, only
the mark that the run never finished.

## Docs and diagrams

```bash
just diagrams   # render every D2 file in docs/diagrams/
just docs       # build the site into book/
```

## Before I push

```bash
just audit      # scan the history for secrets
```

CI runs the same recipes, so a green run here means a green run there.

## Releases

release-please opens a release pull request from the commits on `main`.
Merging it bumps every version, writes the changelog and tags the release. See
[changelog.d](changelog.d/README.md).
