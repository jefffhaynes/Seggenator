dbg @VERSION@: open debug probe tools for microcontrollers. One program, `dbg`, carries the
command line, the debug server, the MCP server for AI agents, the GDB server and the
desktop app. It works with CMSIS-DAP, ST-LINK and J-Link (SWD) probes today.

**Getting started:** [docs/getting-started.md](https://github.com/jefffhaynes/Seggenator/blob/main/docs/getting-started.md)

| System | Download | Notes |
|---|---|---|
| Windows 10 and 11, x64 | `dbg-@VERSION@-x86_64-windows.msi` | Installs for you alone, no admin rights; adds dbg to your PATH and the Start menu. `.zip` for a portable copy. ST-LINK probes need ST's USB driver; CMSIS-DAP probes and current J-Links need none. |
| macOS 11 or later, Apple silicon and Intel | `dbg-@VERSION@-macos-universal.pkg` | Installs dbg.app and `/usr/local/bin/dbg`. Not notarized yet, so macOS asks before opening it: see the guide. `.tar.gz` for the binaries alone. |
| Debian, Ubuntu, Raspberry Pi OS (64-bit) | `dbg_@VERSION@_amd64.deb`, `dbg_@VERSION@_arm64.deb` | Includes the udev rules that let you use probes without root. |
| Fedora, RHEL, openSUSE | `dbg-@VERSION@-1.x86_64.rpm`, `dbg-@VERSION@-1.aarch64.rpm` | Includes the udev rules. |
| Other Linux (glibc 2.35 or later) | `dbg-@VERSION@-x86_64-linux.tar.gz`, `dbg-@VERSION@-aarch64-linux.tar.gz` | Unpack and run `./install.sh`. |

`SHA256SUMS` holds the checksum of every file. Try it without hardware: `dbg app --sim`.
