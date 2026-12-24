# Support matrix

As of 20 December 2026: 46 reasons people reach for a debug probe, and how far this project covers each. The hardware, probe-hs Rev A with the [target adapter](../hardware/target-adapter/), serves 43 of 46 scenarios, 35 fully. The software covers 29, 8 fully and 21 in part, with 3 more planned, almost all of it tested only against the simulator: the exceptions are the STM32N6 path (identification, hot attach, RAM loading, RTT and `dseg gdb`), which has run on an STM32N6570-DK through its on-board ST-LINK, and the J-Link backend, which has attached to an nRF5340 through a J-Link V11 and read, written and run-controlled it. The CMSIS-DAP backend and every flash driver have not run on a board yet, and the probe firmware in [`firmware/`](../firmware/) builds but has not run; [probe-hs-bring-up.md](probe-hs-bring-up.md) is the checklist for when the first boards arrive.

Hardware means probe-hs Rev A as ordered, with the target adapter. Software means the host crates, the app and the probe firmware in [`firmware/`](../firmware/), all on `main`. probe-lite covers the same Cortex-M rows more slowly (full-speed USB), but has no VCOM receive, no nTRST, no 20-pin header, only 100 mA of target power and no firmware yet.

- **Hardware.** Yes: the board has the signals and parts. Partly: it works with the limit the row names. No: it needs new hardware.
- **Software.** Exists: written; host code is tested against the simulator, and probe firmware builds but hasn't run on a board. Partly: some of the row is written. Planned: on the roadmap but not written. Gap: not planned yet.

## Everyday Arm Cortex-M work

This is J-Link's core market. The hardware covers all of it except VCOM receive on the 10-pin header. Our own tools flash, step, set breakpoints and watchpoints and read RTT on STM32F4, nRF52 and RP2040, and on any other Cortex-M chip whose vendor's CMSIS-Pack is at hand, from GDB and IDEs too through `dseg gdb`, but only against the simulator.

