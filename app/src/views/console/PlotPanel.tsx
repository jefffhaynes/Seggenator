// Plots of numbers pulled from log lines (name=value), on the log's own time axis.
//
// Each series gets its own small chart with its own y-scale, stacked on one shared time
// axis with a synced crosshair: series such as rpm and temp have different units, and two
// y-scales on one chart mislead. Clicking a chart selects the log line nearest that time.

import { LineChart, Plus, X } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import uPlot from "uplot";
import "uplot/dist/uPlot.min.css";
import { clockTime } from "../../lib/format";
import { buffer, useBufferVersion, useConsole } from "../../store/rtt";
import { useTheme } from "../../theme";
import { Empty, IconButton, Menu, MenuItem, MenuLabel, Segmented } from "../../ui";

type Window = "30" | "120" | "600" | "all";

/** The shortest time between two redraws of a chart, in milliseconds (20 per second). */
const CHART_FRAME_MS = 50;

/** Resolves a CSS colour (custom properties and light-dark() included) to rgb(). */
function resolve(color: string, host: HTMLElement): string {
  const probe = document.createElement("span");
  probe.style.color = color;
  probe.style.display = "none";
  host.appendChild(probe);
  const out = getComputedStyle(probe).color;
  probe.remove();
  return out;
}

/** Palette slots by series name. A series keeps its slot while plotted, so removing one
 * series never repaints the others; a new series takes the lowest free slot. */
const slots = new Map<string, number>();

function slotOf(name: string, plotted: string[]) {
  const taken = new Set<number>();
  for (const p of plotted) {
    if (p === name) break;
    const s = slots.get(p);
    if (s !== undefined) taken.add(s);
  }
  let slot = slots.get(name);
  if (slot === undefined || taken.has(slot)) {
    slot = 0;
    while (taken.has(slot) && slot < 7) slot++;
    slots.set(name, slot);
  }
  return slot;
}

/** Whether a series only ever goes up, like a timestamp or a counter: poor to plot. */
function onlyRises(name: string) {
  const tail = buffer.series.series.get(name)?.v.slice(-20) ?? [];
  return tail.length > 2 && tail.every((v, i) => i === 0 || v > tail[i - 1]);
}

/** Series picked once, the first time the panel has some, so it never opens empty. */
let suggested = false;

export function PlotPanel({ onPick }: { onPick: (abs: number) => void }) {
  const version = useBufferVersion();
  const { plotted, set, follow } = useConsole();
  const [win, setWin] = useState<Window>("120");
  const names = useMemo(() => buffer.series.names(), [version]);
  const available = names.filter((n) => !plotted.includes(n.name));

  useEffect(() => {
    if (suggested || plotted.length || names.length === 0) return;
    suggested = true;
    const picks = names.filter((n) => n.count >= 3 && !onlyRises(n.name)).slice(0, 3);
    if (picks.length) set({ plotted: picks.map((n) => n.name) });
  }, [names, plotted.length, set]);

  const remove = (name: string) => set({ plotted: plotted.filter((p) => p !== name) });
  const add = (name: string) => set({ plotted: [...plotted, name], plotOpen: true });

  return (
    <section className="plots panel" aria-label="Plots">
      <div className="panel-head">
        <LineChart size={14} className="faint" />
        <h2>Plots</h2>
        <span className="count">{names.length ? `${names.length} values found in the log` : ""}</span>
        <span className="spacer" />
        <Segmented
          label="Time window"
          value={win}
          onChange={setWin}
          options={[
            { value: "30", label: "30 s" },
            { value: "120", label: "2 min" },
            { value: "600", label: "10 min" },
            { value: "all", label: "All" },
          ]}
        />
        <Menu
          label="Add a series"
          className="btn small"
          trigger={
            <>
              <Plus size={13} /> Series
            </>
          }
        >
          <MenuLabel>name=value pairs in the log</MenuLabel>
          {available.length === 0 && (
            <MenuItem onSelect={() => {}} disabled>
              {names.length ? "Every series is plotted" : "No name=value pairs yet"}
            </MenuItem>
          )}
          {available.slice(0, 40).map((n) => (
            <MenuItem key={n.name} onSelect={() => add(n.name)} hint={`${n.count.toLocaleString()} pts`}>
              <span className="mono">{n.name}</span>
            </MenuItem>
          ))}
        </Menu>
        <IconButton label="Close plots" small onClick={() => set({ plotOpen: false })}>
          <X size={14} />
        </IconButton>
      </div>
      <div className="panel-body plots-body">
        {plotted.length === 0 ? (
          <Empty title="Plot values from the log" icon={<LineChart size={28} />}>
            Lines such as <code>rpm=1200 temp=41.5</code> become series. Pick one from <b>Series</b>
            {names.length ? `: ${names.slice(0, 4).map((n) => n.name).join(", ")}${names.length > 4 ? "…" : ""}.` : "."}
          </Empty>
        ) : (
          plotted.map((name) => (
            <SeriesChart
              key={name}
              name={name}
              slot={slotOf(name, plotted)}
              version={version}
              windowS={win === "all" ? undefined : Number(win)}
              follow={follow}
              onRemove={() => remove(name)}
              onPick={onPick}
            />
          ))
        )}
      </div>
    </section>
  );
}

