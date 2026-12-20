# The app

The debugger's app for people: an RTT console, debug views, probes and an activity log.
It is a single-page web app (TypeScript, React, Vite) that talks to the debug server's
public API over one WebSocket, exactly as agents and scripts do. `dbg app` serves it on
localhost and opens it in a window of its own. Each window is a client of the debug
server (`dbg daemon`), so it sees the same probes and sessions as agents using `dbg mcp`;
with `--sim`, `dbg app` runs a private server with a simulated board instead.

## Views

- **Console** (Ctrl+1): every RTT channel on one timeline with debug events (halts,
  faults, resets) and gaps. Search as you type with the same query language as
  `dbg rtt query` (`level>=warn module:i2c* /time ?out/i last:30s`), either filtering or
  highlighting; Alt+Enter searches the server's whole recording, including `around:`
  and `before:` anchors. Per-channel counts, a summary of what changed in the last minute,
  plots of `name=value` numbers and CBOR values (one chart per series on a shared time
  axis), halt-on triggers that run `core.run_until`, an inspector for a selected line, and
  a send bar for down channels. Export as .log or .jsonl.
- **Debug** (Ctrl+2): source with breakpoints in the gutter, call stack, breakpoints,
  fault report, watches (editable) and locals, registers (editable), memory (editable,
  live refresh), and chip details, with a compact console underneath.
- **Probes** (Ctrl+3): probes, sessions, loading symbols, and flashing firmware.
- **Activity** (Ctrl+4): the server's journal of calls by people and agents, who controls
  the core, and confirmations waiting for a person.

Run control lives in the top bar: F5 resume, F6 halt, F10, F11 and Shift+F11 step, and
reset. When an agent controls the core, the bar says so and offers to take control.

## Working on it

```
npm ci
npm run dev            # Vite on http://localhost:5173, with hot reload
```

In another terminal, start a server that accepts the development page:

```
cargo run -p dbg-cli -- app --sim --no-open --dev-origin http://localhost:5173
```

It prints the development address with its token; open that. Vite forwards `/rpc` to
port 7878 (set `DBG_APP_SERVER` to another address to change that).

`npm run build` writes `dist/`, which the `dbg-web` crate embeds in `dbg` at build time
(or `DBG_APP_DIST` points it elsewhere). Without it, `dbg app` serves a page saying the
app was not built; `dbg app --assets-dir app/dist` serves a folder instead of the
embedded copy.

Checks: `npm run typecheck`, `npm test`.

## The API types

`src/api/generated.ts` is generated from the API's JSON Schema
(`crates/dbg-api/schema/dbg-api.schema.json`) by `npm run gen:api`, which `npm run build`
runs first. `npm run check:api` fails when the generated file is out of date. Every call
goes through `api()` in `src/store/app.ts`, which fills in the session, keeps the state
block that comes back with every answer, and shows errors with the server's hint.

## Security

The server listens on 127.0.0.1 only. The API needs a random token that `dbg app` puts in
the address's fragment, so it never reaches a request line or a log; the app moves it to
session storage and removes it from the address bar. WebSocket connections from other
web pages are refused by their Origin, requests naming another host are refused (against
DNS rebinding), and pages carry a strict Content Security Policy. `dbg app` hands the
browser a file that only the current user can read, instead of putting the token on a
command line other users could see.
