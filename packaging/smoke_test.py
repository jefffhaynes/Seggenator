#!/usr/bin/env python3
"""Smoke test for a built or installed dseg: starts each of its servers and talks to it.

    python3 packaging/smoke_test.py PATH_TO_DSEG

Checks that:
  - dseg runs and reports its version;
  - `dseg app` serves the app's front end that was built into it;
  - `dseg call` starts a debug server (`dseg daemon`) when none is running, and answers
    through it;
  - `dseg mcp` answers an MCP client's initialize and tools/list requests;
  - `dseg gdb` answers GDB's first packet on a TCP port.

Every debug server it starts listens on an endpoint of the test's own, so a dseg already
running is left alone, and all but the first one runs a simulated board with USB off, so
no hardware is needed. The release workflow runs it on each package after installing it.
Exits with status 1 at the first failure.
"""

import atexit
import json
import os
import queue
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request

TIMEOUT = 60.0


def fail(message):
    print(f"FAIL: {message}", flush=True)
    sys.exit(1)


def ok(message):
    print(f"ok: {message}", flush=True)


def lines_of(stream):
    """A queue that receives each line of `stream` as it is read, then None at its end."""
    q = queue.Queue()

    def pump():
        for line in iter(stream.readline, ""):
            q.put(line.rstrip("\r\n"))
        q.put(None)

    threading.Thread(target=pump, daemon=True).start()
    return q


def wait_for(predicate, what, timeout=TIMEOUT):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        result = predicate()
        if result:
            return result
        time.sleep(0.2)
    fail(f"timed out waiting for {what}")


def private_endpoint(name):
    if os.name == "nt":
        return f"dseg-smoke-{name}-{os.getpid()}"
    folder = tempfile.mkdtemp(prefix="dseg-smoke-")
    atexit.register(shutil.rmtree, folder, ignore_errors=True)
    return os.path.join(folder, "dsegd.sock")


def stop(process):
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(timeout=10)
        except subprocess.TimeoutExpired:
            process.kill()


def stop_daemons_on(endpoint):
    """Stops debug servers that dseg started by itself on `endpoint`, found by command line."""
    if os.name == "nt":
        script = (
            "Get-CimInstance Win32_Process | Where-Object { $_.CommandLine -like "
            f"'*--endpoint*{endpoint}*' }} | ForEach-Object {{ Stop-Process -Id $_.ProcessId -Force }}"
        )
        subprocess.run(["powershell", "-NoProfile", "-Command", script], check=False)
    else:
        try:
            subprocess.run(["pkill", "-f", f"daemon --endpoint {endpoint}"], check=False)
        except FileNotFoundError:
            print(f"note: pkill is not installed; stop the debug server on {endpoint} by hand")


def run(dseg, *args, env=None):
    """Runs dseg to the end of its output and returns the result.

    Fails rather than waits when the output stays open: subprocess.run would wait forever on
    Windows after a timeout, for the end of output that a program dseg started still holds.
    """
    process = subprocess.Popen(
        [dseg, *args],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        env=env,
    )
    try:
        stdout, stderr = process.communicate(timeout=TIMEOUT)
    except subprocess.TimeoutExpired:
        exited = process.poll() is not None
        process.kill()
        if exited:
            fail(
                f"dseg {' '.join(args)} exited, but its output was still open {TIMEOUT:.0f} s"
                " later: a program it started holds on to it"
            )
        fail(f"dseg {' '.join(args)} did not finish in {TIMEOUT:.0f} s")
    return subprocess.CompletedProcess(process.args, process.returncode, stdout, stderr)


def check_version(dseg):
    result = run(dseg, "--version")
    if result.returncode != 0 or not result.stdout.startswith("dseg "):
        fail(f"dseg --version: {result.stdout!r} {result.stderr!r}")
    ok(result.stdout.strip())


def check_app(dseg):
    process = subprocess.Popen(
        [dseg, "app", "--sim", "--no-open", "--port", "0"],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
        text=True,
    )
    try:
        output = lines_of(process.stderr)
        url = None
        deadline = time.monotonic() + TIMEOUT
        while url is None and time.monotonic() < deadline:
            try:
                line = output.get(timeout=1)
            except queue.Empty:
                continue
            if line is None:
                fail("dseg app exited before serving the app")
            if "http://127.0.0.1:" in line:
                url = line[line.index("http://") :].split("#")[0]
        if url is None:
            fail("dseg app printed no address")
        with urllib.request.urlopen(url, timeout=TIMEOUT) as response:
            page = response.read().decode("utf-8", "replace")
        if "<title>dseg</title>" not in page or "not in this build" in page:
            fail(f"dseg app at {url} does not serve the built front end")
        ok(f"dseg app serves the front end at {url}")
    finally:
        stop(process)