| Scenario | Hardware | Software | What it takes |
|---|---|---|---|
| Flash and step through code from VS Code (Cortex-Debug), an Eclipse-based IDE such as STM32CubeIDE, or plain GDB | Yes | Partly | Flashing ELF, Intel HEX and raw binaries with verify, and source-level stepping, work in our app, `dseg call` and MCP on STM32F4, nRF52 and RP2040. Other Cortex-M chips work by name from their vendor's CMSIS-Pack: the pack gives the memory map, and its FLM flash algorithms run on the target, as in Keil MDK and pyOCD. That is tested with ST's own STM32F4 algorithm on the simulator; FLMs built with Thumb-2 instructions run only on real chips, because the simulator interprets ARMv6-M. `dseg gdb` serves GDB and the IDEs that drive it (Cortex-Debug, Eclipse, CLion), with `load`, breakpoints, watchpoints, stepping and monitor commands; it is tested with GDB against the simulator and on an STM32N6570-DK, not yet with an IDE. A Debug Adapter Protocol adapter for IDEs without GDB is planned. |
| Breakpoints and watchpoints, including more breakpoints than the chip's comparators (a Cortex-M0 has 4) | Yes | Partly | Hardware breakpoints by function, file and line, or address, with conditions and hit counts. Data watchpoints on reads, writes or both, by address or variable, through `watchpoint.set` and GDB's `watch`, `rwatch` and `awatch`. Breakpoints in flash past the comparator count aren't written. |
| Floating-point, Helium and TrustZone registers on Cortex-M33, M55 and M85 parts | Yes | Partly | CONTROL, MSP, PSP, the mask registers, FPSCR and S0 to S31 are read and written, and chip.info reports TrustZone. Helium's VPR and the secure and non-secure stack pointers are missing: small. |
| Logging over RTT (SEGGER RTT, defmt, Zephyr's RTT backend) | Yes | Exists | Every channel at once, decoded (text, defmt, COBS, CBOR), timestamped, recorded and searchable across resets. A telnet server on port 19021 keeps J-Link scripts working. Polling RTT in the probe's firmware is planned. |
| printf and PC-sampling profiles over SWO | Yes | Partly | The probe firmware captures NRZ SWO by DMA, up to 4.5 Mbaud on this pin, and serves CMSIS-DAP's SWO commands; Manchester capture isn't written. The host has no SWO capture or ITM decoding yet; the app's console plans it. |
| A serial console from the target's UART (VCOM) | Partly | Partly | The firmware bridges a USB CDC-ACM port to UART4, so any terminal works. Receive is wired on the 20-pin and the adapter's STDC14 only; on the 10-pin it shares the SWO line. Sending reaches the target only while a debug session drives the lines; a VCOM-only mode isn't written. |
| Watch and plot variables live while the target runs | Yes | Partly | `var.inspect` reads globals while the core runs, and the app's watch panel shows them. Plots come from numbers in RTT lines; sampling variables at a set rate for plots is planned. |
| Peripheral registers by name, decoded from SVD files | Yes | Planned | SVD files from CMSIS-Packs, with fields decoded and read-to-clear fields skipped unless asked. The packs are read already, and name each device's SVD file. |
| Semihosting: target printf and file access through BKPT, used by on-target unit tests | Yes | Gap | The host would service BKPT 0xAB calls when the core halts. Until it does, resuming or stepping past one sets R0 to -1, so the firmware sees the call fail. |
| Attach to a running board without resetting it, including low-power parts asleep | Yes | Partly | `session.open` attaches without halting by default, and the reset sense divider loads a target's reset pull-up by under 2 µA. Setting each family's debug-in-sleep bits isn't written. |
| Targets from 1.2 V to 5 V | Yes | Partly | The translators cover 1.2 to 5.5 V. `session.open` takes an SWD clock; choosing it from VTREF, as the slower translator edges at 1.2 to 1.8 V need, is planned. |
| Downloads near J-Link BASE's 1 MB/s for large images | Yes | Partly | Block transfers are written on the host and in the firmware. SWD at 18 MHz has room for 1.6 MB/s, and every pause between two words takes some of it. Nothing is measured until boards arrive. |

## Stuck or locked chips

This is where people reach for a J-Link to rescue a board. Connect under reset works, mass erase of unprotected flash works on two families, and per-family unlocking and host control of target power are still to come.

| Scenario | Hardware | Software | What it takes |
|---|---|---|---|
| Connect under reset, when firmware turns off the SWD pins or sleeps at once | Yes | Exists | The host holds reset through the connect and halts the core before any firmware runs, checked against the simulator. |
| Mass-erase and unlock read-protected chips: STM32 RDP, nRF APPROTECT through CTRL-AP, Kinetis MDM-AP, Microchip SAM DSU, NXP LPC55 debug mailbox, STM32H5 debug authentication | Yes | Partly | Mass erase of main flash works on STM32F4 and nRF52, behind a person's confirmation, but neither removes read protection: it does not lower STM32 RDP or erase nRF52 APPROTECT through the CTRL-AP. Per-family unlock routines are planned as one protect call; none is written. |
| Power a bare board from the probe, or power-cycle a hung one | Partly | Partly | 3.3 V at about 300 mA. Rev A switches the MCU's own 3.3 V rail and its interlock can't work, so use it only for a target with no supply of its own; Rev B gives target power its own regulator and a load switch, so a target's supply can't reach the probe's rail. No current limit (Rev B's regulator limits at about 1 A) and no 5 V on pin 19. The firmware switches it with a vendor command and refuses while VTREF is present; the host has no power call yet (planned). |

## Chip families with quirks

“It just works” lives here, and it is mostly chip knowledge on the host. RP2040 is done. CMSIS-Packs now give most other Cortex-M chips their memory map and flash algorithms; what packs leave out (debug sequences, unlocking, catching a chip early after reset) still needs per-family code.

