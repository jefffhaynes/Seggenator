# Seggenator

An open, AI-first debug probe ecosystem: probe hardware, probe firmware, a host-to-probe
wire protocol, a Rust host core with a C ABI, and a command line and MCP surface that AI
agents can drive as easily as people can.

*Seggenator is a working title.* Code, crates, binaries and C symbols use the neutral
`dbg` prefix so that the project can be renamed without touching them.

Everything here is written from scratch. The host core does not wrap or depend on
existing debug stacks or vendor libraries.

## Architecture

The project has five layers. Each one talks only to the layer next to it.

| Layer | What it is | Where |
|-------|------------|-------|
| 1. Probe hardware | The physical probe: target connector, level shifting, target power and sensing, USB. | [`hardware/`](hardware/) |
| 2. Probe firmware | Runs on the probe. Drives SWD/JTAG and SWO, and serves the wire protocol over USB. | [`firmware/`](firmware/) |
| 3. Host-to-probe protocol | Framed, batched requests and responses between host and probe. `no_std` and allocation-free, so the firmware and the host share one implementation. | [`crates/dbg-proto`](crates/dbg-proto) |
| 4. Host core library | Probe abstraction, CMSIS-DAP v2 over USB, ADIv5/ADIv6 debug and access ports (including multi-drop SWD), memory access, Cortex-M run control, breakpoints, watchpoints and fault decoding, chip detection and flash programming (STM32F4, nRF52, RP2040), record/replay of probe traffic, device discovery. Exposed to other languages through a C ABI. | [`crates/dbg-core`](crates/dbg-core), [`crates/dbg-capi`](crates/dbg-capi) |
| 4b. Engine | Owns every probe of a process and shares each attached target between any number of clients: async sessions, a cached state snapshot, halt/reset events, and a guard on irreversible writes. Every client (API, MCP, CLI, RTT) builds on it. | [`crates/dbg-engine`](crates/dbg-engine) |
| 4c. RTT | SEGGER RTT on every channel at once: control block discovery, decoders (text with levels and ANSI, defmt, COBS, CBOR), host timestamps, recording, a query language, summaries and plots. Survives resets and marks the gaps. | [`crates/dbg-rtt`](crates/dbg-rtt) |
| 5. AI-first surface | A CLI with machine-readable output, and an MCP server so that agents can run debug sessions. | [`crates/dbg-cli`](crates/dbg-cli), [`crates/dbg-mcp`](crates/dbg-mcp) |
| 5b. App | A desktop app for people: RTT console, debug views, probes and an activity log of what agents did. It is a client of the public API like any other, served on localhost by `dbg app`. | [`app/`](app/), [`crates/dbg-web`](crates/dbg-web) |

### Design notes

- **Batching first.** USB round trips dominate debug performance, so the protocol's
  central command is a batch of debug-port and access-port register operations. The probe
  hides the SWD posted-read pipeline and WAIT retries; every read in a batch returns the
  value of the register it names.
- **One protocol implementation.** `dbg-proto` encodes into and decodes from caller
  buffers without allocating, so the same code runs in the probe firmware and on the host.
- **Testable without hardware.** `dbg-core` ships a simulated target (`dbg_core::sim`)
  that models DP banking, power-up acknowledges, sticky errors, MEM-AP auto-increment and
  the Cortex-M debug registers, with chip models (STM32F4, nRF52, RP2040) whose flash
  controllers behave like the real ones, plus a loopback transport that serves
  wire-protocol frames the way probe firmware would. Recorded sessions on real boards
  replay as tests.
- **Agent-friendly output.** Commands print tables for people and JSON (`--json`) for
  programs and agents.

## Repository layout

```
crates/
  dbg-proto/   wire protocol: frame header, commands, transfer batches (no_std)
  dbg-core/    host core: probe trait, ADI, memory, Cortex-M, chips, flash, USB discovery, simulator
  dbg-engine/  the engine: probes, shared sessions, events, safety guard
  dbg-rtt/     RTT: every channel decoded, recorded, queryable; telnet compatibility
  dbg-capi/    C ABI over dbg-core (cdylib); header generated to include/dbg.h
  dbg-web/     serves the app and the API over WebSocket on localhost
  dbg-cli/     the `dbg` command line tool
  dbg-mcp/     MCP server (placeholder)
app/           the desktop app's front end (TypeScript, React)
firmware/      probe firmware (to come)
hardware/      Waffle EDA projects: probe boards (probe-lite, probe-hs), target-adapter
```

## Building

Install Rust with [rustup](https://rustup.rs). `rust-toolchain.toml` selects the stable
toolchain and the embedded targets, so the first build fetches what it needs.

```
cargo build
cargo test
cargo build -p dbg-proto --target thumbv8m.main-none-eabihf
```

On Windows the host build uses the MSVC toolchain.

List USB devices, recognised debug probes first:

```
cargo run -p dbg-cli -- list
cargo run -p dbg-cli -- list --probes --json
```

### RTT

`dbg rtt` shows every RTT channel live, timestamped by the host, and records everything
to a JSON Lines file. `--sim` runs it against a simulated board, so it works without
hardware:

```
cargo run -p dbg-cli -- rtt --sim                       # every channel, live and recorded
cargo run -p dbg-cli -- rtt --sim --halt-on /HardFault/ # halt the core on a match
cargo run -p dbg-cli -- rtt query 'around:/HardFault/,2s'
cargo run -p dbg-cli -- rtt summary                     # rates, step changes, top problems
cargo run -p dbg-cli -- rtt plot -s rpm,temp            # numbers from name=value lines
```

On a real target it attaches through the engine (`--elf app.elf` finds the control block
by symbol and decodes defmt). Typed lines go to down channel 0; `--telnet` serves channel 0
on J-Link's port 19021 so existing scripts keep working; `--until` and `--fail-on` turn it
into a CI step with an exit status. `dbg rtt --help` lists the rest.

### The app

`dbg app` opens the debugger's app in a window of its own: a live RTT console with search,
filters, plots and halt-on triggers; source, breakpoints, call stack, registers, memory and
watches; probes and firmware; and an activity log of every call people and agents made.
`--sim` runs it against a simulated board:

```
(cd app && npm ci && npm run build)   # once, and after changing the front end
cargo run -p dbg-cli -- app --sim
```

The window is Chrome, Edge or Chromium in app mode, or a tab of the default browser when
none is installed. The app talks to the same API as agents, so they can share a session:
the app shows what an agent does, and once the app takes control of a core, an agent's
run-control calls are refused until the app releases it. [app/README.md](app/README.md) covers working on the front end.

Building `dbg-capi` regenerates `crates/dbg-capi/include/dbg.h`.
`crates/dbg-capi/examples/list_devices.c` shows the C API in use.

## Status

Early. The protocol types, the debug-port, access-port, memory, Cortex-M, chip and flash
layers and the engine exist and are tested against the simulator. The CMSIS-DAP v2 path
is written for off-the-shelf probes but has not yet been run against real hardware, and
our own probe firmware does not exist yet. `dbg list` enumerates real USB devices. RTT runs end to end
against the engine's simulator.

## License

- Software (everything outside `hardware/`): MIT OR Apache-2.0, at your option. See
  [LICENSE-MIT](LICENSE-MIT) and [LICENSE-APACHE](LICENSE-APACHE).
- Hardware designs (`hardware/`): CERN-OHL-P-2.0. See [hardware/LICENSE](hardware/LICENSE).

Unless you explicitly state otherwise, any contribution you submit for inclusion in this
project is licensed as above, without any additional terms or conditions.