def check_call_starts_a_daemon(dseg):
    endpoint = private_endpoint("call")
    env = dict(os.environ, DSEG_ENDPOINT=endpoint)
    try:
        result = run(dseg, "call", "probe.list", "--json", env=env)
        if result.returncode != 0:
            fail(f"dseg call probe.list: {result.stdout} {result.stderr}")
        answer = json.loads(result.stdout)
        if "probes" not in json.dumps(answer):
            fail(f"dseg call probe.list answered {result.stdout!r}")
        ok("dseg call started a debug server and listed probes through it")
    finally:
        stop_daemons_on(endpoint)


def check_mcp(dseg, env):
    process = subprocess.Popen(
        [dseg, "mcp", "--no-start"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        text=True,
        env=env,
    )
    try:
        output = lines_of(process.stdout)

        def request(message):
            process.stdin.write(json.dumps(message) + "\n")
            process.stdin.flush()

        def answer(id_):
            deadline = time.monotonic() + TIMEOUT
            while time.monotonic() < deadline:
                try:
                    line = output.get(timeout=1)
                except queue.Empty:
                    continue
                if line is None:
                    fail("dseg mcp exited")
                message = json.loads(line)
                if message.get("id") == id_:
                    if "error" in message:
                        fail(f"dseg mcp: {message['error']}")
                    return message["result"]
            fail("dseg mcp did not answer")

        request(
            {
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-06-18",
                    "capabilities": {},
                    "clientInfo": {"name": "smoke-test", "version": "0"},
                },
            }
        )
        server = answer(1).get("serverInfo", {})
        request({"jsonrpc": "2.0", "method": "notifications/initialized"})
        request({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})
        tools = answer(2).get("tools", [])
        if not tools:
            fail("dseg mcp offers no tools")
        ok(f"dseg mcp ({server.get('name')}) offers {len(tools)} tools")
    finally:
        process.stdin.close()
        stop(process)


def gdb_packet(payload):
    checksum = sum(payload.encode()) % 256
    return f"${payload}#{checksum:02x}".encode()


def check_gdb(dseg, env):
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
    process = subprocess.Popen(
        [dseg, "gdb", "--port", str(port), "--no-start", "--as", "app"],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
        text=True,
        env=env,
    )
    try:
        lines_of(process.stderr)

        def connected():
            if process.poll() is not None:
                fail(f"dseg gdb exited with status {process.returncode}")
            try:
                return socket.create_connection(("127.0.0.1", port), timeout=1)
            except OSError:
                return None

        conn = wait_for(connected, f"dseg gdb on port {port}")
        with conn:
            conn.settimeout(TIMEOUT)
            conn.sendall(gdb_packet("qSupported:multiprocess+;swbreak+;hwbreak+"))
            reply = b""
            while b"#" not in reply.lstrip(b"+") or len(reply.split(b"#")[-1]) < 2:
                chunk = conn.recv(4096)
                if not chunk:
                    break
                reply += chunk
            conn.sendall(b"+")
            if b"PacketSize" not in reply:
                fail(f"dseg gdb answered qSupported with {reply!r}")
            conn.sendall(gdb_packet("D"))
        ok(f"dseg gdb answered GDB on port {port}")
    finally:
        stop(process)


def main():
    if len(sys.argv) != 2:
        print(__doc__)
        sys.exit(2)
    dseg = sys.argv[1]
    check_version(dseg)
    check_app(dseg)
    check_call_starts_a_daemon(dseg)

    endpoint = private_endpoint("sim")
    env = dict(os.environ, DSEG_ENDPOINT=endpoint)
    daemon = subprocess.Popen(
        [dseg, "daemon", "--sim", "--no-usb"],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        env=env,
    )
    try:
        wait_for(
            lambda: run(dseg, "call", "api.describe", "--no-start", env=env).returncode == 0,
            "dseg daemon --sim",
        )
        ok("dseg daemon --sim is answering")
        check_mcp(dseg, env)
        check_gdb(dseg, env)
    finally:
        stop(daemon)
    print("All smoke tests passed.")


if __name__ == "__main__":
    main()
