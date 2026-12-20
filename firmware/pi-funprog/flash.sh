#!/bin/sh
# Runs minichlink through pi-funprog: starts pi-funprog on a pseudo-terminal, passes this script's
# arguments to minichlink, and stops pi-funprog when minichlink exits. For example, to program the
# probe-hs bootloader and application and start them:
#
#   ./flash.sh -w probe-hs-boot.bin 0x08000000 -w probe-hs.bin 0x08008000 -b
#
# PI_FUNPROG_ARGS passes options to pi-funprog, e.g. PI_FUNPROG_ARGS="--swdio 17 --swclk 27".
# PI_FUNPROG and MINICHLINK override the programs used (the test script points them at the
# simulator build).
set -eu
here=$(cd "$(dirname "$0")" && pwd)
port=$(mktemp -u "${TMPDIR:-/tmp}/pi-funprog.XXXXXX")

# shellcheck disable=SC2086 # PI_FUNPROG_ARGS is a list of options
"${PI_FUNPROG:-$here/pi-funprog}" --link "$port" ${PI_FUNPROG_ARGS:-} >/dev/null &
pid=$!
trap 'kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true' EXIT INT TERM

tries=0
while [ ! -L "$port" ]; do
	if ! kill -0 "$pid" 2>/dev/null; then
		echo "flash.sh: pi-funprog did not start; see its message above" >&2
		exit 1
	fi
	tries=$((tries + 1))
	if [ "$tries" -gt 100 ]; then
		echo "flash.sh: pi-funprog did not create $port" >&2
		exit 1
	fi
	sleep 0.05
done

"${MINICHLINK:-$here/minichlink}" -C funprog -c "s:$port" "$@"
