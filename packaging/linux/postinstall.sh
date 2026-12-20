#!/bin/sh
# Runs after the dbg package is installed or upgraded: applies its udev rules to debug
# probes that are plugged in already, so they work without being plugged in again.
# Failures are ignored, as in containers without udev.
if command -v udevadm >/dev/null 2>&1; then
    udevadm control --reload-rules >/dev/null 2>&1 || true
    udevadm trigger --subsystem-match=usb --action=change >/dev/null 2>&1 || true
fi
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q /usr/share/applications >/dev/null 2>&1 || true
fi
exit 0
