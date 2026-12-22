// The RTT console's data: every decoded line the server has recorded for the session,
// streamed with long polls on rtt.read, plus debug events from events.wait shown on the same
// timeline. Lines live in a plain array outside React (a console can hold a few hundred
// thousand); components subscribe to a version number and read what they need.

import { useSyncExternalStore } from "react";
import { create } from "zustand";
import type { Event, RttLine } from "../api/generated";
import { RpcError } from "../api/rpc";
import { messageText } from "../lib/message";
import { levelRank, type Query, type QueryContext } from "../lib/query";
import { SeriesSet, valuePairs } from "../lib/series";
import type { TimeMode } from "../lib/format";
import { api, onEvent, rpc, sleep, useApp } from "./app";

/** A row of the console: an RTT record, or a debug event placed on the same timeline. */
export interface Row extends Omit<RttLine, "channel"> {
  /** The up channel, or -1 for rows on no channel, such as gaps and debug events. */
  channel: number;
  /** Set on rows that are debug events (halts, faults, resets) rather than RTT records. */
  event?: Event;
  /** The text without the timestamp, level and module prefix, when it has one. */
  message?: string;
}

/** A record from rtt.read as a console row. */
export function toRow(line: RttLine): Row {
  const row: Row = { ...line, channel: line.channel ?? -1 };
  if (line.kind === "text" && (line.level || line.module || line.target_time)) {
    const message = messageText(line);
    if (message !== line.text) row.message = message;
  }
  return row;
}

const MAX_ROWS = 250_000;
const TRIM_TO = 200_000;

type Listener = () => void;

class RttBuffer {
  rows: Row[] = [];
  /** Rows dropped from the front so far; a row's absolute index is base + its index. */
  base = 0;
  version = 0;
  /** Lines counted per channel and per level, since the last clear. */
  byChannel = new Map<number, number>();
  byLevel = new Map<string, number>();
  series = new SeriesSet();
  /** Host time of the first row, for relative times. */
  originUs = 0;
  /** Recent arrival counts, for the lines-per-second readout. */
  private arrivals: Array<[number, number]> = [];
  private listeners = new Set<Listener>();
  private pushListeners = new Set<(rows: Row[]) => void>();
  private pendingNotify = false;

  subscribe = (l: Listener) => {
    this.listeners.add(l);
    return () => this.listeners.delete(l);
  };

  getVersion = () => this.version;

  /**
   * Calls `l` with every batch of rows as it arrives, before any are trimmed. Unlike
   * `subscribe`, which follows animation frames, this runs while the window is hidden too.
   */
  onPush(l: (rows: Row[]) => void): () => void {
    this.pushListeners.add(l);
    return () => this.pushListeners.delete(l);
  }

  get total() {
    return this.base + this.rows.length;
  }

  at(abs: number): Row | undefined {
    return this.rows[abs - this.base];
  }

  push(rows: Row[]) {
    if (rows.length === 0) return;
    // The first row since the console started or was cleared sets "+0 s".
    if (!this.originUs) this.originUs = rows[0].host_time_us;
    for (const l of this.pushListeners) l(rows);
    for (const r of rows) {
      this.rows.push(r);
      if (r.event) continue;
      if (r.channel >= 0) this.byChannel.set(r.channel, (this.byChannel.get(r.channel) ?? 0) + 1);
      const level = r.level ?? "none";
      this.byLevel.set(level, (this.byLevel.get(level) ?? 0) + 1);
      if (r.kind === "cbor" && r.value !== undefined) this.series.addPairs(valuePairs(r.value), r.host_time_us, r.seq);
      else if (r.kind !== "gap" && r.kind !== "marker") this.series.add(r.message ?? r.text, r.host_time_us, r.seq);
    }
    this.arrivals.push([performance.now(), rows.filter((r) => !r.event).length]);
    if (this.rows.length > MAX_ROWS) {
      const drop = this.rows.length - TRIM_TO;
      this.rows.splice(0, drop);
      this.base += drop;
    }
    this.notify();
  }