| Scenario | Hardware | Software | What it takes |
|---|---|---|---|
| STM32N6, as on the N6570-DK: no internal flash, so code goes to external XSPI NOR through a loader in RAM. From silicon rev 2.2 the BootROM drops a connect under reset, so the debugger must attach hot on AP1 ([ST wiki](https://wiki.st.com/stm32mcu/wiki/Security:STM32N6_debug_and_programming_workflows)) | Yes | Partly | The chip is identified from `TARGETID`, the core is found behind AP1, sessions attach hot, and `flash.program` loads an image that lies in SRAM and starts it from its vector table without a reset; the BSEC fuses are guarded. [`bench/stm32n6`](../bench/stm32n6/) runs this on the DK through its own ST-LINK. External XSPI flash still needs a loader: ST ships them as .stldr files for STM32CubeProgrammer, with entry points that differ from the CMSIS FLM convention our flash layer follows, so read that format or write our own XSPI loader. Also the M55 registers above. |
| External QSPI or OSPI flash on other chips, such as i.MX RT boot flash and STM32H7 boards | Yes | Partly | RP2040's external QSPI flash programs through its boot ROM. FLM files are read and run now, but only the algorithms a device family pack lists as defaults; board packs, where most external flash loaders live, aren't read yet, and choosing a loader by name isn't written. |
| Multi-core chips: STM32H745 and H755, nRF5340, PSoC 6, i.MX RT1170, STM32WL5 | Yes | Partly | A session holds both RP2040 cores, with run control for each. On chips a CMSIS-Pack describes, a session can open one core behind its own access port, named as in `STM32H745XIHx:CM4`. A session holding cores behind separate access ports together, and a GDB port per core, aren't written. |
| Raspberry Pi RP2040 and RP2350, through the Pico's 3-pin debug connector | Yes | Partly | RP2040 works: multidrop TARGETSEL, the dormant wake-up, both cores, and flash through the boot ROM. The adapter's JST-SH has no VTREF pin, so the probe's 3.3 V target power feeds the translators, and the host can't switch that on yet. RP2350 isn't written. |
| Infineon PSoC 4, 5LP and 6, which must be caught in a short window after reset | Yes | Gap | The acquire sequence has to run in the probe's firmware, because a USB round trip is too slow. |
| TI CC13xx and CC26xx wireless MCUs, which debug through TI's ICEPick over 2-pin cJTAG or 4-pin JTAG, with no SWD | Yes | Gap | TMSC can use the bidirectional SWDIO line and TCKC the SWCLK line; 4-pin JTAG goes through the adapter's TI 14-pin, and the probe drives nTRST. Needs a cJTAG mode in firmware and ICEPick setup on the host. SEGGER [added cJTAG in 2018](https://www.segger.com/news/j-link-now-speaks-cjtag/). |

## Other architectures and raw JTAG

The probe firmware has a JTAG engine with raw sequences and scan chains of up to 8 devices, served through CMSIS-DAP, so OpenOCD can drive it. Our host core debugs Arm cores over SWD. Its JTAG layer (`dseg_core::jtag`) drives raw JTAG through any CMSIS-DAP probe, probe-hs included, and through a J-Link: it walks the TAP state machine, batches scans into one round trip, finds every TAP in a chain with its IDCODE and instruction length, and reaches one TAP with the others in BYPASS. RISC-V debug (`dseg_core::riscv`) is built on it.

| Scenario | Hardware | Software | What it takes |
|---|---|---|---|
| RISC-V and Espressif chips over JTAG: GD32VF103, SiFive cores, PolarFire SoC, ESP32-C3 and C6 when JTAG is on pins, and the RP2350's Hazard3 cores through its Arm debug port | Yes | Partly | The core library speaks the RISC-V debug spec (0.13 and 1.0) through a JTAG DTM or a Debug Module mapped behind an Arm access port: halt, resume, step, reset, registers and CSRs, memory through System Bus Access or the program buffer, and trigger breakpoints and watchpoints. Sessions open these chips over JTAG with chip `riscv`, so the agent tools, the API and the GDB server can run, step and reset each hart, read registers by ABI name (`a0`, `sp`, `mstatus`), read and write memory (while running, where the chip has System Bus Access), set breakpoints and watchpoints on the hart's triggers, and unwind call stacks and read locals from the firmware's debug information. Not yet: flashing, fault diagnosis, and sessions on the RP2350's Hazard3 cores. Tested against a simulated Debug Module, not yet on a chip; until it is, OpenOCD can also drive these chips through the firmware's CMSIS-DAP JTAG. Xtensa (the original ESP32, S2 and S3) needs its own driver and isn't planned. |
| Arm over JTAG on chips with more than one TAP in the chain, such as STM32's boundary-scan TAP ahead of the Cortex-M debug port | Yes | Partly | The firmware sets up chains of up to 8 TAPs through CMSIS-DAP's JTAG_Configure, which OpenOCD and pyOCD use. Our host's JTAG layer finds the chain and reaches the debug port with the boundary-scan TAP in BYPASS, but the JTAG-DP itself isn't driven yet, so the host still connects to Arm cores over SWD. |
| Cortex-A and Cortex-R: STM32MP1, i.MX 8, Zynq, the Cortex-R5 cores in TI's AM62x | Yes | Gap | The core library is Cortex-M only. Needs Armv7-A/R and Armv8-A debug through the APB-AP, including AArch64. Large. |
| FPGA configuration and boundary-scan board tests from SVF or XSVF files | Yes | Gap | No SVF player of our own. OpenOCD's svf command can drive the firmware's raw JTAG through CMSIS-DAP. |
| Legacy ARM7 and ARM9 chips that need adaptive clocking | No | Gap | RTCK isn't wired on the 20-pin or the adapter, and no MCU pin is free for it. Low priority. |

## Tools people already use

People switch probes more readily when their IDE keeps working. The probe firmware speaks CMSIS-DAP v2, which most of these tools support; none is tested with it until boards arrive.

| Scenario | Hardware | Software | What it takes |
|---|---|---|---|
| Keil MDK and IAR Embedded Workbench | Yes | Exists | The firmware is a CMSIS-DAP v2 probe whose product string contains “CMSIS-DAP”, with WinUSB descriptors, which is how both find probes. Untested with either. |
| OpenOCD, pyOCD, probe-rs, Zephyr's west, PlatformIO and NXP's MCUXpresso | Yes | Exists | All speak CMSIS-DAP, and their chip support comes with them, including RP2040 multidrop and RISC-V over JTAG through OpenOCD. Untested until boards arrive. |
| Vendor tools tied to J-Link: Nordic's nrfutil and nRF Connect for VS Code, Silicon Labs' Simplicity Commander, SEGGER's Ozone, SystemView and Embedded Studio | Yes | Gap | Out of reach without imitating J-Link, which we shouldn't do. Nordic staff say nrfutil assumes a J-Link and is untested with others ([DevZone](https://devzone.nordicsemi.com/f/nordic-q-a/103446/raspberry-pi-debug-probe-cmsis-dap-support-in-nrfutil)); [Simplicity Commander's connection options](https://docs.silabs.com/simplicity-commander/1.17.4/simplicity-commander-general-information/) are built around J-Link. Our answer is our own flash and erase flows (written for nRF52), a Zephyr west runner (not written) and our own viewers, which also drive a J-Link someone already owns through the engine's J-Link backend (run on a J-Link V11 with an nRF5340). |
| Scripting from Python, C# or C through a library | Yes | Partly | Any language can call the JSON-RPC API, which has a JSON schema for every method, or run `dseg call` with JSON output. The C ABI still only lists USB devices. A Python client is planned. |

## Production, CI and labs

Most of this is host software. The firmware already settles the details that are hard to change later: a serial number per probe and no driver install on Windows.

| Scenario | Hardware | Software | What it takes |
|---|---|---|---|
| Program boards on a production line, with serial numbers and a log | Partly | Partly | `flash.program` writes and verifies from scripts, and the journal logs each run. Serial numbers and per-unit data writes are planned as a production mode. There is no stand-alone mode like SEGGER's Flasher, because the probe has no storage. |
| Several probes on one PC, as in a test farm | Yes | Exists | Each probe reports its MCU's unique ID as its USB serial number, and sessions pick probes by handle. The firmware uses pid.codes' test USB IDs, to be replaced by an allocated pair before boards ship. |
| Headless Linux and Raspberry Pi hosts, macOS, and Windows without a driver install | Yes | Partly | The host uses nusb, which runs on Linux, macOS and Windows. The firmware has Microsoft OS 2.0 descriptors, so Windows binds WinUSB by itself. No udev rule ships for Linux, and macOS is untested. |
| Remote debugging over the network, as with J-Link Remote Server or J-Link PRO's Ethernet | Partly | Planned | probe-hs has no Ethernet (a CH32V317 version is costed in its README). The API already runs over a WebSocket, on loopback only; remote use with TLS and per-user tokens is planned. |
| Hardware-in-the-loop tests in CI: flash, run, read pass or fail, power-cycle | Partly | Partly | `dseg rtt --until` and `--fail-on` give a CI step an exit status, and flashing and MCP work from scripts. A test runner with JUnit results is planned. Power cycling works only for boards the probe powers at 3.3 V, once the host can switch it. |

## Measurement and safety

These need hardware Rev A doesn't have. Current sensing stayed off Rev A because every MCU pin is in use and it would add about $0.40 a board plus loading fees.

| Scenario | Hardware | Software | What it takes |
|---|---|---|---|
| Measure target current and energy for battery products, lined up with the code, as Nordic's PPK2 and ST's STLINK-V3PWR do | No | Gap | A shunt and amplifier on the target supply, on a later board. On Rev A, firmware could flag rough overloads, to about ±10 mA, from the drop across the power FETs; Rev B's separate target regulator leaves no such drop to read. |
| Debug mains-powered or motor-control boards at a different ground potential | No | Gap | Isolation is costed in the probe-hs README (about $1.80 at 1,000) but not designed. Its delay slows the SWD round trip, so firmware must delay sampling to match. |
| Survive mistakes: probe power switched into a self-powered 5 V board, ESD on the target pins | Partly | Exists | The firmware refuses to switch power on while VTREF is present and drops it within about 10 ms if VTREF leaves 3.0 to 3.5 V. On Rev A that is the only guard: its hardware interlock can't work, so a 5 V target that comes up while target power is on lifts the MCU's 3.3 V rail past its 4.0 V maximum until the firmware acts, and a short on VTREF browns the probe out. Rev B gives target power a regulator of its own, apart from the MCU's, with a load switch that blocks reverse current while off, so neither reaches the MCU's rail; a short loads only that regulator, which limits at about 1 A. The target lines have 22 Ω series resistors (220 Ω on TDI, 1 kΩ on nTRST) and the translators' ESD rating, with no TVS array. |

## Beyond what J-Link does

These are reasons to pick this probe over a J-Link. The AI rows work today against the simulator; the extra wire protocols aren't started.

| Scenario | Hardware | Software | What it takes |
|---|---|---|---|
| WCH's RISC-V chips (CH32V003, CH32V20x and V30x, CH32X035), including the probe's own MCU. SEGGER supports only WCH's Arm CH32F parts and [says it has no plans for CH32V](https://forum.segger.com/thread/9730-is-there-any-plan-for-supporting-wch-ch32v-risk-v-parts) | Yes | Gap | WCH documents the single-wire interface in its QingKe V2 debug manual, and open projects such as [PicoRVD](https://github.com/aappleby/picorvd) bit-bang it; behind it is a standard RISC-V Debug Module. The probe firmware doesn't speak it yet. pi-funprog, on the firmware branch, programs probe-hs's own CH32V305 from a Raspberry Pi's GPIO pins. |
| TI MSP430 over 2-wire Spy-Bi-Wire, usually done with TI's MSP-FET | Yes | Gap | SBWTCK and SBWTDIO map onto SWCLK and SWDIO. A firmware protocol, plus the MSP430 JTAG instruction set on the host. |
| Microchip AVR over UPDI: ATtiny 0, 1 and 2-series, AVR DA and DB | Partly | Gap | UPDI is a single-wire UART. No UART sits on the SWDIO pins, so firmware bit-bangs it with a timer at UPDI's lower speeds. |
| Program SPI flash chips in circuit: firmware and BIOS chips, FPGA configuration flash, module flash | Yes | Gap | SPI2 already drives TCK, TDI and TDO, and TMS can be chip select. SEGGER offers this as J-Flash SPI. |
| STM8 over SWIM, usually done with an ST-LINK | Partly | Gap | Single wire with tight timing; firmware needs a timer on the SWDIO line. Low priority for an older family. |
| Ask an AI agent why the board crashed: it halts the core, decodes the fault registers, unwinds the stack and names the source line | Yes | Exists | `fault.diagnose` decodes the fault registers, unwinds through the exception with DWARF CFI, names the faulting line and adds the last RTT lines. Checked on a simulated STM32F407 running real firmware. |
| Let an agent run hardware-in-the-loop work: bisect a regression on the real board, check peripheral setup against SVD, watch RTT while it edits code | Yes | Partly | The MCP server gives an agent flashing, running until a breakpoint, RTT match or fault, RTT queries, variables and the journal, sharing the target with a person who can take control. Checking peripherals against SVD waits for SVD support. |
| Change the probe itself: add a protocol, fix a bug, build your own board, use every feature commercially | Yes | Exists | Open firmware (written, not yet run on a board), CERN-OHL-P hardware and MIT or Apache-2.0 software, with no licence tiers. SEGGER's BASE and PLUS share hardware and differ only in the software licences sold with them. |
