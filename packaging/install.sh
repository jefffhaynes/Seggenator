#!/bin/sh
# Installs dseg from an unpacked release archive (dseg-<version>-<platform>.tar.gz).
#
#   ./install.sh              install for this user, in ~/.local
#   sudo ./install.sh --system
#                             install for everyone, in /usr/local
#   ./install.sh --prefix DIR install in DIR/bin (and DIR/share on Linux)
#   ./install.sh --no-udev    skip the USB rules (Linux)
#   ./install.sh --uninstall  remove what an install with the same options put in place
#
# It copies dseg and dseg-app into <prefix>/bin. On Linux it also adds an entry for the app
# to the desktop's application menu, and udev rules that let people use debug probes
# without root, which needs sudo once when not run as root.
#
# The .deb, .rpm, .pkg and .msi installers do all of this by themselves; this script is for
# the archives.

set -eu

here=$(cd "$(dirname "$0")" && pwd)
os=$(uname -s)
prefix="$HOME/.local"
udev=yes
action=install

while [ $# -gt 0 ]; do
    case "$1" in
        --system) prefix=/usr/local ;;
        --prefix) shift; prefix=${1:?--prefix needs a folder} ;;
        --prefix=*) prefix=${1#--prefix=} ;;
        --no-udev) udev=no ;;
        --uninstall) action=uninstall ;;
        -h|--help) sed -n '2,17p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) echo "install.sh: unknown option $1 (see --help)" >&2; exit 2 ;;
    esac
    shift
done

bin="$prefix/bin"
share="$prefix/share"
rules=/etc/udev/rules.d/60-dseg.rules

# Runs a command as root, through sudo when not root already.
as_root() {
    if [ "$(id -u)" -eq 0 ]; then
        "$@"
    elif command -v sudo >/dev/null 2>&1; then
        sudo "$@"
    else
        echo "install.sh: '$*' needs root, and sudo is not installed" >&2
        return 1
    fi
}

if [ "$action" = uninstall ]; then
    rm -f "$bin/dseg" "$bin/dseg-app"
    if [ "$os" = Linux ]; then
        rm -f "$share/applications/dseg.desktop" "$share/icons/hicolor/scalable/apps/dseg.svg"
        if [ "$udev" = yes ] && [ -f "$rules" ]; then
            echo "Removing $rules (needs root)"
            as_root rm -f "$rules"
            if command -v udevadm >/dev/null 2>&1; then
                as_root udevadm control --reload-rules || true
            fi
        fi
    fi
    echo "Removed dseg from $bin."
    exit 0
fi

for f in dseg dseg-app; do
    if [ ! -f "$here/$f" ]; then
        echo "install.sh: $here/$f is missing; run this script from the unpacked archive" >&2
        exit 1
    fi
done

mkdir -p "$bin"
for f in dseg dseg-app; do
    # Copy to a temporary name and rename, so a running copy is replaced, not overwritten.
    cp "$here/$f" "$bin/.$f.new"
    chmod 755 "$bin/.$f.new"
    mv -f "$bin/.$f.new" "$bin/$f"
done
if [ "$os" = Darwin ]; then
    # A browser marks downloads as quarantined, and Gatekeeper then refuses to run the
    # unsigned binaries.
    xattr -d com.apple.quarantine "$bin/dseg" "$bin/dseg-app" 2>/dev/null || true
fi
echo "Installed dseg and dseg-app in $bin."

if [ "$os" = Linux ]; then
    mkdir -p "$share/applications" "$share/icons/hicolor/scalable/apps"
    cp "$here/dseg.svg" "$share/icons/hicolor/scalable/apps/dseg.svg"
    # The menu entry names dseg-app by its full path, since desktops don't always search
    # ~/.local/bin.
    sed "s|^Exec=dseg-app|Exec=$bin/dseg-app|" "$here/dseg.desktop" >"$share/applications/dseg.desktop"
    command -v update-desktop-database >/dev/null 2>&1 &&
        update-desktop-database -q "$share/applications" 2>/dev/null || true
    echo "Added dseg to the desktop's application menu."

    if [ "$udev" = yes ]; then
        if [ ! -d /etc/udev ]; then
            echo "udev is not installed here, so there are no USB rules to add."
        elif [ -f /usr/lib/udev/rules.d/60-dseg.rules ]; then
            echo "The dseg package's udev rules are already installed."
        elif [ -f "$rules" ] && cmp -s "$here/60-dseg.rules" "$rules"; then
            echo "The udev rules in $rules are up to date."
        else
            echo "Installing udev rules for debug probes in $rules (needs root)"
            # The rules give probes to the plugdev group, for SSH and headless use; some
            # distributions (Fedora, Arch) don't have that group.
            if ! getent group plugdev >/dev/null 2>&1 && command -v groupadd >/dev/null 2>&1; then
                as_root groupadd --system plugdev || true
            fi
            as_root install -m 644 "$here/60-dseg.rules" "$rules"
            if command -v udevadm >/dev/null 2>&1; then
                as_root udevadm control --reload-rules || true
                as_root udevadm trigger --subsystem-match=usb --action=change || true
            fi
            echo "Unplug probes that were plugged in and plug them in again."
        fi
    fi
fi

case ":$PATH:" in
    *":$bin:"*) ;;
    *) echo
       echo "$bin is not on your PATH. Add this line to your shell's startup file:"
       echo "    export PATH=\"$bin:\$PATH\"" ;;
esac
echo
echo "Try it:  dseg app --sim       (a simulated board, no hardware needed)"
echo "         dseg list --probes"
