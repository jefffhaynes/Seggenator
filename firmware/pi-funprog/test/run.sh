#!/bin/sh
# End-to-end test with no hardware: pi-funprog built against the simulated target
# (test/sim_pins.c), driven by the patched minichlink through a pseudo-terminal. Two minichlink runs
# against one pi-funprog process each write a debug-module data register and read it back, so the
# test covers the serial handshake, target detection (the simulator reports a CH32V305), host and
# target data in both directions, and pi-funprog accepting a second run. The simulator also checks
# every RVSWD frame on the wire and reports errors=N.
#
# Run from the pi-funprog directory with `make test`.
set -eu
cd "$(dirname "$0")/.."

port=$(mktemp -u "${TMPDIR:-/tmp}/pi-funprog-test.XXXXXX")
log=$(mktemp "${TMPDIR:-/tmp}/pi-funprog-test-log.XXXXXX")
./pi-funprog-sim --link "$port" >/dev/null 2>"$log" &
pid=$!
trap 'kill "$pid" 2>/dev/null || true' EXIT INT TERM

tries=0
while [ ! -L "$port" ]; do
	tries=$((tries + 1))
	if [ "$tries" -gt 100 ]; then
		echo "FAIL: pi-funprog-sim did not start" >&2
		cat "$log" >&2
		exit 1
	fi
	sleep 0.05
done

failures=0
for value in 0xa5a5f00f 0x1234abcd; do
	out=$(timeout 60 ./minichlink -C funprog -c "s:$port" -s 0x05 "$value" -m 0x05 2>&1 || true)
	expect=$(printf 'REGISTER 05: %08x' "$value")
	for want in "Found Unknown programmer" "Detected CH32V305" "$expect"; do
		if ! printf '%s\n' "$out" | grep -qF "$want"; then
			echo "FAIL: minichlink output lacks \"$want\" (value $value):" >&2
			printf '%s\n' "$out" >&2
			failures=$((failures + 1))
		fi
	done
done

kill "$pid"
wait "$pid" 2>/dev/null || true
trap - EXIT INT TERM

summary=$(grep '^sim: frames=' "$log" | tail -n 1)
echo "$summary"
if grep -q '^sim: error' "$log" || ! printf '%s\n' "$summary" | grep -q ' errors=0 '; then
	echo "FAIL: the simulated target saw malformed RVSWD frames:" >&2
	grep '^sim: error' "$log" >&2 || true
	failures=$((failures + 1))
fi
if [ "$(grep -c 'minichlink connected' "$log")" -ne 2 ]; then
	echo "FAIL: pi-funprog did not serve both minichlink runs" >&2
	failures=$((failures + 1))
fi
if [ -e "$port" ] || [ -L "$port" ]; then
	echo "FAIL: pi-funprog left $port behind" >&2
	failures=$((failures + 1))
fi
rm -f "$log"

if [ "$failures" -ne 0 ]; then
	echo "FAIL ($failures)" >&2
	exit 1
fi
echo "PASS"