  /** Lines per second over the last two seconds. */
  rate(): number {
    const now = performance.now();
    this.arrivals = this.arrivals.filter(([t]) => now - t < 2000);
    return this.arrivals.reduce((n, [, c]) => n + c, 0) / 2;
  }

  clear() {
    this.base += this.rows.length;
    this.rows = [];
    this.byChannel.clear();
    this.byLevel.clear();
    this.series.clear();
    this.originUs = 0;
    useConsole.setState({ selected: undefined });
    this.notify();
  }

  reset() {
    this.rows = [];
    this.base = 0;
    this.byChannel.clear();
    this.byLevel.clear();
    this.series.clear();
    this.originUs = 0;
    useConsole.setState({ selected: undefined });
    this.notify();
  }

  /** Coalesces notifications to one per animation frame. */
  private notify() {
    if (this.pendingNotify) return;
    this.pendingNotify = true;
    requestAnimationFrame(() => {
      this.pendingNotify = false;
      this.version++;
      for (const l of this.listeners) l();
    });
  }
}

export const buffer = new RttBuffer();

/** A row as a line of a text log: host time, channel, then the line as the target printed it. */
export function formatRow(r: Row, names: readonly string[]): string {
  const t = new Date(r.host_time_us / 1000).toISOString();
  if (r.event) return `${t} [event ${r.event.kind}] ${r.text}`;
  const ch = r.channel >= 0 ? ` ch${r.channel}${names[r.channel] ? `(${names[r.channel]})` : ""}` : "";
  // A text line already holds the level and module it was classified by; other formats,
  // such as defmt, carry them beside the text.
  const tags =
    r.kind === "sent"
      ? " SENT"
      : r.kind === "text"
        ? ""
        : `${r.level ? ` ${r.level.toUpperCase()}` : ""}${r.module ? ` ${r.module}:` : ""}`;
  return `${t}${ch}${tags} ${r.text}`;
}

export function useBufferVersion() {
  return useSyncExternalStore(buffer.subscribe, buffer.getVersion);
}

/** Console settings the person changes; kept across launches. */
interface ConsoleSettings {
  query: string;
  onlyMatching: boolean;
  channels: number[]; // empty: all
  minLevel: number; // -1: all; 0..4: trace..error
  showEvents: boolean;
  timeMode: TimeMode;
  wrap: boolean;
  follow: boolean;
  paused: boolean;
  plotOpen: boolean;
  plotted: string[];
  selected?: number; // absolute row index
  /** A row the list should scroll to, such as one picked on a plot or a halt-on match;
   * `n` changes with every request, so asking for the same row twice scrolls again. */
  reveal?: { abs: number; n: number };
  /** What a running halt-on trigger waits for, while one is armed. */
  armed?: string;
  set(p: Partial<ConsoleSettings>): void;
}

const saved = (() => {
  try {
    return JSON.parse(localStorage.getItem("dseg-console") ?? "{}") as Partial<ConsoleSettings>;
  } catch {
    return {};
  }
})();

export const useConsole = create<ConsoleSettings>((set, get) => ({
  query: "",
  onlyMatching: true,
  channels: [],
  minLevel: -1,
  showEvents: true,
  timeMode: "clock",
  wrap: false,
  follow: true,
  paused: false,
  plotOpen: false,
  plotted: [],
  ...saved,
  set(p) {
    set(p);
    const { query, onlyMatching, showEvents, timeMode, wrap, plotOpen, plotted, minLevel } = get();
    localStorage.setItem(
      "dseg-console",
      JSON.stringify({ query, onlyMatching, showEvents, timeMode, wrap, plotOpen, plotted, minLevel }),
    );
  },
}));

let revealCount = 0;

/** Selects a row, stops following the newest line, and scrolls the row into view. */
export function revealRow(abs: number) {
  useConsole.getState().set({ selected: abs, follow: false, reveal: { abs, n: ++revealCount } });
}

export interface Filter {
  channels: number[];
  minLevel: number;
  showEvents: boolean;
  query?: Query;
}

