# dbg

Open debug probe tools for microcontrollers: flash and debug Arm Cortex-M chips through
CMSIS-DAP, ST-LINK and J-Link probes, and read their RTT logs. One program, `dbg`, carries the
command line, the debug server (`dbg daemon`), the MCP server for AI agents (`dbg mcp`),
the GDB server (`dbg gdb`) and the desktop app (`dbg app`). `dbg-app` opens the desktop
app without a terminal, for shortcuts.

## Install

On Linux and macOS, from this folder:

```
./install.sh            # for you, in ~/.local/bin
sudo ./install.sh --system   # for everyone, in /usr/local/bin
```

On Linux it also adds the app to the application menu and installs udev rules so that
debug probes work without root (it asks for sudo for that). `./install.sh --help` lists
the options, including `--uninstall`.

On Windows, put `dbg.exe` and `dbg-app.exe` in a folder on your PATH, or use the .msi
installer instead, which does that and adds a Start menu entry.

## Try it

```
dbg app --sim          # the app, on a simulated board: no hardware needed
dbg list --probes      # the debug probes plugged in
```

The getting-started guide covers connecting a probe, flashing, RTT, GDB and VS Code, and
adding dbg to Claude Code: https://github.com/jefffhaynes/Seggenator/blob/main/docs/getting-started.md

dbg is licensed under the MIT license or the Apache License 2.0, at your option
(LICENSE-MIT, LICENSE-APACHE). THIRD-PARTY-NOTICES.txt holds the licences of the
open-source software it is built from.