function SeriesChart({
  name,
  slot,
  version,
  windowS,
  follow,
  onRemove,
  onPick,
}: {
  name: string;
  slot: number;
  version: number;
  windowS?: number;
  follow: boolean;
  onRemove: () => void;
  onPick: (abs: number) => void;
}) {
  const host = useRef<HTMLDivElement>(null);
  const plot = useRef<uPlot | null>(null);
  const theme = useTheme((s) => s.resolved);
  const [readout, setReadout] = useState<{ t: number; v: number } | null>(null);
  const points = buffer.series.series.get(name);
  const count = points?.v.length ?? 0;
  const last = count ? points!.v[count - 1] : undefined;

  // Build the chart, again whenever the colour scheme changes.
  useEffect(() => {
    const el = host.current;
    if (!el) return;
    const color = resolve(`var(--ch${slot})`, el);
    const ink = resolve("var(--muted)", el);
    const grid = resolve("var(--grid)", el);
    const axis = resolve("var(--axis)", el);
    const font = `11px ${getComputedStyle(el).fontFamily}`;
    const opts: uPlot.Options = {
      width: el.clientWidth || 600,
      height: 120,
      padding: [8, 12, 0, 0],
      legend: { show: false },
      cursor: {
        sync: { key: "rtt-plots" },
        drag: { x: false, y: false },
        points: { size: 8, stroke: color, fill: resolve("var(--panel)", el), width: 2 },
      },
      scales: { x: { time: true } },
      series: [{}, { stroke: color, width: 2, points: { show: false }, spanGaps: true }],
      axes: [
        {
          stroke: ink,
          font,
          grid: { stroke: grid, width: 1 },
          ticks: { stroke: axis, width: 1, size: 4 },
          values: (_u, ticks) => ticks.map((t) => clockTime(t * 1e6).slice(0, 8)),
        },
        {
          stroke: ink,
          font,
          size: 56,
          grid: { stroke: grid, width: 1 },
          ticks: { show: false },
        },
      ],
      hooks: {
        setCursor: [
          (u) => {
            const i = u.cursor.idx;
            if (i === null || i === undefined) setReadout(null);
            else setReadout({ t: u.data[0][i] as number, v: u.data[1][i] as number });
          },
        ],
      },
    };
    const u = new uPlot(opts, [[], []], el);
    plot.current = u;
    const click = () => {
      const left = u.cursor.left;
      if (left === undefined || left < 0) return;
      const t = u.posToVal(left, "x");
      const abs = nearestRow(t * 1e6);
      if (abs !== undefined) onPick(abs);
    };
    u.over.addEventListener("click", click);
    const ro = new ResizeObserver(() => u.setSize({ width: el.clientWidth, height: 120 }));
    ro.observe(el);
    return () => {
      ro.disconnect();
      u.destroy();
      plot.current = null;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [slot, theme]);

  // Feed it data, at most once per CHART_FRAME_MS: a fast stream changes the buffer on every
  // animation frame, and redrawing tens of thousands of points that often starves the log.
  const lastDraw = useRef(0);
  useEffect(() => {
    const draw = () => {
      const u = plot.current;
      if (!u) return;
      lastDraw.current = performance.now();
      const s = buffer.series.series.get(name);
      const xs = s?.t ?? [];
      u.setData([xs, s?.v ?? []], false);
      const end = follow || !xs.length ? Math.max(Date.now() / 1000, xs[xs.length - 1] ?? 0) : xs[xs.length - 1];
      // Every chart starts at the console's first line, so stacked charts share one time
      // axis and a short log is not squeezed into the right edge of a long window.
      const origin = buffer.originUs ? buffer.originUs / 1e6 : (xs[0] ?? end - 60);
      const start = windowS ? Math.max(end - windowS, origin) : origin;
      u.setScale("x", { min: start, max: end });
    };
    const wait = CHART_FRAME_MS - (performance.now() - lastDraw.current);
    if (wait <= 0) {
      draw();
      return;
    }
    // A later change cancels this and schedules its own draw for the same moment, so the
    // chart still shows the newest data once the stream pauses.
    const timer = setTimeout(draw, wait);
    return () => clearTimeout(timer);
  }, [version, name, windowS, follow, theme]);

  return (
    <div className="series" style={{ "--ch": `var(--ch${slot})` } as React.CSSProperties}>
      <div className="series-head">
        <svg width="14" height="6" aria-hidden="true">
          <line x1="0" y1="3" x2="14" y2="3" stroke="var(--ch)" strokeWidth="2" strokeLinecap="round" />
        </svg>
        <span className="mono series-name">{name}</span>
        <span className="series-value mono">
          {readout ? (
            <>
              {fmt(readout.v)} <span className="faint">at {clockTime(readout.t * 1e6)}</span>
            </>
          ) : last !== undefined ? (
            <>
              {fmt(last)} <span className="faint">latest · {count.toLocaleString()} points</span>
            </>
          ) : (
            <span className="faint">no points in view</span>
          )}
        </span>
        <span className="spacer" />
        <IconButton label={`Remove ${name}`} small onClick={onRemove}>
          <X size={13} />
        </IconButton>
      </div>
      <div ref={host} className="series-plot" />
    </div>
  );
}

function fmt(v: number) {
  return Math.abs(v) >= 1e6 || (Math.abs(v) < 1e-3 && v !== 0) ? v.toExponential(3) : Number(v.toPrecision(6)).toString();
}

/** The absolute index of the row nearest a host time. Rows arrive in time order. */
function nearestRow(us: number): number | undefined {
  const rows = buffer.rows;
  if (!rows.length) return undefined;
  let lo = 0;
  let hi = rows.length - 1;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (rows[mid].host_time_us < us) lo = mid + 1;
    else hi = mid;
  }
  const before = lo > 0 ? lo - 1 : lo;
  const best = Math.abs(rows[before].host_time_us - us) < Math.abs(rows[lo].host_time_us - us) ? before : lo;
  return buffer.base + best;
}