export function rowPasses(row: Row, f: Filter, ctx: QueryContext): boolean {
  if (row.event) return f.showEvents && (!f.query || f.query.empty || f.query.matches(row, ctx));
  if (f.channels.length && !f.channels.includes(row.channel)) return false;
  if (f.minLevel >= 0 && row.kind !== "gap" && row.kind !== "marker") {
    const r = levelRank(row.level);
    // Lines without a level count as info.
    if ((r < 0 ? 2 : r) < f.minLevel) return false;
  }
  if (f.query && !f.query.empty && !f.query.matches(row, ctx)) return false;
  return true;
}

/** Event kinds shown as rows in the console. */
const EVENT_ROWS = new Set(["halt", "fault", "reset", "lease", "session", "power", "probe_detached", "probe_attached"]);

let eventSeq = -1;

function eventRow(e: Event): Row {
  return {
    // Client-side rows get negative sequence numbers, so they never collide with RTT's.
    seq: eventSeq--,
    channel: -1,
    channel_seq: 0,
    host_time_us: e.time_us,
    kind: "event",
    text: e.summary,
    level: e.kind === "fault" ? "error" : null,
    module: e.kind,
    event: e,
  };
}

/** A gap row for lines the server dropped before the console read them. */
function missedRow(missed: number, atUs = Date.now() * 1000): Row {
  return {
    seq: eventSeq--,
    channel: -1,
    host_time_us: atUs,
    kind: "gap",
    text: `${missed} line${missed === 1 ? "" : "s"} dropped before the console read them`,
  };
}

let gen = 0;

/** Streams RTT for the current session until it changes or the connection drops. */
async function stream(session: string, g: number) {
  let cursor = 0;
  let quietErrors = 0;
  while (g === gen && rpc.status === "open") {
    if (useConsole.getState().paused) {
      await sleep(250);
      continue;
    }
    try {
      const r = await rpc.call(
        "rtt.read",
        { session, cursor, max_lines: 500, max_bytes: 65_536, wait_ms: 20_000 },
        { timeoutMs: 30_000 },
      );
      if (g !== gen) return;
      quietErrors = 0;
      // A first read from 0 starts at the oldest line still held, so only later misses
      // mean the console fell behind.
      if (r.missed && cursor > 0) buffer.push([missedRow(r.missed, r.lines[0]?.host_time_us)]);
      if (r.lines.length) buffer.push(r.lines.map(toRow));
      cursor = r.next_cursor;
      rttState.setState({ available: true, error: undefined });
    } catch (e) {
      if (g !== gen) return;
      if (e instanceof RpcError && e.kind === "transport") return;
      rttState.setState({
        available: false,
        error: e instanceof RpcError ? { message: e.message, hint: e.hint ?? undefined } : { message: String(e) },
      });
      await sleep(Math.min(500 * ++quietErrors, 3000));
    }
  }
}

export const rttState = create<{ available: boolean; error?: { message: string; hint?: string } }>(() => ({
  available: false,
}));

let following: string | undefined;

function restart() {
  const { session, conn } = useApp.getState();
  if (conn !== "open" || !session) {
    following = undefined;
    gen++;
    return;
  }
  if (session === following) return;
  following = session;
  const g = ++gen;
  buffer.reset();
  void stream(session, g);
}

useApp.subscribe((s, prev) => {
  if (s.session !== prev.session || s.conn !== prev.conn) restart();
});

onEvent((e) => {
  if (!EVENT_ROWS.has(e.kind)) return;
  if (e.session && e.session !== useApp.getState().session) return;
  buffer.push([eventRow(e)]);
});

/** Sends a line of text on a down channel. */
export async function send(channel: number, text: string, hex = false) {
  const r = await api("rtt.send", hex ? { channel, hex: text.replace(/\s+/g, "") } : { channel, text, newline: true });
  if (r.dropped) {
    useApp.getState().toast({ tone: "info", title: `${r.dropped} bytes did not fit in the target's buffer.` });
  }
  return r;
}
