# STM32N6570-DK bench

A first hardware run of `dseg` without probe-hs: the STM32N6570-DK's on-board STLINK-V3EC
is the probe, and a small firmware image (`firmware/`) runs from SRAM and talks over RTT.
Nothing is written to flash or fuses, and the chip is never reset.

## Setting up the board

1. Set BOOT1 to 1 (development boot) and BOOT0 to 0, then power-cycle the board. In
   development boot the boot ROM opens debug access and waits for a debugger.
2. Plug the USB cable into the board's ST-LINK USB-C port.
3. On Windows, install ST's ST-LINK USB driver (STM32CubeProgrammer installs it). The
   ST-LINK firmware must be V3J2 or later; STM32CubeProgrammer can update it.
4. Close STM32CubeIDE and STM32CubeProgrammer so that the ST-LINK is free.

If the board was reset since it was powered (the reset button, or a tool's reset), debug
access is closed again on recent N6 silicon: power-cycle it.

## Running

From the repository root, in PowerShell:

```
.\bench\stm32n6\bench.ps1
```

It builds `dseg` and the firmware, starts a private `dseg daemon`, runs the checks, and
prints a table of results. The firmware needs the `thumbv8m.main-none-eabihf` target,
which `rust-toolchain.toml` installs. `-SkipBuild` reuses earlier builds, `-SpeedKhz`
sets the SWD clock (8000 by default), `-Probe` picks the probe (an ST-LINK when several
are plugged in, or any other probe by its id or serial, such as probe-hs; see
[docs/probe-hs-bring-up.md](../../docs/probe-hs-bring-up.md)), and `-Simulate` runs
against a simulated STM32N6 to try the script without a board.

Each run writes `logs/bench-<time>.log` (every call and answer), `logs/bench-<time>.json`
(the results table) and the daemon's journal.

## What it checks

| Check | What it shows |
|---|---|
| The ST-LINK is listed | USB discovery and the ST-LINK driver |
| A session opens and finds an STM32N6 | SWD through the ST-LINK, `TARGETID` identification, the Cortex-M55 behind access port 1 |
| chip.info describes the N6 | Core features (TrustZone, FPU, comparators) and the memory map |
| SRAM writes read back | Memory access through the ST-LINK's memory commands |
| SRAM throughput | 64 KiB written and read back, timed in the engine |
| Halt, registers, step, resume | Run control on the M55 |
| The bench firmware loads into SRAM and starts | `flash.program` of an ELF into RAM, started from its vector table without a reset |
| The firmware runs | Reads by symbol, and a variable that changes while the core runs |
| RTT lines arrive, and a line comes back echoed | RTT up and down channels through the daemon |
| A breakpoint in the running loop | FPB revision 2 on the M55 |
| The session closes and leaves the firmware running | Detach without a reset |
| `dseg rtt` and `dseg rtt send` | The standalone RTT tools on the same board |

## The firmware

`firmware/` is a dependency-free `no_std` program linked to run from AXISRAM2 at
0x3418_0400, where ST's tools load first-stage programs in development boot. It sets up
nothing but SysTick, prints `tick=N counter=N echoed=N` lines on RTT channel 0, echoes
lines received on down channel 0 as `echo: <line>`, and keeps `BENCH_COUNTER` rising and
`BENCH_MAGIC` at 0x4E36_B00F for checks by symbol. Build it on its own with
`cargo build --release` in `firmware/`.

## GDB and VS Code

Two more scripts test `dseg gdb` on the same board, after `bench.ps1` has built everything.
Each starts a private daemon and `dseg gdb`, attaches without a reset, and leaves the bench
firmware running at the end. Both need arm-none-eabi-gdb; give its full path with `-Gdb`
when an older one comes first on PATH.

```
.\bench\stm32n6\gdb.ps1 -SkipBuild -Gdb 'C:\Program Files (x86)\Arm GNU Toolchain arm-none-eabi\13.2 Rel1\bin\arm-none-eabi-gdb.exe'
.\bench\stm32n6\vscode.ps1 -SkipBuild -Gdb '...\arm-none-eabi-gdb.exe'
```

`gdb.ps1` drives GDB through its machine interface (GDB/MI), as IDEs do: `load` into SRAM
and `compare-sections`, `monitor reset halt` and `run` (which on the N6 start the program
again from its vector table rather than reset the chip), a breakpoint on `main`, an agent
reading memory while GDB holds control and being refused a resume, a watchpoint,
instruction steps, continue and interrupt, a deliberate fault (an undefined instruction in
scratch SRAM) with `monitor fault` and a restart to recover, 64 KiB written and read back
through GDB, and a detach that leaves the firmware running. `-Simulate` runs it against a
simulated STM32N6, which runs no firmware, so only the checks up to `run` pass there.
Checks that need the core stopped at `main` are skipped, not failed, when `run` does not
get there. On the DK with GDB 13.2 all ten pass, with about 340 KiB/s written and 290 KiB/s
read through GDB.

`vscode.ps1` runs VS Code with the Cortex-Debug extension in a window of its own, with a
fresh profile, and the test in `vscode/` starts the configuration a person would write:

```json
{
  "type": "cortex-debug",
  "request": "launch",
  "servertype": "external",
  "gdbTarget": "localhost:3333",
  "executable": "bench/stm32n6/firmware/target/thumbv8m.main-none-eabihf/release/n6-rtt-bench",
  "runToEntryPoint": "main"
}
```

It checks that the launch stops at `main`, watches, the variables view and memory reads,
a line breakpoint, pause and continue, step over, Cortex-Debug's reset button and stopping
the session, and logs every debug adapter message to `logs/vscode-<time>.log`. On the DK
with VS Code 1.151.1, Cortex-Debug 1.12.1 and GDB 13.2, all eight checks pass. Stopping
the session drops GDB's connection rather than detaching, and `dseg gdb` then lets the core
run as a detach would; the last check makes sure the firmware runs afterwards without
anything resuming it.
