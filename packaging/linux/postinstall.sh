#!/bin/sh
# Runs after the dseg package is installed or upgraded.
#
# Its udev rules give debug probes to the plugdev group, for people working over SSH or on
# machines without a desktop. Debian, Ubuntu and Raspberry Pi OS have that group; Fedora,
# RHEL and openSUSE don't, so it is made here when missing. It is left in place on removal,
# since other packages' rules may use it too.
#
# Then the rules are applied to probes that are plugged in already, so they work without
# being plugged in again. Failures are ignored, as in containers without udev.
if ! getent group plugdev >/dev/null 2>&1 && command -v groupadd >/dev/null 2>&1; then
    groupadd --system plugdev || true
fi
if command -v udevadm >/dev/null 2>&1; then
    udevadm control --reload-rules >/dev/null 2>&1 || true
    udevadm trigger --subsystem-match=usb --action=change >/dev/null 2>&1 || true
fi
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q /usr/share/applications >/dev/null 2>&1 || true
fi
exit 0
