# dseg

dseg, the **Debug Server for Embedded Gear**, is an open, AI-first debug probe ecosystem:
probe hardware, probe firmware, a host-to-probe wire protocol, a Rust host core with a C
ABI, and a command line and MCP surface that AI agents can drive as easily as people can.

![probe-hs Rev A, rendered from its board file with the project's own 3D models](docs/images/probe-hs-3d.png)

The command is `dseg`, and the crates, environment variables and C symbols share that
prefix. The project is not related to the [DSEG](https://github.com/keshikan/DSEG)
seven-segment font.

The host tools and the probe firmware are written from scratch: the host core does not
wrap or depend on existing debug stacks or vendor libraries. The exception is
[`pi-funprog`](firmware/pi-funprog/), the Raspberry Pi programmer for a new board's first
firmware, which builds on [ch32fun](https://github.com/cnlohr/ch32fun)'s MIT-licensed
programmer code, fetched at build time.

## What's here

- **probe-hs**, our own high-speed debug probe: a 64 × 38 mm board with 480 Mbit/s USB-C,
  SWD and JTAG, SWO, a virtual COM port and target I/O from 1.2 to 5.5 V, aimed at what
  SEGGER's J-Link BASE does. Rev A is ordered from JLCPCB, and it has a 3D-printed case.
  Rev B, designed, fixes Rev A's target-power protection.
  See [probe-hs](#probe-hs).
- **Probe firmware** for it, in [`firmware/`](firmware/): CMSIS-DAP v2 and our native wire
  protocol over high-speed USB, SWO, the virtual COM port and target power, with a USB DFU
  bootloader for updates.
- **A host engine in Rust** that drives CMSIS-DAP v2 probes and ST-LINK/V2 and V3: ADIv5
  and ADIv6, Cortex-M run control, breakpoints, watchpoints and fault diagnosis, and flash
  programming for STM32F4, nRF52 and RP2040, plus any other Cortex-M chip by name through
  its vendor's CMSIS-Pack.
- **RTT tools** (`dseg rtt`): every channel at once, decoded (text, defmt, COBS, CBOR),
  timestamped, recorded, searchable and plotted, across resets.
- **One API for people and agents**, served by a debug server (`dseg daemon`) that shares
  each target between its clients: an **MCP server** (`dseg mcp`) for AI agents, a **GDB
  server** (`dseg gdb`) for GDB and the IDEs that drive it, and the `dseg` command line.
- **A desktop app** (`dseg app`): an RTT viewer and flasher with source-level debugging and a
  log of what people and agents did. See [The app](#the-app).
- Two more boards: [probe-lite](hardware/probe-lite/), a low-cost full-speed probe (parts
  placed, not routed), and the [target adapter](hardware/target-adapter/) (routed), which
  takes probe-hs's 20-pin header to five other common debug connectors.

[Status](#status) says what has run on real hardware so far. To try it,
[docs/getting-started.md](docs/getting-started.md) goes from installing to flashing a board
and adding the MCP server to Claude Code, and `dseg app --sim` runs everything on a
simulated board, with no hardware.

## probe-hs

![probe-hs Rev A from above, rendered from its board file](docs/images/probe-hs-top.png)

probe-hs is the project's own probe. [hardware/probe-hs](hardware/probe-hs/) has the
design in full; in short:

| | |
|---|---|
| Host link | USB 2.0 high speed (480 Mbit/s), USB-C |
| MCU | WCH CH32V305GBU6: 144 MHz RISC-V with a high-speed USB controller and PHY |
| Target interface | SWD and JTAG clocked from SPI at up to 18 MHz (36 MHz worth trying for SWD), SWO, a virtual COM port, nTRST and reset |
| Target voltage | 1.2 to 5.5 V, with a 74LVC1T45 translator on every line |
| Target power | 3.3 V on VTREF, switched, about 300 mA. Rev B feeds it from a regulator of its own, so a target with a higher supply can't reach the probe's 3.3 V rail; on Rev A, as ordered, the interlock meant to stop that doesn't work (see [Target power](hardware/probe-hs/README.md#target-power)) |
| Connectors | J-Link's 20-pin 2.54 mm and Arm's 10-pin 1.27 mm Cortex Debug, both keyed box headers. The [target adapter](hardware/target-adapter/) adds STM32's STDC14, TI's 14-pin JTAG, Arm's 20-pin Cortex Debug+ETM and Raspberry Pi's 3-pin debug connector |
| Board | 64 × 38 mm, two layers, every fitted part on the top side so JLCPCB assembles it in one pass |
| Parts | about $4.51 for one board and $2.51 each at 1,000 (Rev B), at JLCPCB's prices in December 2026 |

The board is a Waffle EDA project. The renders on this page come from its board file and
from 3D models we draw ourselves ([`tools/models3d`](hardware/probe-hs/tools/models3d/)),
each from the maker's drawing or the package's standard outline.

A new board gets its first firmware through its test pads, from a WCH-LinkE or from a
Raspberry Pi's GPIO pins with [`pi-funprog`](firmware/pi-funprog/); after that it updates
itself over USB. [docs/probe-hs-bring-up.md](docs/probe-hs-bring-up.md) is the checklist
for the first boards.

### The case

| The case, closed over the board | Inside the lid |
|---|---|
| ![The two-part case with the board inside, rendered in SolidCraft](docs/images/probe-hs-case.png) | ![The inside of the lid, with an M2 label beside each insert boss](docs/images/probe-hs-case-lid.png) |

A two-part case prints in PETG without supports, in about an hour and 18.5 g. M2 screws
from below hold the base, the board and the lid together, in heat-set inserts in the lid.
The lid has openings for the USB-C and both headers, a tube over each LED for a 3 mm light
pipe, and a flex tab that presses the BOOT button. The closed render predates the inserts.
The case is designed in SolidCraft, and its files aren't in the repository yet.

## Architecture

The project is built in layers. Each one talks only to the layers next to it.

| Layer | What it is | Where |
|-------|------------|-------|
| 1. Probe hardware | The physical probes, probe-hs and probe-lite, and the target adapter: target connectors, level shifting, target power and sensing, USB. | [`hardware/`](hardware/) |
| 2. Probe firmware | Runs on probe-hs. Drives SWD/JTAG, SWO, the virtual COM port and target power, and serves CMSIS-DAP v2 and the native wire protocol over high-speed USB. A USB DFU bootloader updates it. | [`firmware/`](firmware/) |
| 3. Host-to-probe protocol | Framed, batched requests and responses between host and probe. This crate is the host's side; the firmware has its own in C++, and tests run the two against each other. | [`crates/dseg-proto`](crates/dseg-proto) |
| 4. Host core library | Probe abstraction, CMSIS-DAP v2, ST-LINK/V2 and V3, and SEGGER J-Link (SWD) over USB, ADIv5/ADIv6 debug and access ports (including multi-drop SWD), memory access, Cortex-M run control, breakpoints, watchpoints and fault decoding, chip detection and flash programming (STM32F4, nRF52, RP2040; STM32N6 programs load into SRAM; any other Cortex-M chip through its vendor's CMSIS-Pack and flash algorithms), record/replay of probe traffic, device discovery. Exposed to other languages through a C ABI. | [`crates/dseg-core`](crates/dseg-core), [`crates/dseg-pack`](crates/dseg-pack), [`crates/dseg-capi`](crates/dseg-capi) |
| 4b. Engine | Owns every probe of a process and shares each attached target between any number of clients: async sessions, a cached state snapshot, halt/reset events, and a guard on irreversible writes. Every client (API, MCP, CLI, RTT) builds on it. | [`crates/dseg-engine`](crates/dseg-engine) |
| 4c. RTT | SEGGER RTT on every channel at once: control block discovery, decoders (text with levels and ANSI, defmt, COBS, CBOR), host timestamps, recording, a query language, summaries and plots. Survives resets and marks the gaps. | [`crates/dseg-rtt`](crates/dseg-rtt) |
| 4d. Bench | Runs the same reads and flashes through the engine and through the probe-rs command line tool (never linked) on a real board, reports differences and timings, and records each engine session so the test suite replays it without the board. | [`crates/dseg-bench`](crates/dseg-bench) |
| 4e. Symbols | ELF and DWARF: functions, inlined frames, source lines, CFI unwinding, local and global variables, and C expressions over them. | [`crates/dseg-sym`](crates/dseg-sym) |
| 5. The API | One typed, versioned API for every client: 49 methods over JSON-RPC, each with a JSON schema, a one-line summary in every answer, the target's state, suggested next calls, and errors that say how to recover. The debug server (`dseg daemon`) implements it on the engine and adds leases, confirmations for irreversible steps, a journal, events and idempotent retries. | [`crates/dseg-api`](crates/dseg-api), [`crates/dseg-server`](crates/dseg-server) |
| 6. Clients | An MCP server for AI agents, a GDB server for GDB and the IDEs that drive it, and a command line tool that people and scripts use the same way. | [`crates/dseg-mcp`](crates/dseg-mcp), [`crates/dseg-gdb`](crates/dseg-gdb), [`crates/dseg-cli`](crates/dseg-cli) |
| 7. App | A desktop app for people: a lightweight RTT viewer and flasher, debug views, probes and an activity log of what agents did. A client of the API like any other, served on localhost by `dseg app`. | [`app/`](app/), [`crates/dseg-web`](crates/dseg-web) |

### Design notes

- **Batching first.** USB round trips dominate debug performance, so the protocol's
  central command is a batch of debug-port and access-port register operations. The probe
  hides the SWD posted-read pipeline and WAIT retries; every read in a batch returns the
  value of the register it names.
- **One protocol implementation.** `dseg-proto` encodes into and decodes from caller
  buffers without allocating, so the same code runs in the probe firmware and on the host.
- **Testable without hardware.** `dseg-core` ships a simulated target (`dseg_core::sim`)
  that models DP banking, power-up acknowledges, sticky errors, MEM-AP auto-increment and
  the Cortex-M debug registers, with chip models (STM32F4, nRF52, RP2040) whose flash
  controllers behave like the real ones and an ARMv6-M interpreter that runs vendors'
  flash algorithms against them, plus a loopback transport that serves
  wire-protocol frames the way probe firmware would. Sessions that the bench records on
  real boards replay as tests; none are checked in yet.
- **Agents first.** Every client, the MCP server and the command line included, goes
  through the same API, so anything a person can do an agent can do, and the other way
  round. Answers are bounded and say what happened in one line; long operations block
  until something happens instead of being polled; every error carries a hint and the
  calls that would fix it. Commands print summaries for people and JSON (`--json`) for
  programs.

## Repository layout

```
crates/
  dseg-proto/   wire protocol: frame header, commands, transfer batches (no_std)
  dseg-core/    host core: probe trait, ADI, memory, Cortex-M, chips, flash, USB discovery, simulator
  dseg-pack/    CMSIS-Packs: chips by name, with their memory maps and flash algorithms (FLM)
  dseg-engine/  the engine: probes, shared sessions, events, safety guard, flashing
  dseg-bench/   bench harness: diffs the engine against probe-rs on real boards, records runs
                and replays the recordings as tests (none checked in yet)
  dseg-rtt/     RTT: every channel decoded, recorded, queryable; telnet compatibility
  dseg-sym/     ELF and DWARF: symbols, source lines, unwinding, variables, expressions
  dseg-api/     the public API: method types, JSON schema (schema/), JSON-RPC transport
  dseg-server/  the debug server: the API on the engine, with leases, journal and events
  dseg-mcp/     MCP server over the API
  dseg-gdb/     GDB server over the API: the GDB remote protocol on TCP, for GDB and IDEs
  dseg-capi/    C ABI over dseg-core (cdylib); header generated to include/dseg.h
  dseg-web/     serves the app, and the API over a WebSocket, on localhost
  dseg-cli/     the `dseg` command line tool, including `dseg daemon`, `dseg mcp`, `dseg gdb` and `dseg app`
  dseg-launcher/  `dseg-app`, which opens the app from a desktop shortcut without a console window
app/           the desktop app's front end (TypeScript, React)
bench/         hardware bench runs on boards: stm32n6/ runs dseg on an STM32N6570-DK through
               its on-board ST-LINK
firmware/
  probe/         probe-hs firmware, in C++: CMSIS-DAP v2, the native protocol, SWO, VCOM, target power,
                 and its USB DFU bootloader
  pi-funprog/    programs a new board's first firmware from a Raspberry Pi's GPIO pins
docs/          getting started, the support matrix in full, probe-hs bring-up, and the images
               in this README
hardware/      Waffle EDA projects: probe boards (probe-hs, probe-lite), target-adapter
packaging/     installers and release archives for Windows, macOS and Linux, udev rules, icons
```

## Installing

Installers for Windows (.msi), macOS (.pkg) and Linux (.deb, .rpm and .tar.gz, for x86-64
and 64-bit Arm) are on the [releases page](https://github.com/jefffhaynes/dseg/releases).
Each one installs `dseg`, a desktop entry for the app, and on Linux the udev rules that let
people use probes without root. [docs/getting-started.md](docs/getting-started.md) goes
from installing to connecting a probe, flashing, RTT, GDB and VS Code, and adding the MCP
server to Claude Code. [packaging/README.md](packaging/README.md) covers how releases are
built.

## Building

Install Rust with [rustup](https://rustup.rs). `rust-toolchain.toml` selects the stable
toolchain and the embedded targets, so the first build fetches what it needs.

```
cargo build
cargo test
cargo build -p dseg-proto --target thumbv8m.main-none-eabihf
```

On Windows the host build uses the MSVC toolchain.

CI ([`.github/workflows/ci.yml`](.github/workflows/ci.yml)) runs on every pull request and
every push to main, with the tests on Linux and Windows. The same tests run on macOS once a
day ([`macos.yml`](.github/workflows/macos.yml)), because GitHub often has no Mac free. A
[macOS run](https://github.com/jefffhaynes/dseg/actions/workflows/macos.yml) that shows as
cancelled got no Mac and tested nothing; the
[passing runs](https://github.com/jefffhaynes/dseg/actions/workflows/macos.yml?query=is%3Asuccess)
show when the tests last passed.

CI also fails on any change `cargo fmt` would make and on any clippy warning, so run these
before pushing:

```
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
```

It also checks the probe firmware's build, tests and style
([`firmware/probe`](firmware/probe/README.md#build-and-test) has the commands), the bench
firmware (`cargo fmt --check`, clippy and `cargo build --release` in
`bench/stm32n6/firmware`), the app (`npm run check:api`, `npm test` and `npm run build` in
`app/`), and `make test` in `firmware/pi-funprog`. Each run keeps the probe-hs firmware images
it built as an artifact.

List USB devices, recognised debug probes first:

```
cargo run -p dseg-cli -- list
cargo run -p dseg-cli -- list --probes --json
```

### RTT

`dseg rtt` shows every RTT channel live, timestamped by the host, and records everything
to a JSON Lines file. `--sim` runs it against a simulated board, so it works without
hardware:

```
cargo run -p dseg-cli -- rtt --sim                       # every channel, live and recorded
cargo run -p dseg-cli -- rtt --sim --halt-on /HardFault/ # halt the core on a match
cargo run -p dseg-cli -- rtt query 'around:/HardFault/,2s'
cargo run -p dseg-cli -- rtt summary                     # rates, step changes, top problems
cargo run -p dseg-cli -- rtt plot -s rpm,temp            # numbers from name=value lines
```

On a real target it attaches through the engine (`--elf app.elf` finds the control block
by symbol and decodes defmt). Typed lines go to down channel 0; `--telnet` serves channel 0
on J-Link's port 19021 so existing scripts keep working; `--until` and `--fail-on` turn it
into a CI step with an exit status. `dseg rtt --help` lists the rest.

### The debug server, `dseg call` and MCP

`dseg daemon` owns the probes and serves the API on a per-user socket (a named pipe on
Windows). Every other command starts it when it is not running. `--sim` adds a simulated
STM32F407 running real firmware, with its ELF and sources loaded when a session opens: it
logs over RTT, then hard-faults on a division by zero and is reset by its watchdog, every
twelve seconds of run time. Everything works on it without hardware, source lines,
backtraces and variables included:

```
cargo run -p dseg-cli -- daemon --sim &
cargo run -p dseg-cli -- call session.open
cargo run -p dseg-cli -- call core.run_until '{"until": [{"fault": true}], "timeout_ms": 20000}'
cargo run -p dseg-cli -- call fault.diagnose            # cause, faulting line, call stack, last logs
cargo run -p dseg-cli -- call core.backtrace '{"locals": true}'
cargo run -p dseg-cli -- call var.inspect '{"expression": "g_motor"}'
cargo run -p dseg-cli -- schema --list                   # every method, by tier
cargo run -p dseg-cli -- schema --method core.run_until  # one method's schema
```

`--sim demo` and `--sim steady` offer a generic Cortex-M4F instead, without symbols.

Each answer starts with a one-line summary and ends with suggested next calls, written as
`dseg call` commands. Calls that cannot be undone, such as writing option bytes, stop with a
confirmation request that only a person can grant, with `dseg confirm` at a terminal or in
an app. The journal (`--journal`, or `dseg call record.query`) shows who did what.

`dseg mcp` serves the same API to an AI agent over MCP on stdin and stdout, as task-level
tools (`--full` offers every method). With `dseg` installed (see [Installing](#installing),
or `cargo install --path crates/dseg-cli` after building the app's front end as in
[The app](#the-app)), add it to Claude Code:

```
claude mcp add dseg -- dseg mcp
```

or, for any MCP client that reads a JSON configuration:

```json
{ "mcpServers": { "dseg": { "command": "dseg", "args": ["mcp"] } } }
```

`dseg mcp` uses the daemon that is running, so to try it without hardware start
`dseg daemon --sim` first. The agent and a person at `dseg call` share the target: one of them controls it at a time,
a person can always take control from an agent, and the agent is told who has it.

### Chips

STM32F4, nRF52 and RP2040 chips are detected and flashed by code of our own, and STM32N6
chips are detected and load programs into SRAM. Any other Cortex-M chip works by name from its vendor's CMSIS-Pack, the device family pack that
Keil MDK, `cpackget` and pyOCD use: the engine reads the chip's memory map from the pack,
and runs the pack's own flash algorithms (FLM files) on the target to program it. Packs
installed in the CMSIS pack root (`$CMSIS_PACK_ROOT`, or `%LOCALAPPDATA%\Arm\Packs` on
Windows and `~/.cache/arm/packs` elsewhere) are found by themselves; `--pack` adds a
downloaded `.pack` file, an unpacked pack or a directory of packs.

```
cpackget add Keil::STM32L4xx_DFP                               # once: install the pack
cargo run -p dseg-cli -- call chip.search '{"query": "STM32L476"}'
cargo run -p dseg-cli -- call session.open '{"chip": "STM32L476RG"}'
cargo run -p dseg-cli -- rtt --chip STM32H745XIHx:CM4 --pack Keil.STM32H7xx_DFP.3.1.1.pack
```

A name may leave out the package and temperature codes (`STM32L476RG` for
`STM32L476RGTx`), and `name:core` picks one core of a multi-core chip. When no pack
describes the chip, the error says how to get one, naming the pack when the pack root's
index lists the chip. Packs don't carry everything a
hand-written family has: debug sequences (the pack's scripts for special connects and
resets) aren't run, the only writes guarded are those to the option bytes and OTP areas the
pack names, and an FLM built with Thumb-2 instructions runs on real chips but not in the
simulator, which interprets ARMv6-M.

### GDB and IDEs

`dseg gdb` serves the GDB remote protocol on a TCP port, 3333 by default, for GDB and the
IDEs that drive it: VS Code with Cortex-Debug, Eclipse-based IDEs such as STM32CubeIDE,
and CLion. Like `dseg mcp` it is a client of the debug server, so GDB shares the target with
agents and the app. It opens a session on the one probe plugged in (`--probe`, `--chip`
and `--image` choose), or serves one that is already open (`--session ses:1`):

```
cargo run -p dseg-cli -- daemon --sim &
cargo run -p dseg-cli -- gdb
arm-none-eabi-gdb firmware.elf -ex "target extended-remote localhost:3333"
```

GDB gets the core, system and floating-point registers, memory, and a memory map, so
`load` programs flash through `flash.program`: only the sectors the image touches are
erased, and the result is verified. Sections that lie in RAM are written straight to it,
the way programs run on an STM32N6. `break` and `hbreak` use the core's breakpoint
comparators; `watch`, `rwatch` and `awatch` use its data watchpoint comparators. Continue,
Ctrl-C, stepping and `run` (reset and start again) work as usual. The memory map holds
only the memory the chip's model lists, plus the Cortex-M peripheral and system windows,
so GDB refuses other addresses and its stack unwinder's stray reads never reach the target; on an STM32N6, one read of an SRAM bank
that is not powered yet stalls the bus until a power cycle. `set mem
inaccessible-by-default off` in GDB lifts that. On an STM32N6, where a reset would close
debug access until the board is power-cycled, `run` and `monitor reset` do not reset the
chip: they start the program GDB loaded into RAM again from its vector table, with `VTOR`,
`MSP` and `PC` from the table, the core's special registers as after a reset, SysTick
stopped and every interrupt disabled; memory and the other peripherals keep their state.
`dseg gdb` listens on both `127.0.0.1` and `[::1]`, so GDB and IDEs can be pointed at
`localhost`. A fault stops with
SIGSEGV and the debug server's diagnosis (the fault, its cause and the faulting line) is
printed in GDB's console. `monitor help` lists the monitor commands: `reset [halt|run]`,
`halt`, `go`, `fault`, `status`, and `call`, which makes any API call, as in
`monitor call rtt.read {"max_lines": 5}`.

For VS Code, Cortex-Debug connects to a running `dseg gdb` as an external server:

```json
{
  "type": "cortex-debug",
  "request": "launch",
  "name": "dseg",
  "servertype": "external",
  "gdbTarget": "localhost:3333",
  "executable": "build/firmware.elf",
  "runToEntryPoint": "main"
}
```

On an STM32N6, Cortex-Debug's `monitor reset halt` before and after `load`, and its reset
button, start the program in RAM again instead of resetting the chip; this has run on an
STM32N6570-DK with Cortex-Debug 1.12.1. In a Rust firmware, watch statics by their path,
such as `my_crate::COUNTER`: Cortex-Debug's Global scope looks them up by their bare names,
which GDB does not find while stopped in code inlined from another crate, so it can show
them empty. Cortex-Debug's Live Watch opens a second GDB connection, which `dseg gdb`
refuses while the first is connected.

GDB's calls are a person's when `dseg gdb` runs at a terminal, and an app's otherwise
(`--as`). While GDB holds control, agents can still read memory, variables and RTT, but
their run-control calls are refused; a person in the app can take control from an app's
GDB at any time, and GDB says so in its console. Detaching, or closing GDB, takes GDB's
breakpoints and watchpoints off the target and releases control. A detach lets the core
run, and so does a connection that drops while GDB holds control, as when an IDE's Stop
button ends the session, so the firmware is not left halted with no debugger attached;
after GDB's `kill`, the core stays halted. One GDB connects at a time, to core 0 of the
session.

### The app

`dseg app` opens the debugger's app in a window of its own. At its simplest it is a
lightweight RTT viewer and flasher, in the spirit of SEGGER's RTT Viewer and J-Flash Lite:

- **Console**: every RTT channel live on one timeline, with search, filters, plots,
  halt-on triggers, input to the target, and logging to a file.
- **Flash**: drop or pick an ELF, Intel HEX or raw binary file and flash it, with verify
  and what to do after (run, run to main, reset and halt). F8 flashes the latest build
  again from any view, and the app can flash each new build as the file changes. The chip
  can be erased.

Beyond that, it has source-level debugging (source, breakpoints, call stack, registers,
memory, watches and a fault report), probes and sessions, and an activity log of every
call people and agents made.

![The console: two RTT channels on one timeline from the simulated board, with a summary of what changed](docs/images/app-console.png)

![The debug view stopped on a fault: the call stack, the faulting source line, locals and the console](docs/images/app-debug.png)

```
(cd app && npm ci && npm run build)       # once, and after changing the front end
cargo run -p dseg-cli -- app --sim         # a simulated STM32F407 that only this app sees
cargo run -p dseg-cli -- app               # the debug server's probes, shared with agents
cargo run -p dseg-cli -- app --view flash  # open straight into the flasher (or console)
```

Without `--sim`, the app is a client of the same debug server as `dseg mcp` and `dseg call`,
and starts it if it is not running. A person in the app and an agent then share the
target: the app shows the agent's calls and their effects as they happen, and once the
person takes control of a core, the agent's run-control calls are refused until the
person releases it or leaves it idle for two minutes. To try that without hardware, run
`dseg daemon --sim` first.

The simulated STM32F407 runs real firmware whose ELF and sources load by themselves, so
source lines, the call stack, locals and watches all work. It logs over RTT, then hits a
division by zero after 12 seconds of run time and halts in its fault handler, and resets
when resumed.

The window is Chrome, Edge or Chromium in app mode, or a tab of the default browser when
none is installed. The installers' Start menu, Applications and desktop entries open it
through `dseg-app` ([`crates/dseg-launcher`](crates/dseg-launcher)), which runs
`dseg app --exit-when-closed` without a console window and shows its errors in a dialog.
[app/README.md](app/README.md) covers working on the front end.

Building `dseg-capi` regenerates `crates/dseg-capi/include/dseg.h`.
`crates/dseg-capi/examples/list_devices.c` shows the C API in use.

## Status

Early, and mostly tested against the simulator.

- **On real hardware:** the ST-LINK backend has run on an STM32N6570-DK through its
  on-board STLINK-V3 (see [bench/stm32n6](bench/stm32n6/)): chip identification, attaching
  to a running core, SRAM reads and writes, run control, breakpoints, loading firmware into
  SRAM, RTT both ways, `dseg rtt`, and `dseg gdb` with GDB 13.2 (`load`, `run`, breakpoints, a
  watchpoint, stepping, a fault and its diagnosis, and a detach that leaves the firmware
  running). The J-Link backend, written from SEGGER's published USB protocol, has run on a
  J-Link V11 with an nRF5340 at 1, 4 and 12 MHz SWD: listing, attaching to a running core,
  memory reads and writes, halt, step and resume, and a close that leaves the firmware
  running. `dseg list` enumerates real USB devices.
- **Written, not yet run on hardware:** the CMSIS-DAP v2 backend and every flash driver
  (STM32F4, nRF52, RP2040 and CMSIS-Pack flash algorithms). They are tested against the
  simulator, as are the debug server, `dseg call`, `dseg mcp`, `dseg gdb` and the app, end to
  end, including faults, backtraces and variables on a simulated STM32F4 running real
  firmware.
- **probe-hs:** Rev A is ordered; Rev B, which fixes its target-power interlock, is
  designed. Rev A's firmware and bootloader build but haven't run on a
  board yet; `cargo run -p dseg-core --example probe-hs-check` is the first check for a new
  one (see [docs/probe-hs-bring-up.md](docs/probe-hs-bring-up.md)).

## Support matrix

What the project covers, as of 20 December 2026, for 46 reasons people reach for a debug probe. The hardware, probe-hs Rev A with the [target adapter](hardware/target-adapter/), serves 43 of 46 scenarios, 35 fully. The software covers 29, 8 fully and 21 in part, with 3 more planned, mostly against the simulator: only the STM32N6 bench has run on a board, through the DK's on-board ST-LINK, and the probe firmware in [`firmware/`](firmware/) builds but has not run on a board. [docs/support-matrix.md](docs/support-matrix.md) says what each row takes.

- **Hardware.** Yes: the board has the signals and parts. Partly: it works with the limit the row names. No: it needs new hardware.
- **Software.** Exists: written; host code is tested against the simulator, and probe firmware builds but hasn't run on a board. Partly: some of the row is written. Planned: on the roadmap but not written. Gap: not planned yet.

### Everyday Arm Cortex-M work

| Scenario | Hardware | Software |
|---|---|---|
| Flash and step from VS Code, Eclipse or GDB | Yes | Partly |
| Breakpoints and watchpoints | Yes | Partly |
| FPU, Helium and TrustZone registers (M33, M55, M85) | Yes | Partly |
| Logging over RTT (SEGGER RTT, defmt, Zephyr) | Yes | Exists |
| printf and PC sampling over SWO | Yes | Partly |
| Serial console from the target's UART (VCOM) | Partly | Partly |
| Watch and plot variables while running | Yes | Partly |
| Peripheral registers by name (SVD) | Yes | Planned |
| Semihosting | Yes | Gap |
| Attach without resetting, including sleeping parts | Yes | Partly |
| Targets from 1.2 V to 5 V | Yes | Partly |
| Downloads near J-Link BASE's 1 MB/s | Yes | Partly |

### Stuck or locked chips

| Scenario | Hardware | Software |
|---|---|---|
| Connect under reset | Yes | Exists |
| Mass erase and unlock read-protected chips | Yes | Partly |
| Power a bare board, or power-cycle a hung one | Partly | Partly |

### Chip families with quirks

| Scenario | Hardware | Software |
|---|---|---|
| STM32N6 (external XSPI flash, hot attach) | Yes | Partly |
| External QSPI or OSPI flash | Yes | Partly |
| Multi-core chips | Yes | Partly |
| Raspberry Pi RP2040 and RP2350 | Yes | Partly |
| Infineon PSoC 4, 5LP and 6 | Yes | Gap |
| TI CC13xx and CC26xx (cJTAG) | Yes | Gap |

### Other architectures and raw JTAG

| Scenario | Hardware | Software |
|---|---|---|
| RISC-V and Espressif over JTAG | Yes | Partly |
| Arm over JTAG with several TAPs in the chain | Yes | Partly |
| Cortex-A and Cortex-R | Yes | Gap |
| FPGA configuration and boundary scan (SVF) | Yes | Gap |
| Legacy ARM7 and ARM9 (adaptive clocking) | No | Gap |

### Tools people already use

| Scenario | Hardware | Software |
|---|---|---|
| Keil MDK and IAR Embedded Workbench | Yes | Exists |
| OpenOCD, pyOCD, probe-rs, Zephyr west, PlatformIO, MCUXpresso | Yes | Exists |
| Vendor tools tied to J-Link (nrfutil, Simplicity Commander, Ozone) | Yes | Gap |
| Scripting from Python, C# or C | Yes | Partly |

### Production, CI and labs

| Scenario | Hardware | Software |
|---|---|---|
| Production programming with serial numbers and a log | Partly | Partly |
| Several probes on one PC | Yes | Exists |
| Linux, Raspberry Pi, macOS and Windows hosts | Yes | Partly |
| Remote debugging over the network | Partly | Planned |
| Hardware-in-the-loop tests in CI | Partly | Partly |

### Measurement and safety

| Scenario | Hardware | Software |
|---|---|---|
| Measure target current and energy | No | Gap |
| Isolated targets (mains or motor control) | No | Gap |
| Survive wiring and power mistakes | Partly | Exists |

### Beyond what J-Link does

| Scenario | Hardware | Software |
|---|---|---|
| WCH's RISC-V chips (CH32V) | Yes | Gap |
| TI MSP430 over Spy-Bi-Wire | Yes | Gap |
| Microchip AVR over UPDI | Partly | Gap |
| SPI flash in circuit | Yes | Gap |
| STM8 over SWIM | Partly | Gap |
| Ask an AI agent why the board crashed | Yes | Exists |
| Agent-driven hardware-in-the-loop work | Yes | Partly |
| Change the probe itself | Yes | Exists |

## License

- Software (everything outside `hardware/`): MIT OR Apache-2.0, at your option. See
  [LICENSE-MIT](LICENSE-MIT) and [LICENSE-APACHE](LICENSE-APACHE).
- Hardware designs (`hardware/`): CERN-OHL-P-2.0. See [hardware/LICENSE](hardware/LICENSE).

Unless you explicitly state otherwise, any contribution you submit for inclusion in this
project is licensed as above, without any additional terms or conditions.
