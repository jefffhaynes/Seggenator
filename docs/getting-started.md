# Getting started with dseg

dseg flashes and debugs microcontrollers through a debug probe, shows their RTT logs, and
lets people, IDEs and AI agents share one target. It is one program, `dseg`, with a
command line, a debug server (`dseg daemon`), an MCP server for AI agents (`dseg mcp`), a
GDB server (`dseg gdb`) and a desktop app (`dseg app`).

This guide takes you from installing it to flashing a board, reading its logs, debugging
from GDB or VS Code, and letting Claude Code drive it.

- [Install](#install)
- [Try it without hardware](#try-it-without-hardware)
- [Connect a probe](#connect-a-probe)
- [Flash firmware](#flash-firmware)
- [Read RTT logs](#read-rtt-logs)
- [Debug from GDB and VS Code](#debug-from-gdb-and-vs-code)
- [Let an AI agent use it](#let-an-ai-agent-use-it)
- [Troubleshooting](#troubleshooting)
- [Uninstall](#uninstall)

## Install

Download the installer for your computer from the
[releases page](https://github.com/jefffhaynes/dseg/releases). Every release lists
its files' checksums in `SHA256SUMS`.

### Windows 10 and 11

Run `dseg-<version>-x86_64-windows.msi`. It installs for you alone, so it needs no
administrator rights: it puts `dseg` in `%LOCALAPPDATA%\Programs\dseg`, adds that folder to
your PATH, and adds **dseg** to the Start menu.

The installer isn't code-signed yet, so Windows SmartScreen may say "Windows protected
your PC". Choose **More info**, then **Run anyway**.

Open a new terminal afterwards, so that it sees the new PATH, and check:

```
dseg --version
```

`dseg-<version>-x86_64-windows.zip` holds the same two programs, `dseg.exe` and
`dseg-app.exe`, for a portable copy: unzip them into a folder on your PATH.

### macOS 11 or later

`dseg-<version>-macos-universal.pkg` runs on Apple silicon and Intel Macs. It installs
`dseg.app` in Applications and the `dseg` command in `/usr/local/bin`.

The package isn't notarized by Apple yet, so macOS refuses to open it at first. Either:

- Double-click it, choose **Done** when macOS says it can't verify it, then open
  **System Settings > Privacy & Security**, scroll down to the message about the
  package, and choose **Open Anyway**; or
- install it from Terminal, which skips that check because files downloaded by `curl`
  aren't quarantined:

  ```
  curl -LO https://github.com/jefffhaynes/dseg/releases/download/v<version>/dseg-<version>-macos-universal.pkg
  sudo installer -pkg dseg-<version>-macos-universal.pkg -target /
  ```

For the command line alone, unpack `dseg-<version>-macos-universal.tar.gz` and run
`./install.sh` in it, which copies `dseg` to `~/.local/bin` (or `sudo ./install.sh --system`
for `/usr/local/bin`).

### Linux

Packages for x86-64 and 64-bit Arm (a Raspberry Pi 3, 4 or 5 with a 64-bit OS) need glibc
2.35 or later: Ubuntu 22.04, Debian 12, Fedora 36 and newer. Each one installs `dseg`,
adds the app to your desktop's application menu, and adds udev rules so that you can use
debug probes without root.

Debian, Ubuntu and Raspberry Pi OS:

```
sudo apt install ./dseg_<version>_amd64.deb      # or _arm64.deb
```

Fedora, RHEL and openSUSE:

```
sudo dnf install ./dseg-<version>-1.x86_64.rpm   # or .aarch64.rpm
```

Any other distribution: unpack `dseg-<version>-<arch>-linux.tar.gz` and run `./install.sh`
in it. It installs into `~/.local` (or `/usr/local` with `sudo ./install.sh --system`) and
asks for sudo once to add the udev rules.

### From source

With [Rust](https://rustup.rs) and [Node.js](https://nodejs.org) 22 or later:

```
git clone https://github.com/jefffhaynes/dseg
cd dseg
(cd app && npm ci && npm run build)     # the app's front end, built into dseg
cargo install --path crates/dseg-cli
```

On Linux, also install the udev rules: see [Connect a probe](#connect-a-probe).

## Try it without hardware

Every part of dseg runs against a simulated STM32F407 board running real firmware, with
its source and symbols:

```
dseg app --sim
```

This opens the app: the **Console** shows the board's RTT logs live, **Debug** shows its
source, call stack and variables, and **Flash** programs it. After 12 seconds of run time
the firmware divides by zero and halts in its fault handler; the **Debug** view's fault
report says why.

The app opens in a window of Chrome, Edge or Chromium when one of them is installed, and
in a tab of your default browser otherwise.

To share a simulated board between the app, the command line and an agent, start a debug
server with one, and use it from anywhere:

```
dseg daemon --sim          # leave this running in its own terminal
dseg call session.open
dseg call core.run_until '{"until": [{"fault": true}], "timeout_ms": 20000}'
dseg call fault.diagnose
```

Every answer starts with a one-line summary and ends with suggested next calls.
`dseg schema --list` lists every call.

## Connect a probe

dseg works with these probes today:

- **CMSIS-DAP v2 probes**, which use USB bulk transfers: the Raspberry Pi Debug Probe,
  Arm DAPLink with v2 firmware, the probes on many vendors' evaluation boards, and this
  project's own probe. CMSIS-DAP v1 probes, which only speak USB HID, aren't supported.
- **ST-LINK/V2, V2-1 and V3**, including the ST-LINK on ST's Nucleo and Discovery
  boards.
- **SEGGER J-Links**, over SWD (JTAG and SWO through a J-Link aren't supported yet). dseg
  drives the probe over USB itself, without SEGGER's software.

Wire the probe to the target's SWD pins: SWDIO, SWCLK, GND and the target's supply as
VTref, and nRESET if you have it. Then set up your computer for the probe:

| | CMSIS-DAP v2 | ST-LINK | J-Link |
|---|---|---|---|
| **Windows** | Nothing to install: Windows binds its own WinUSB driver. | Install ST's ST-LINK USB driver, [STSW-LINK009](https://www.st.com/en/development-tools/stsw-link009.html). STM32CubeProgrammer and STM32CubeIDE install it too. | Nothing to install for J-Links that use WinUSB, as current ones do out of the box. An older one that still uses SEGGER's own driver switches with the `WinUSBEnable` command in SEGGER's J-Link Commander. |
| **macOS** | Nothing to install. | Nothing to install. | Nothing to install. |
| **Linux** | The udev rules (below). | The udev rules (below). | The udev rules (below). |

On Linux, the .deb, .rpm and `install.sh` add the udev rules for you. Installed some other
way, add them by hand:

```
sudo cp packaging/linux/60-dseg.rules /etc/udev/rules.d/
sudo udevadm control --reload-rules && sudo udevadm trigger
```

The rules give the person logged in at the computer access to probes. To use a probe over
SSH, or on a computer without a desktop, add yourself to the `plugdev` group
(`sudo usermod -aG plugdev $USER`, then log in again). The packages and `install.sh` make
that group where the distribution has none; with the rules copied by hand, run
`sudo groupadd --system plugdev` first on Fedora, Arch and others without it.

Unplug the probe and plug it in again after installing a driver or rules. Then list the
probes dseg can see:

```
dseg list --probes
```

Only one program can use a probe at a time, so close STM32CubeIDE, STM32CubeProgrammer,
OpenOCD and the like while dseg uses it.

## Flash firmware

### In the app

```
dseg app
```

Open **Flash** (Ctrl+3), drop an ELF, Intel HEX or raw binary file on it (a raw binary also
needs its load address), choose what to do afterwards, and press **Flash**. F8 flashes the
latest build again from any view, and **Flash again when the file changes** programs each
new build as it appears.

### From the command line

Open a session on the probe, then flash:

```
dseg call session.open
dseg call flash.program '{"image": "build/firmware.elf"}'
```

With one probe plugged in, `session.open` uses it, and with one session open, other calls
use it. `session.open` detects STM32F4, STM32N6, nRF52 and RP2040 chips by themselves
(STM32N6 programs load into SRAM). Any other Cortex-M chip works by name from its
vendor's CMSIS-Pack, the device family pack that Keil MDK, `cpackget` and pyOCD use:

```
cpackget add Keil::STM32L4xx_DFP                 # once, to install the pack
dseg call chip.search '{"query": "STM32L476"}'    # find the chip's name
dseg call session.open '{"chip": "STM32L476RG"}'
```

`flash.program` erases only the sectors the image needs, verifies what it wrote, and then,
by default, resets the chip and runs it. `"then": "run_to_main"`, `"reset_halt"` or
`"halt"` stop it instead, and `"base_address": "0x08000000"` places a raw binary.

In Windows PowerShell 5.1, which drops the double quotes inside arguments, pass the
parameters on standard input instead:

```
'{"image": "build/firmware.elf"}' | dseg call flash.program -
```

## Read RTT logs

Firmware that logs with SEGGER RTT, defmt or Zephyr's RTT backend needs nothing more:

```
dseg rtt --elf build/firmware.elf
```

shows every RTT channel live, timestamped by the host, and records it all.
`--elf` finds the RTT control block by its symbol and decodes defmt; without it, dseg
searches the chip's RAM. Lines you type go to the firmware on down channel 0.
`dseg rtt query`, `dseg rtt summary` and `dseg rtt plot` search, summarize and plot the
recording, and `--telnet` serves channel 0 on port 19021, like J-Link, for tools that
expect it.

`dseg rtt` uses the probe itself. While the debug server has a session open on the probe
(from the app, GDB or an agent), it captures RTT already: read it in the app's
**Console** (Ctrl+1), or with `dseg call rtt.read` and `dseg call rtt.query`.

## Debug from GDB and VS Code

`dseg gdb` serves the GDB remote protocol on port 3333. It opens a session on the probe
plugged in (`--chip`, `--probe` and `--image` choose), or serves one already open
(`--session ses:1`):

```
dseg gdb --image build/firmware.elf
arm-none-eabi-gdb build/firmware.elf -ex "target extended-remote localhost:3333"
```

In GDB, `load` flashes the image, and breakpoints, watchpoints, stepping, Ctrl-C and `run`
work as usual. `monitor help` lists dseg's own commands, such as `monitor fault`, which
explains a fault.

For VS Code, install the Cortex-Debug extension, start `dseg gdb` in a terminal, and add
this to `.vscode/launch.json`:

```json
{
  "version": "0.2.0",
  "configurations": [
    {
      "type": "cortex-debug",
      "request": "launch",
      "name": "dseg",
      "servertype": "external",
      "gdbTarget": "localhost:3333",
      "executable": "build/firmware.elf",
      "runToEntryPoint": "main"
    }
  ]
}
```

STM32CubeIDE, other Eclipse-based IDEs and CLion connect the same way, as a remote GDB
server on `localhost:3333`.

## Let an AI agent use it

`dseg mcp` serves dseg to an AI agent over the Model Context Protocol. The agent uses the
same debug server as you, so it sees the same probes and sessions, and you see what it
does in the app's **Activity** view (Ctrl+5).

### Claude Code

```
claude mcp add --scope user dseg -- dseg mcp
```

`--scope user` makes dseg available in all your projects; leave it out for the current
project alone. Start Claude Code, check that `/mcp` lists dseg, and ask it something like:

- "List the debug probes and open a session on the board."
- "Flash build/firmware.elf, run it, and tell me why it crashes."
- "Watch the RTT log for errors while I press the button."

### Other MCP clients

For a client that reads a JSON configuration, such as Claude Desktop:

```json
{ "mcpServers": { "dseg": { "command": "dseg", "args": ["mcp"] } } }
```

Programs started from the Dock or Start menu may not search the folders your terminal
does, so give the full path when `dseg` alone isn't found: `/usr/local/bin/dseg` on macOS,
`C:\\Users\\<you>\\AppData\\Local\\Programs\\dseg\\dseg.exe` on Windows (JSON needs the doubled
backslashes), `/usr/bin/dseg` with the Linux packages.

### Sharing the target

One client controls the target at a time. You can always take control from an agent, in
the app's top bar, after which its run-control calls are refused until you release control
or leave it idle for two minutes. Calls that can't be undone, such as writing option
bytes, wait for a person's confirmation in the app or with `dseg confirm`. To make every
flash an agent asks for wait for you too, start the server with
`dseg daemon --confirm-writes`.

## Troubleshooting

**`dseg list --probes` shows nothing.** Check that the USB cable carries data, not just
power. On Linux, check that the udev rules are installed and that you unplugged the probe
since. On Windows, an ST-LINK needs ST's driver; in Device Manager it should appear under
Universal Serial Bus devices, not with a warning sign. `dseg list` without `--probes`
lists every USB device.

**A probe is listed, but `session.open` can't use it.** Another program has it open:
close IDEs, STM32CubeProgrammer, OpenOCD and other copies of `dseg rtt`.

**The target doesn't answer.** Check the wiring and that the target is powered: dseg reads
the target's voltage on VTref. For firmware that turns off the debug pins or sleeps
deeply, connect under reset: `dseg call session.open '{"connect": "reset_halt"}'`, or
`dseg rtt --connect-under-reset`.

**The app doesn't open.** Run `dseg app` in a terminal to see what it says. The Start menu,
Applications and desktop shortcuts write the same output to `app.log` in dseg's state
folder: `%LOCALAPPDATA%\dseg` on Windows, `~/Library/Application Support/dseg` on macOS and
`~/.local/state/dseg` on Linux.

**The debug server's log.** Every command starts the debug server when it isn't running,
and it keeps running in the background for the next one. It logs to `dsegd.log`: in
`%TEMP%` on Windows, and next to its socket elsewhere (`$XDG_RUNTIME_DIR/dseg` or
`~/.dseg`). To stop it: `dseg daemon --stop`.

**After updating dseg.** A debug server from before the update keeps running until something
stops it. The next `dseg` command replaces it if nothing uses it, and otherwise says so and
carries on with the old one: close the app and restart the agents that use `dseg mcp`, or run
`dseg daemon --stop --force`, which closes their sessions. On Windows, run `dseg daemon --stop`
before the update if the installer says that `dseg.exe` is in use.

Something else? [Open an issue](https://github.com/jefffhaynes/dseg/issues) with
the output of `dseg --version`, `dseg list --json` and the command that failed.

## Uninstall

- **Windows:** Settings > Apps > Installed apps > dseg > Uninstall. It also takes dseg off
  your PATH.
- **macOS:** `sudo rm -rf /Applications/dseg.app /usr/local/bin/dseg` and
  `sudo pkgutil --forget io.github.jefffhaynes.dseg`.
- **Linux:** `sudo apt remove dseg` or `sudo dnf remove dseg`, or `./install.sh --uninstall`
  from the archive, with the options you installed with.

dseg keeps the app window's browser profile and logs in its state folder (see
[Troubleshooting](#troubleshooting)); delete that folder too to remove every trace.
