// A Cortex-Debug session against `dseg gdb`, run inside VS Code as an extension test
// (`--extensionTestsPath`): it starts the debug configuration a person would put in
// launch.json, then presses what they would press (pause, continue, step, Cortex-Debug's
// reset) and checks what VS Code shows. ../vscode.ps1 starts `dseg gdb` on the board first
// and sets these environment variables:
//
//   DSEG_BENCH_GDB      arm-none-eabi-gdb for Cortex-Debug to run
//   DSEG_BENCH_ELF      the bench firmware's ELF file
//   DSEG_BENCH_SOURCE   the firmware's src/main.rs, for a line breakpoint
//   DSEG_BENCH_TARGET   where `dseg gdb` listens, such as localhost:3333
//   DSEG_BENCH_RESULTS  file to write the results table to, as JSON
//   DSEG_BENCH_LOG      file to append every debug adapter message to

const vscode = require('vscode');
const fs = require('fs');

const env = process.env;

function log(line) {
  fs.appendFileSync(env.DSEG_BENCH_LOG, `${new Date().toISOString()} ${line}\n`);
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

// Every event Cortex-Debug's debug adapter sends, in order.
const events = [];

// Waits for an event after index `from` that `match` accepts, and returns it.
async function waitEvent(from, match, ms, what) {
  const deadline = Date.now() + ms;
  for (;;) {
    for (let i = from; i < events.length; i++) {
      if (match(events[i])) {
        return events[i];
      }
    }
    if (Date.now() > deadline) {
      const seen = events
        .slice(from)
        .map((e) => e.event + (e.body && e.body.reason ? `(${e.body.reason})` : ''))
        .join(', ');
      throw new Error(`no ${what} within ${ms / 1000} s; events since: ${seen || 'none'}`);
    }
    await sleep(50);
  }
}

const stopped = (e) => e.event === 'stopped';

// The console text Cortex-Debug sent after index `from`.
function consoleSince(from) {
  return events
    .slice(from)
    .filter((e) => e.event === 'output')
    .map((e) => e.body.output)
    .join('');
}

const results = [];

// Writes the results so far, after every check, so that the table still shows the checks
// that finished if VS Code has to be stopped part way.
function saveResults() {
  fs.writeFileSync(env.DSEG_BENCH_RESULTS, JSON.stringify(results, null, 2));
}

async function check(name, body) {
  const started = Date.now();
  try {
    const detail = await body();
    results.push({ Check: name, Result: 'PASS', Ms: Date.now() - started, Detail: String(detail) });
    log(`PASS ${name}: ${detail}`);
    return true;
  } catch (e) {
    results.push({ Check: name, Result: 'FAIL', Ms: Date.now() - started, Detail: e.message });
    log(`FAIL ${name}: ${e.stack || e.message}`);
    return false;
  } finally {
    saveResults();
  }
}

function skip(name, why) {
  results.push({ Check: name, Result: 'SKIP', Ms: 0, Detail: why });
  saveResults();
}

function assert(condition, message) {
  if (!condition) {
    throw new Error(message);
  }
}

exports.run = async function run() {
  const tracker = vscode.debug.registerDebugAdapterTrackerFactory('cortex-debug', {
    createDebugAdapterTracker() {
      return {
        onWillReceiveMessage: (m) => log(`>> ${JSON.stringify(m).slice(0, 2000)}`),
        onDidSendMessage: (m) => {
          log(`<< ${JSON.stringify(m).slice(0, 2000)}`);
          if (m.type === 'event') {
            events.push(m);
          }
        },
        onError: (e) => log(`adapter error: ${e && e.message}`),
        onExit: (code, signal) => log(`adapter exited: ${code} ${signal}`),
      };
    },
  });
  let session;
  let thread = 1;

  // A request to the debug adapter. One that is not answered within `ms` fails, so that a
  // lost answer fails its own check instead of stalling the whole run.
  function request(command, args, ms = 15000) {
    let timer;
    const timeout = new Promise((_, reject) => {
      timer = setTimeout(() => reject(new Error(`no answer to ${command} within ${ms / 1000} s`)), ms);
    });
    return Promise.race([session.customRequest(command, args), timeout]).finally(() => clearTimeout(timer));
  }

  // The top frame: its id, function name and line.
  async function stackFrames() {
    const trace = await request('stackTrace', { threadId: thread, startFrame: 0, levels: 5 });
    assert(trace.stackFrames.length > 0, 'the call stack is empty');
    return trace.stackFrames;
  }

  async function topFrame() {
    return (await stackFrames())[0];
  }

  // The address a frame is at: its instruction pointer reference, or the address
  // Cortex-Debug puts in its name ("main@0x34180532").
  function frameAddress(frame) {
    const named = /@(0x[0-9a-f]+)/i.exec(frame.name || '');
    return frame.instructionPointerReference || (named && named[1]);
  }

  // Whether the core is stopped in main. The first line of a Rust main is often code
  // inlined from another function, which the debugger shows as a frame of its own (named
  // core::ptr::write_volatile, say) on top of main, at the same address.
  function inMain(frames) {
    const isMain = (f) => /\bmain\b/.test(f.name || '');
    if (isMain(frames[0])) {
      return true;
    }
    const pc = frameAddress(frames[0]);
    return frames.length > 1 && isMain(frames[1]) && !!pc && frameAddress(frames[1]) === pc;
  }

  async function evaluate(expression, frameId) {
    const r = await request('evaluate', { expression, frameId, context: 'watch' });
    return r.result;
  }

  async function number(expression, frameId) {
    const text = await evaluate(expression, frameId);
    const m = /^\s*(0x[0-9a-fA-F]+|-?\d+)/.exec(text);
    assert(m, `${expression} is '${text}', not a number`);
    return Number(m[1]);
  }

  try {
    const folder = vscode.workspace.workspaceFolders && vscode.workspace.workspaceFolders[0];
    const config = {
      type: 'cortex-debug',
      request: 'launch',
      name: 'dseg gdb (STM32N6 bench)',
      servertype: 'external',
      gdbTarget: env.DSEG_BENCH_TARGET,
      executable: env.DSEG_BENCH_ELF,
      gdbPath: env.DSEG_BENCH_GDB,
      runToEntryPoint: 'main',
      showDevDebugOutput: 'raw',
    };
    log(`launch ${JSON.stringify(config)}`);

    const launched = await check('Cortex-Debug launches through dseg gdb and stops at main', async () => {
      const started = Date.now();
      const from = events.length;
      const ok = await vscode.debug.startDebugging(folder, config);
      assert(ok, 'VS Code did not start the debug session');
      session = vscode.debug.activeDebugSession;
      assert(session && session.type === 'cortex-debug', 'no Cortex-Debug session is active');
      const stop = await waitEvent(from, stopped, 60000, 'stop at main');
      thread = stop.body.threadId || 1;
      // Cortex-Debug answers with placeholder frames while it starts; ask until it is done.
      let frames;
      for (let i = 0; i < 20; i++) {
        frames = await stackFrames();
        if (inMain(frames)) {
          break;
        }
        await sleep(250);
      }
      const where = frames.slice(0, 2).map((f) => `${f.name} line ${f.line}`).join(', called from ');
      assert(inMain(frames), `stopped in ${where}, not main`);
      const said = consoleSince(from);
      const restarted = /without a reset/.test(said) ? '; monitor reset halt restarted it without a reset' : '';
      return `stopped in ${where} after ${Date.now() - started} ms${restarted}`;
    });

    if (!launched) {
      for (const name of [
        'Watches, variables and memory',
        'A line breakpoint in the loop',
        'Pause and continue',
        'Step over',
        "Cortex-Debug's reset restarts the program without a reset",
      ]) {
        skip(name, 'the launch failed');
      }
    } else {
      await check('Watches, variables and memory', async () => {
        const frame = await topFrame();
        const magic = await number('n6_rtt_bench::BENCH_MAGIC', frame.id);
        assert(magic === 0x4e36b00f, `BENCH_MAGIC is ${magic.toString(16)}`);
        const scopes = await request('scopes', { frameId: frame.id });
        const names = scopes.scopes.map((s) => s.name);
        let shown = 0;
        for (const scope of scopes.scopes) {
          const vars = await request('variables', { variablesReference: scope.variablesReference });
          shown += vars.variables.length;
        }
        const mem = await request('readMemory', { memoryReference: '0x34180400', count: 8 });
        const bytes = Buffer.from(mem.data || '', 'base64');
        assert(bytes.length === 8, `readMemory returned ${bytes.length} bytes`);
        const stack = bytes.readUInt32LE(0);
        assert(stack === 0x341ffd00, `the vector table's stack pointer reads ${stack.toString(16)}`);
        return `BENCH_MAGIC 0x4e36b00f; scopes ${names.join(', ')} with ${shown} entries; vector table reads 0x341ffd00`;
      });

      await check('A line breakpoint in the loop', async () => {
        // The line that adds one to BENCH_COUNTER.
        const source = fs.readFileSync(env.DSEG_BENCH_SOURCE, 'utf8').split(/\r?\n/);
        const index = source.findIndex((l) => l.includes('write_volatile(addr_of_mut!(BENCH_COUNTER), c)'));
        assert(index >= 0, 'the BENCH_COUNTER line is not in main.rs');
        const bp = new vscode.SourceBreakpoint(
          new vscode.Location(vscode.Uri.file(env.DSEG_BENCH_SOURCE), new vscode.Position(index, 0)),
        );
        vscode.debug.addBreakpoints([bp]);
        try {
          await sleep(500);
          const from = events.length;
          await request('continue', { threadId: thread });
          const stop = await waitEvent(from, stopped, 10000, 'breakpoint stop');
          assert(stop.body.reason === 'breakpoint', `stopped for '${stop.body.reason}'`);
          const frame = await topFrame();
          return `stopped for the breakpoint at line ${index + 1}, in ${frame.name} line ${frame.line}`;
        } finally {
          vscode.debug.removeBreakpoints([bp]);
          await sleep(500);
        }
      });

      await check('Pause and continue', async () => {
        const frame = await topFrame();
        const before = await number('n6_rtt_bench::BENCH_COUNTER', frame.id);
        let from = events.length;
        await request('continue', { threadId: thread });
        await sleep(1000);
        from = events.length;
        await request('pause', { threadId: thread });
        const stop = await waitEvent(from, stopped, 5000, 'pause');
        const after = await number('n6_rtt_bench::BENCH_COUNTER', (await topFrame()).id);
        assert(after > before, `BENCH_COUNTER went from ${before} to ${after}`);
        return `paused (${stop.body.reason}); BENCH_COUNTER went from ${before} to ${after} in about 1 s`;
      });

      await check('Step over', async () => {
        const before = await topFrame();
        const from = events.length;
        await request('next', { threadId: thread });
        const stop = await waitEvent(from, stopped, 10000, 'step');
        const after = await topFrame();
        return `stopped (${stop.body.reason}) at ${after.name} line ${after.line}, from line ${before.line}`;
      });

      await check("Cortex-Debug's reset restarts the program without a reset", async () => {
        const from = events.length;
        // Cortex-Debug (1.12.1) answers reset-device only when the reset fails, and its own
        // reset button sends it without waiting, so the test does the same and waits for
        // the stop instead. "reset" is the argument the button sends.
        session.customRequest('reset-device', 'reset').then(
          () => log('reset-device answered'),
          (e) => log(`reset-device failed: ${e && e.message}`),
        );
        const stop = await waitEvent(from, stopped, 20000, 'stop after the reset');
        const said = consoleSince(from);
        assert(/without a reset/.test(said), `the console did not show a restart without a reset: ${said.slice(-400)}`);
        let frame;
        for (let i = 0; i < 20; i++) {
          frame = await topFrame();
          if (frame.name && !/^\?/.test(frame.name)) {
            break;
          }
          await sleep(250);
        }
        return `stopped (${stop.body.reason}) in ${frame.name} line ${frame.line}`;
      });
    }

    if (session) {
      await check('Stopping the session lets go of the target', async () => {
        const ended = new Promise((resolve) => {
          const sub = vscode.debug.onDidTerminateDebugSession((s) => {
            if (s.id === session.id) {
              sub.dispose();
              resolve();
            }
          });
        });
        const started = Date.now();
        await vscode.debug.stopDebugging(session);
        await Promise.race([ended, sleep(15000).then(() => { throw new Error('the session did not end within 15 s'); })]);
        return `ended after ${Date.now() - started} ms`;
      });
    }
  } catch (e) {
    log(`stopped early: ${e.stack || e.message}`);
    results.push({ Check: 'The run', Result: 'FAIL', Ms: 0, Detail: e.message });
  } finally {
    tracker.dispose();
    saveResults();
  }
};
