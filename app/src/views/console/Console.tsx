// The RTT console: every up channel live on one timeline with debug events, searchable with
// the shared query language, with plots, triggers and input to the target.

import {
  ChevronDown,
  ChevronUp,
  CircleAlert,
  Download,
  Eraser,
  FileText,
  Filter,
  Highlighter,
  LineChart,
  OctagonPause,
  Pause,
  Play,
  Search,
  Server,
  Sparkles,
  WrapText,
  X,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { RttChannel, RttCondition, RttLine } from "../../api/generated";
import { RpcError } from "../../api/rpc";
import { canSaveHandles } from "../../lib/files";
import { channelNames, plural } from "../../lib/format";
import { LEVELS, tryParseQuery } from "../../lib/query";
import { api, sleep, useApp } from "../../store/app";
import { startLogging, stopLogging, useLogFile } from "../../store/logfile";
import { buffer, formatRow, revealRow, rttState, useBufferVersion, useConsole, type Filter as RowFilter } from "../../store/rtt";
import { Empty, IconButton, Menu, MenuItem, MenuLabel, MenuSeparator, Segmented, Split, useHotkey } from "../../ui";
import { Inspector } from "./Inspector";
import { channelColor, LogList, ResultRow } from "./LogList";
import { PlotPanel } from "./PlotPanel";
import { SendBar } from "./SendBar";
import { useFiltered } from "./useFiltered";
import "./console.css";

const LEVEL_NAMES = ["Trace", "Debug", "Info", "Warn", "Error"];

export function Console({ compact = false }: { compact?: boolean }) {
  const version = useBufferVersion();
  const c = useConsole();
  const status = useApp((s) => s.status);
  const session = useApp((s) => s.session);
  const rtt = rttState();
  const searchRef = useRef<HTMLInputElement>(null);
  const [hitIndex, setHitIndex] = useState(0);
  const [results, setResults] = useState<{
    query: string;
    lines: RttLine[];
    summary: string;
    total?: number | null;
    /** Where the next page of later matches starts, when there are more. */
    next?: number;
  } | null>(null);
  const [searching, setSearching] = useState(false);

  const parsed = useMemo(() => tryParseQuery(c.query), [c.query]);
  const filter: RowFilter = useMemo(
    () => ({
      channels: c.channels,
      minLevel: c.minLevel,
      showEvents: c.showEvents,
      query: parsed.query && !parsed.query.needsServer ? parsed.query : undefined,
    }),
    [c.channels, c.minLevel, c.showEvents, parsed.query],
  );
  const highlightOnly = !c.onlyMatching;
  const { visible, hits } = useFiltered(filter, highlightOnly, version);
  const highlights = parsed.query?.highlights ?? [];

  useEffect(() => setHitIndex(0), [c.query]);

  const upList = useLastNonEmpty(status?.rtt?.up_channels, session);
  const downList = useLastNonEmpty(status?.rtt?.down_channels, session);
  const upChannels = useMemo(() => channelNames(upList), [upList]);
  const downChannels = useMemo(() => channelNames(downList), [downList]);
  const channelsSeen = useMemo(() => {
    const set = new Set<number>(upChannels.map((_, i) => i));
    for (const ch of buffer.byChannel.keys()) set.add(ch);
    return [...set].sort((a, b) => a - b);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [version, upChannels.length]);

  const focusSearch = useCallback(() => {
    searchRef.current?.focus();
    searchRef.current?.select();
  }, []);
  useHotkey("Mod+f", (e) => {
    e.preventDefault();
    focusSearch();
  });
  useHotkey("/", (e) => {
    e.preventDefault();
    focusSearch();
  });
  useHotkey("Mod+k", (e) => {
    e.preventDefault();
    buffer.clear();
  });

  const nextHit = (dir: 1 | -1) => {
    if (!hits.length) return;
    setHitIndex((i) => (i + dir + hits.length) % hits.length);
  };

  /** Searches the whole recording; with `after`, adds the page of later matches from there. */
  const runServerQuery = async (query: string = c.query, after?: number) => {
    if (!query.trim()) return;
    setSearching(true);
    try {
      const r = await api("rtt.query", { query, limit: 500, max_bytes: 65_536, cursor: after ?? null });
      const page = { query, summary: r.summary, total: r.total, next: r.more_after ? r.next_cursor : undefined };
      setResults((prev) =>
        after !== undefined && prev?.query === query ? { ...page, lines: [...prev.lines, ...r.lines] } : { ...page, lines: r.lines },
      );
    } catch {
      // The error is already shown as a toast.
    } finally {
      setSearching(false);
    }
  };

  const onSearchKey = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (e.key === "Enter") {
      e.preventDefault();
      if (parsed.query?.needsServer || e.altKey) void runServerQuery();
      else if (highlightOnly) nextHit(e.shiftKey ? -1 : 1);
    } else if (e.key === "Escape") {
      if (c.query) c.set({ query: "" });
      else searchRef.current?.blur();
    }
  };

  const toggleChannel = (ch: number, additive: boolean) => {
    if (!additive) c.set({ channels: c.channels.length === 1 && c.channels[0] === ch ? [] : [ch] });
    else c.set({ channels: c.channels.includes(ch) ? c.channels.filter((x) => x !== ch) : [...c.channels, ch] });
  };

  const pick = revealRow;

  const onHaltOn = (cond: Omit<RttCondition, "halt">, label?: string) => void armHalt(cond, label);

  const matchCount = highlightOnly ? hits.length : visible.length;

  if (!session) {
    return <NoSession />;
  }

  const list = (
    <LogList
      visible={visible}
      hits={highlightOnly ? hits : []}
      hitIndex={hitIndex}
      version={version}
      timeMode={c.timeMode}
      wrap={c.wrap}
      follow={c.follow}
      onFollowChange={(follow) => c.set({ follow })}
      selected={c.selected}
      onSelect={(selected) => c.set({ selected })}
      highlights={highlights}
      channelNames={upChannels}
      showChannel={channelsSeen.length > 1}
      reveal={c.reveal}
      empty={<ConsoleEmpty filtered={buffer.total > 0} available={rtt.available} error={rtt.error} />}
    />
  );

  const resultsView = results && (
    <div className="results">
      <div className="results-banner">
        <Server size={14} />
        <span>
          <b>{plural(results.lines.length, "line")}</b>
          {results.total && results.total > results.lines.length ? ` of ${results.total.toLocaleString()}` : ""} from the full
          recording for <code>{results.query}</code>
          <span className="faint"> · {results.summary}</span>
        </span>
        <span className="spacer" />
        <button type="button" className="btn small" onClick={() => setResults(null)}>
          <X size={13} /> Back to live
        </button>
      </div>
      <div className="results-list loglist" role="log" aria-label="Search results">
        {results.lines.map((l) => (
          <ResultRow
            key={l.seq}
            line={l}
            highlights={highlights}
            timeMode={c.timeMode}
            onClick={() => {
              const abs = buffer.rows.findIndex((r) => r.seq === l.seq);
              if (abs >= 0) {
                setResults(null);
                pick(buffer.base + abs);
              }
            }}
          />
        ))}
        {results.lines.length === 0 && <Empty title="Nothing matched" />}
        {results.next !== undefined && (
          <div className="results-more">
            <button
              type="button"
              className="btn small"
              disabled={searching}
              onClick={() => void runServerQuery(results.query, results.next)}
            >
              Show later matches
            </button>
          </div>
        )}
      </div>
    </div>
  );

  // The selected row is gone once enough new lines have pushed it out of the buffer.
  const inspected = c.selected !== undefined && !resultsView && buffer.at(c.selected) ? c.selected : undefined;
  const main = (
    <Split storageKey="console-inspector" initial={inspected !== undefined ? [0.7, 0.3] : [1]} min={200}>
      {resultsView ?? list}
      {inspected !== undefined && (
        <Inspector
          abs={inspected}
          channelNames={upChannels}
          onHaltOn={(q) => onHaltOn(q)}
          onAround={(seq) => {
            const query = `around:seq=${seq},2s`;
            c.set({ query });
            void runServerQuery(query);
          }}
        />
      )}
    </Split>
  );

  return (
    <section className={`console${compact ? " compact" : ""}`} aria-label="RTT console">
      <div className="console-toolbar">
        <div className={`search${parsed.error ? " invalid" : ""}`}>
          <Search size={14} className="faint" />
          <input
            ref={searchRef}
            value={c.query}
            onChange={(e) => c.set({ query: e.target.value })}
            onKeyDown={onSearchKey}
            placeholder="Search or filter: level>=warn mod:motor /timeout/ last:30s"
            aria-label="Search or filter the log"
            aria-invalid={!!parsed.error}
            spellCheck={false}
            autoComplete="off"
          />
          {c.query && !parsed.error && (
            <span className="search-count">
              {parsed.query?.needsServer ? "Enter searches the recording" : plural(matchCount, "match", "matches")}
            </span>
          )}
          {highlightOnly && hits.length > 0 && (
            <>
              <IconButton label="Previous match" shortcut="⇧↵" small onClick={() => nextHit(-1)}>
                <ChevronUp size={14} />
              </IconButton>
              <IconButton label="Next match" shortcut="↵" small onClick={() => nextHit(1)}>
                <ChevronDown size={14} />
              </IconButton>
            </>
          )}
          {c.query && (
            <IconButton label="Clear search" small onClick={() => c.set({ query: "" })}>
              <X size={14} />
            </IconButton>
          )}
        </div>
        {!compact && (
          <Segmented
            label="Search mode"
            value={c.onlyMatching ? "filter" : "highlight"}
            onChange={(v) => c.set({ onlyMatching: v === "filter" })}
            options={[
              { value: "filter", label: <Filter size={13} />, title: "Show only matching lines" },
              { value: "highlight", label: <Highlighter size={13} />, title: "Show every line and highlight matches" },
            ]}
          />
        )}
        <IconButton
          label="Search the full recording on the server"
          shortcut="Alt+↵"
          onClick={() => void runServerQuery()}
          disabled={!c.query || !!parsed.error || searching}
        >
          <Server size={15} className={searching ? "spin" : undefined} />
        </IconButton>
        <Menu
          label="Minimum level"
          className="btn small"
          trigger={
            <>
              {c.minLevel < 0 ? "All levels" : `${LEVEL_NAMES[c.minLevel]}+`} <ChevronDown size={12} />
            </>
          }
        >
          <MenuLabel>Show levels</MenuLabel>
          <MenuItem checked={c.minLevel < 0} onSelect={() => c.set({ minLevel: -1 })}>
            All
          </MenuItem>
          {LEVELS.map((l, i) => (
            <MenuItem
              key={l}
              checked={c.minLevel === i}
              onSelect={() => c.set({ minLevel: i })}
              hint={(buffer.byLevel.get(l) ?? 0).toLocaleString()}
            >
              <span className="lvl-dot" data-level={l} />
              {LEVEL_NAMES[i]}
              {i < 4 ? " and above" : ""}
            </MenuItem>
          ))}
          <MenuSeparator />
          <MenuItem checked={c.showEvents} onSelect={() => c.set({ showEvents: !c.showEvents })}>
            Halts, faults and resets
          </MenuItem>
        </Menu>
        {parsed.error && (
          <span className="query-error" role="status">
            <CircleAlert size={13} /> {parsed.error.split(". Query")[0]}
          </span>
        )}
        <span className="spacer" />
        {!compact && (
          <>
            <HaltOn query={c.query} parsedOk={!!parsed.query && !parsed.query.empty} onArm={onHaltOn} />
            <IconButton label="Plots" pressed={c.plotOpen} onClick={() => c.set({ plotOpen: !c.plotOpen })}>
              <LineChart size={15} />
            </IconButton>
            <Segmented
              label="Time column"
              value={c.timeMode}
              onChange={(timeMode) => c.set({ timeMode })}
              options={[
                { value: "clock", label: "Clock", title: "Local time each line arrived" },
                { value: "relative", label: "+s", title: "Seconds since the first line" },
                { value: "delta", label: "Δ", title: "Time since the line above" },
              ]}
            />
            <IconButton label="Wrap long lines" pressed={c.wrap} onClick={() => c.set({ wrap: !c.wrap })}>
              <WrapText size={15} />
            </IconButton>
          </>
        )}
        <IconButton
          label={c.paused ? "Resume reading" : "Pause reading"}
          pressed={c.paused}
          onClick={() => c.set({ paused: !c.paused })}
        >
          {c.paused ? <Play size={15} /> : <Pause size={15} />}
        </IconButton>
        <IconButton label="Clear the console" shortcut="Ctrl+K" onClick={() => buffer.clear()}>
          <Eraser size={15} />
        </IconButton>
        {!compact && (
          <Menu label="Export" className="icon-btn" trigger={<Download size={15} />}>
            <MenuLabel>Lines shown ({visible.length.toLocaleString()})</MenuLabel>
            <MenuItem onSelect={() => exportLines(visible, "log", upChannels)}>Save as text (.log)</MenuItem>
            <MenuItem onSelect={() => exportLines(visible, "jsonl", upChannels)}>Save as JSON Lines (.jsonl)</MenuItem>
            <MenuItem onSelect={() => void copyLines(visible)}>Copy to clipboard</MenuItem>
            {canSaveHandles() && <MenuSeparator />}
            {canSaveHandles() && <LogMenuItem />}
          </Menu>
        )}
      </div>
      <ChannelBar
        channels={channelsSeen}
        names={upChannels}
        details={upList}
        selected={c.channels}
        onToggle={toggleChannel}
        version={version}
      />
      <Armed />
      <Logging />
      <div className="console-main">
        {c.plotOpen ? (
          <Split direction="col" storageKey="console-plots" initial={[0.62, 0.38]} min={120}>
            {main}
            <PlotPanel onPick={pick} />
          </Split>
        ) : (
          main
        )}
      </div>
      {!compact && <SendBar downChannels={downChannels} disabled={!rtt.available} />}
    </section>
  );
}

function ChannelBar({
  channels,
  names,
  details,
  selected,
  onToggle,
  version,
}: {
  channels: number[];
  names: string[];
  details?: RttChannel[];
  selected: number[];
  onToggle: (ch: number, additive: boolean) => void;
  version: number;
}) {
  const total = [...buffer.byChannel.values()].reduce((a, b) => a + b, 0);
  const [rate, setRate] = useState(0);
  useEffect(() => {
    const t = setInterval(() => setRate(buffer.rate()), 500);
    return () => clearInterval(t);
  }, []);
  return (
    <div className="channelbar" role="toolbar" aria-label="Channels" data-version={version}>
      <button type="button" className="chtab" aria-pressed={selected.length === 0} onClick={() => onToggle(-1, false)}>
        All <span className="n">{total.toLocaleString()}</span>
      </button>
      {channels.map((ch) => (
        <button
          key={ch}
          type="button"
          className="chtab"
          aria-pressed={selected.includes(ch)}
          title={[channelDetail(details?.find((d) => d.index === ch)), "Click to show only this channel; Ctrl+click to add it"]
            .filter(Boolean)
            .join("\n")}
          onClick={(e) => onToggle(ch, e.ctrlKey || e.metaKey)}
        >
          <span className="chdot" style={{ "--ch": channelColor(ch) } as React.CSSProperties} />
          <span className="mono">{ch}</span>
          {names[ch] && <span className="chname">{names[ch]}</span>}
          <span className="n">{(buffer.byChannel.get(ch) ?? 0).toLocaleString()}</span>
        </button>
      ))}
      <span className="spacer" />
      <Insights />
      <span className="rate mono" title="Lines per second, last two seconds">
        {rate > 0 ? `${rate >= 100 ? Math.round(rate) : rate.toFixed(1)} lines/s` : "idle"}
      </span>
    </div>
  );
}

/**
 * The latest non-empty list for `key`, so channel names stay put while RTT attaches again
 * after a reset or a reflash, when the server briefly reports no channels.
 */
function useLastNonEmpty<T>(list: T[] | undefined, key: unknown): T[] | undefined {
  const last = useRef<{ key: unknown; list?: T[] }>({ key });
  if (last.current.key !== key) last.current = { key };
  if (list?.length) last.current.list = list;
  return list?.length ? list : last.current.list;
}

/** A channel's format and buffer, such as "text · 1024-byte buffer · full 3 times". */
function channelDetail(ch?: RttChannel): string {
  if (!ch) return "";
  const parts = [ch.format, `${ch.size.toLocaleString()}-byte buffer`];
  if (ch.full > 0) parts.push(`full ${plural(ch.full, "time")}`);
  return parts.filter(Boolean).join(" · ");
}

/** Notable changes from rtt.summary, such as "ERR lines went from 0 to 40/s". */
function Insights() {
  const session = useApp((s) => s.session);
  const [changes, setChanges] = useState<string[]>([]);
  useEffect(() => {
    if (!session) return;
    let stop = false;
    const tick = async () => {
      try {
        const r = await api("rtt.summary", { since: "-60s" }, { quiet: true });
        if (stop) return;
        setChanges(r.changes ?? []);
      } catch {
        // No RTT yet; try again on the next tick.
      }
    };
    void tick();
    const t = setInterval(tick, 5000);
    return () => {
      stop = true;
      clearInterval(t);
    };
  }, [session]);
  if (!changes.length) return null;
  const latest = changes[changes.length - 1];
  return (
    <Menu
      label="What changed in the last minute"
      className="insight"
      trigger={
        <>
          <Sparkles size={13} />
          <span className="insight-text">{latest}</span>
          {changes.length > 1 && <span className="n">+{changes.length - 1}</span>}
        </>
      }
    >
      <MenuLabel>Last minute, from the server's summary</MenuLabel>
      {changes
        .slice()
        .reverse()
        .map((ch, i) => (
          <MenuItem key={i} onSelect={() => {}}>
            {ch}
          </MenuItem>
        ))}
    </Menu>
  );
}

let haltController: AbortController | undefined;

async function armHalt(cond: Omit<RttCondition, "halt">, label?: string) {
  haltController?.abort();
  const ctrl = new AbortController();
  haltController = ctrl;
  const text =
    label ?? (cond.level ? `a line at ${cond.level} or above` : cond.regex ? `a line matching /${cond.regex}/` : `a line containing "${cond.match}"`);
  useConsole.setState({ armed: text });
  const toast = useApp.getState().toast;
  try {
    while (!ctrl.signal.aborted) {
      // Aborting cancels the wait on the server too, which then never halts the core.
      const r = await api(
        "core.run_until",
        { until: [{ rtt: { ...cond, halt: true } }], timeout_ms: 30_000, on_timeout: "keep_running" },
        { signal: ctrl.signal, timeoutMs: 40_000 },
      );
      if (r.stopped_by === "timeout") continue;
      toast({ tone: r.stopped_by === "rtt" ? "success" : "info", title: r.summary });
      if (r.rtt_match) void revealWhenArrived(r.rtt_match.seq);
      break;
    }
  } catch (e) {
    if (!(e instanceof RpcError && e.kind === "aborted")) console.warn(e);
  } finally {
    if (haltController === ctrl) {
      haltController = undefined;
      useConsole.setState({ armed: undefined });
    }
  }
}

/**
 * Selects and scrolls to the console row with sequence number `seq`. The server can answer
 * run_until before the console's own read brings that line in, so this waits up to two
 * seconds for it.
 */
async function revealWhenArrived(seq: number) {
  for (let tries = 0; tries < 20; tries++) {
    // Newest rows are at the end, and the match is among the newest.
    for (let i = buffer.rows.length - 1; i >= 0; i--) {
      if (buffer.rows[i].seq === seq) {
        revealRow(buffer.base + i);
        return;
      }
    }
    await sleep(100);
  }
}

function disarm() {
  haltController?.abort();
}

function HaltOn({
  query,
  parsedOk,
  onArm,
}: {
  query: string;
  parsedOk: boolean;
  onArm: (c: Omit<RttCondition, "halt">, label?: string) => void;
}) {
  const plain = /^[^:/"<>=]+$/.test(query.trim()) ? query.trim() : undefined;
  return (
    <Menu label="Halt the core when a line arrives" className="btn small" trigger={<><OctagonPause size={13} /> Halt on</>}>
      <MenuLabel>Halt the core when RTT logs</MenuLabel>
      <MenuItem onSelect={() => onArm({ level: "error" }, "the first error")}>The first error</MenuItem>
      <MenuItem onSelect={() => onArm({ level: "warn" }, "the first warning or error")}>The first warning or error</MenuItem>
      <MenuItem onSelect={() => onArm({ regex: "(?i)\\b(hard ?fault|panic|assert)" }, "a fault, panic or assert")}>
        A fault, panic or assert
      </MenuItem>
      <MenuSeparator />
      <MenuItem disabled={!plain || !parsedOk} onSelect={() => plain && onArm({ match: plain }, `a line containing "${plain}"`)}>
        A line containing the search text
      </MenuItem>
    </Menu>
  );
}

function LogMenuItem() {
  const name = useLogFile((s) => s.name);
  return name ? (
    <MenuItem onSelect={() => void stopLogging()}>Stop logging to {name}</MenuItem>
  ) : (
    <MenuItem onSelect={() => void startLogging().catch((e: unknown) => useApp.getState().toast({ tone: "error", title: String(e) }))}>
      Log new lines to a file…
    </MenuItem>
  );
}

/** Says where new lines are being logged, with a way to stop. */
function Logging() {
  const { name, lines } = useLogFile();
  if (!name) return null;
  return (
    <div className="logging" role="status">
      <FileText size={14} />
      <span>
        Logging every new line to <b>{name}</b> · {plural(lines, "line")}
      </span>
      <span className="spacer" />
      <button type="button" className="btn small" onClick={() => void stopLogging()}>
        Stop
      </button>
    </div>
  );
}

function Armed() {
  const armed = useConsole((s) => s.armed);
  if (!armed) return null;
  return (
    <div className="armed" role="status">
      <OctagonPause size={14} />
      <span>
        Running until RTT logs <b>{armed}</b>, then halting.
      </span>
      <span className="spacer" />
      <button type="button" className="btn small" onClick={disarm}>
        Cancel
      </button>
    </div>
  );
}

function ConsoleEmpty({
  filtered,
  available,
  error,
}: {
  filtered: boolean;
  available: boolean;
  error?: { message: string; hint?: string };
}) {
  if (filtered) return <Empty title="No lines match" icon={<Filter size={26} />}>Change the search, the channel or the level.</Empty>;
  if (error && !available)
    return (
      <Empty title="RTT is not running" icon={<CircleAlert size={26} />}>
        {error.message} {error.hint}
      </Empty>
    );
  return (
    <Empty title="Waiting for RTT output" icon={<span className="pulse" />}>
      Lines appear here as the target logs them, on every up channel at once.
    </Empty>
  );
}

function NoSession() {
  const setView = useApp((s) => s.setView);
  const probesLoaded = useApp((s) => s.probesLoaded);
  const conn = useApp((s) => s.conn);
  return (
    <Empty
      title={conn !== "open" ? "Connecting to the debug server…" : "No target attached"}
      action={
        conn === "open" && probesLoaded ? (
          <button type="button" className="btn primary" onClick={() => setView("probes")}>
            Choose a probe
          </button>
        ) : undefined
      }
    >
      {conn === "open" ? "Open a session on a probe to see its RTT output and debug it." : "The app talks to the engine over a local WebSocket."}
    </Empty>
  );
}

function lineText(abs: number, names: string[]): string | undefined {
  const r = buffer.at(abs);
  return r && formatRow(r, names);
}

function exportLines(visible: number[], format: "log" | "jsonl", names: string[]) {
  const parts: string[] = [];
  for (const abs of visible) {
    if (format === "log") {
      const t = lineText(abs, names);
      if (t !== undefined) parts.push(t);
    } else {
      const r = buffer.at(abs);
      if (r) parts.push(JSON.stringify(r.event ? { kind: "event", event: r.event } : r));
    }
  }
  const blob = new Blob([parts.join("\n") + "\n"], { type: format === "log" ? "text/plain" : "application/x-ndjson" });
  const a = document.createElement("a");
  a.href = URL.createObjectURL(blob);
  a.download = `rtt-${new Date().toISOString().replace(/[:.]/g, "-")}.${format}`;
  a.click();
  setTimeout(() => URL.revokeObjectURL(a.href), 1000);
}

async function copyLines(visible: number[]) {
  const names = channelNames(useApp.getState().status?.rtt?.up_channels);
  const text = visible
    .slice(-5000)
    .map((abs) => lineText(abs, names))
    .filter(Boolean)
    .join("\n");
  await navigator.clipboard.writeText(text);
  useApp.getState().toast({
    tone: "success",
    title: visible.length > 5000 ? "Copied the last 5,000 lines" : `Copied ${plural(visible.length, "line")}`,
  });
}
