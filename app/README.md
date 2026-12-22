# The app

The debugger's app for people: a lightweight RTT viewer and flasher, with debug views,
probes and an activity log beside them. It is a single-page web app (TypeScript, React, Vite) that talks to the debug server's
public API over one WebSocket, exactly as agents and scripts do. `dseg app` serves it on
localhost and opens it in a window of its own. Each window is a client of the debug
server (`dseg daemon`), so it sees the same probes and sessions as agents using `dseg mcp`;
with `--sim`, `dseg app` runs a private server with a simulated board instead.

## Views

- **Console** (Ctrl+1): every RTT channel on one timeline with debug events (halts,
  faults, resets) and gaps. Search as you type with the same query language as
  `dseg rtt query` (`level>=warn module:i2c* /time ?out/i last:30s`), either filtering or
  highlighting; Alt+Enter searches the server's whole recording, including `around:`
  and `before:` anchors. Per-channel counts, a summary of what changed in the last minute,
  plots of `name=value` numbers and CBOR values (one chart per series on a shared time
  axis), halt-on triggers that run `core.run_until`, an inspector for a selected line, and
  a send bar for down channels. Export as .log or .jsonl, or log every new line to a file
  as it arrives (in Chrome and Edge).
- **Debug** (Ctrl+2): source with breakpoints in the gutter, call stack, breakpoints,
  fault report, watches (editable) and locals, registers (editable), memory (editable,
  live refresh), and chip details, with a compact console underneath.
- **Flash** (Ctrl+3): drop or pick an ELF, Intel HEX or raw binary file (a raw binary
  takes a load address), or type a path on this computer; choose what happens after
  programming and whether to verify; flash with progress; erase the chip. Recent files
  stay one click away. A file picked in Chrome or Edge is read again on every flash, so
  F8 (also in the top bar) flashes the latest build from any view, and "Flash again when
  the file changes" programs each new build by itself. "Load symbols only" loads an ELF's
  symbols for a target that already runs it.
- **Probes** (Ctrl+4): probes and sessions.
- **Activity** (Ctrl+5): the server's journal of calls by people and agents, who controls
  the core, and confirmations waiting for a person.

`dseg app --view console` (or `flash`, `debug`, `probes`, `activity`) opens with that view;
otherwise the app opens with the view shown last.

Run control lives in the top bar: F5 resume, F6 halt, F10, F11 and Shift+F11 step, and
reset. When an agent controls the core, the bar says so and offers to take control.

The debug server opens firmware files by path, and a browser does not say where a picked
file is, so the app sends the file to the app server (`POST /files`), which keeps it in a
private temporary folder until it stops and answers the path to pass to `flash.program`.

## Working on it

```
npm ci
npm run dev            # Vite on http://localhost:5173, with hot reload
```

In another terminal, start a server that accepts the development page:

```
cargo run -p dseg-cli -- app --sim --no-open --dev-origin http://localhost:5173
```

It prints the development address with its token; open that. Vite forwards `/rpc` and
`/files` to port 7878 (set `DSEG_APP_SERVER` to another address to change that).

`npm run build` writes `dist/`, which the `dseg-web` crate embeds in `dseg` at build time
(or `DSEG_APP_DIST` points it elsewhere). Without it, `dseg app` serves a page saying the
app was not built; `dseg app --assets-dir app/dist` serves a folder instead of the
embedded copy.

Checks: `npm run typecheck`, `npm test`.

## The API types

`src/api/generated.ts` is generated from the API's JSON Schema
(`crates/dseg-api/schema/dseg-api.schema.json`) by `npm run gen:api`, which `npm run build`
runs first. `npm run check:api` fails when the generated file is out of date. Every call
goes through `api()` in `src/store/app.ts`, which fills in the session, keeps the state
block that comes back with every answer, and shows errors with the server's hint.

## Security

The server listens on 127.0.0.1 only. The API needs a random token that `dseg app` puts in
the address's fragment, so it never reaches a request line or a log; the app moves it to
session storage and removes it from the address bar. WebSocket connections from other
web pages are refused by their Origin, requests naming another host are refused (against
DNS rebinding), and pages carry a strict Content Security Policy. File uploads need the
same token in an `X-Dseg-Token` header, which a page on another site cannot send, and pass
the same Host and Origin checks. `dseg app` hands the browser a file that only the current
user can read, instead of putting the token on a command line other users could see, and
removes it once the window has had time to load it.
