// The virtualized list of console rows. Only the rows on screen are in the DOM, so the
// console stays smooth with hundreds of thousands of lines.

import { useVirtualizer } from "@tanstack/react-virtual";
import { ArrowDown, CircleAlert, CirclePause, Flag, RotateCcw, Unplug, Zap } from "lucide-react";
import { memo, useEffect, useLayoutEffect, useRef, type ReactNode } from "react";
import { formatTime, type TimeMode } from "../../lib/format";
import { countBelow, indexOfSorted } from "../../lib/sorted";
import type { RttLine } from "../../api/generated";
import { buffer, toRow, type Row } from "../../store/rtt";

const LEVEL_LABEL: Record<string, string> = {
  trace: "TRACE",
  debug: "DEBUG",
  info: "INFO",
  warn: "WARN",
  error: "ERROR",
};

/** Height of an unwrapped row, in pixels; console.css sets the same. */
const ROW_HEIGHT = 22;
/** Rows drawn beyond each edge of the view. */
const OVERSCAN = 20;

export function channelColor(ch: number) {
  return ch < 0 ? "var(--faint)" : `var(--ch${ch % 8})`;
}

function highlight(text: string, res: RegExp[], current: boolean): ReactNode {
  if (res.length === 0 || !text) return text;
  const ranges: Array<[number, number]> = [];
  for (const re of res) {
    re.lastIndex = 0;
    for (let m = re.exec(text); m; m = re.exec(text)) {
      if (m[0].length === 0) {
        re.lastIndex++;
        continue;
      }
      ranges.push([m.index, m.index + m[0].length]);
      if (ranges.length > 64) break;
    }
  }
  if (ranges.length === 0) return text;
  ranges.sort((a, b) => a[0] - b[0]);
  const merged: Array<[number, number]> = [];
  for (const r of ranges) {
    const last = merged[merged.length - 1];
    if (last && r[0] <= last[1]) last[1] = Math.max(last[1], r[1]);
    else merged.push([...r]);
  }
  const out: ReactNode[] = [];
  let at = 0;
  merged.forEach(([a, b], i) => {
    if (a > at) out.push(text.slice(at, a));
    out.push(
      <mark key={i} className={current ? "current" : undefined}>
        {text.slice(a, b)}
      </mark>,
    );
    at = b;
  });
  if (at < text.length) out.push(text.slice(at));
  return out;
}

function eventIcon(row: Row) {
  switch (row.event?.kind) {
    case "fault":
      return <CircleAlert size={13} />;
    case "halt":
      return <CirclePause size={13} />;
    case "reset":
      return <RotateCcw size={13} />;
    case "probe_detached":
      return <Unplug size={13} />;
    default:
      return <Zap size={13} />;
  }
}

interface RowProps {
  row: Row;
  abs: number;
  prevUs?: number;
  timeMode: TimeMode;
  originUs: number;
  selected: boolean;
  hit: boolean;
  currentHit: boolean;
  highlights: RegExp[];
  channelName?: string;
  showChannel: boolean;
}

const LogRow = memo(function LogRow(p: RowProps) {
  const { row } = p;
  const time = formatTime(p.timeMode, row.host_time_us, p.originUs, p.prevUs);
  if (row.kind === "gap" || row.kind === "marker") {
    return (
      <div className="lrow sep" data-kind={row.kind} aria-selected={p.selected} data-abs={p.abs}>
        <span className="t">{time}</span>
        <span className="sep-body">
          {row.kind === "gap" ? <Unplug size={12} /> : <Flag size={12} />}
          <span>{row.text || (row.kind === "gap" ? "Gap in the recording" : "Marker")}</span>
        </span>
      </div>
    );
  }
  if (row.event) {
    return (
      <div className="lrow ev" data-event={row.event.kind} aria-selected={p.selected} data-abs={p.abs}>
        <span className="t">{time}</span>
        <span className="ev-body">
          {eventIcon(row)}
          <span className="ev-kind">{row.event.kind.replace("_", " ")}</span>
          <span className="msg">{highlight(row.text, p.highlights, p.currentHit)}</span>
        </span>
      </div>
    );
  }
  const level = row.level?.toLowerCase();
  return (
    <div
      className="lrow"
      data-level={level}
      data-kind={row.kind === "sent" ? "sent" : undefined}
      data-hit={p.hit || undefined}
      data-current={p.currentHit || undefined}
      aria-selected={p.selected}
      data-abs={p.abs}
    >
      <span className="t">{time}</span>
      {p.showChannel &&
        (row.channel >= 0 ? (
          <span className="ch" style={{ "--ch": channelColor(row.channel) } as React.CSSProperties} title={p.channelName}>
            {row.channel}
            {row.terminal ? `·${row.terminal}` : ""}
          </span>
        ) : (
          <span className="ch none" aria-hidden="true" />
        ))}
      <span className="lvl">{row.kind === "sent" ? "SENT" : level ? (LEVEL_LABEL[level] ?? level.toUpperCase()) : ""}</span>
      {row.module ? <span className="mod">{row.module}</span> : null}
      <span className="msg">{highlight(row.message ?? row.text, p.highlights, p.currentHit)}</span>
    </div>
  );
});

export function LogList({
  visible,
  hits,
  hitIndex,
  version,
  timeMode,
  wrap,
  follow,
  onFollowChange,
  selected,
  onSelect,
  highlights,
  channelNames,
  showChannel,
  reveal,
  empty,
}: {
  visible: number[];
  hits: number[];
  hitIndex: number;
  version: number;
  timeMode: TimeMode;
  wrap: boolean;
  follow: boolean;
  onFollowChange: (f: boolean) => void;
  selected?: number;
  onSelect: (abs: number | undefined) => void;
  highlights: RegExp[];
  channelNames: string[];
  showChannel: boolean;
  /** A row to scroll to and keep in view, such as one picked on a plot. */
  reveal?: { abs: number; n: number };
  /** What to show when no rows are visible. */
  empty?: ReactNode;
}) {
  const scrollRef = useRef<HTMLDivElement>(null);
  const programmatic = useRef(false);
  const currentHitPos = hits[hitIndex];

  const v = useVirtualizer({
    count: visible.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => ROW_HEIGHT,
    overscan: OVERSCAN,
    measureElement: wrap ? (el) => el.getBoundingClientRect().height : undefined,
  });

  useEffect(() => {
    v.measure();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [wrap]);

  // Keep the newest line in view while following. With rows of one height, this sets the
  // scroll position itself, before the browser paints, because the virtualizer learns of a
  // scroll only from the scroll event a frame later: on a stream that adds more rows per
  // frame than fit on screen, its idea of what is in view would always be stale and the
  // list would show nothing. While following, the rows drawn are then the last ones (see
  // `tail` below). Wrapped rows have measured heights, which the virtualizer corrects the
  // scroll position for as it measures them, so it does the scrolling itself.
  useLayoutEffect(() => {
    const el = scrollRef.current;
    if (!follow || visible.length === 0 || !el) return;
    programmatic.current = true;
    if (wrap) v.scrollToIndex(visible.length - 1, { align: "end" });
    else el.scrollTop = el.scrollHeight;
    requestAnimationFrame(() => (programmatic.current = false));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [follow, visible.length, version, wrap]);

  // When the buffer drops its oldest rows to stay within its limit, the rows above the view
  // go and everything below moves up; move the scroll position up as much, so a person
  // reading back keeps their place.
  const shown = useRef({ base: buffer.base, visible });
  useLayoutEffect(() => {
    const before = shown.current;
    shown.current = { base: buffer.base, visible };
    const el = scrollRef.current;
    if (!el || follow || buffer.base === before.base) return;
    const removed = countBelow(before.visible, buffer.base);
    if (removed > 0) {
      programmatic.current = true;
      el.scrollTop = Math.max(0, el.scrollTop - removed * ROW_HEIGHT);
      requestAnimationFrame(() => (programmatic.current = false));
    }
  }, [visible, follow]);

  // Bring the current search hit into view.
  useEffect(() => {
    if (currentHitPos === undefined) return;
    onFollowChange(false);
    v.scrollToIndex(currentHitPos, { align: "center" });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [currentHitPos, hitIndex]);

  useEffect(() => {
    if (!reveal) return;
    const pos = indexOfSorted(visible, reveal.abs);
    if (pos >= 0) v.scrollToIndex(pos, { align: "center" });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [reveal?.n]);

  const onScroll = () => {
    const el = scrollRef.current;
    if (!el || programmatic.current) return;
    const atBottom = el.scrollHeight - el.scrollTop - el.clientHeight < 24;
    if (atBottom !== follow) onFollowChange(atBottom);
  };

  // While lines arrive on every frame, the list scrolls itself on every frame too, so a
  // person's scroll cannot be told apart from the list's own by the scroll position. Moving
  // up with the wheel, or grabbing the scroll bar, says they want to look back.
  const onWheel = (e: React.WheelEvent) => {
    if (follow && e.deltaY < 0) onFollowChange(false);
  };
  const onPointerDown = (e: React.PointerEvent) => {
    const el = scrollRef.current;
    if (follow && el && e.nativeEvent.offsetX >= el.clientWidth) onFollowChange(false);
  };

  const selectedPos = selected === undefined ? -1 : indexOfSorted(visible, selected);

  const onKeyDown = (e: React.KeyboardEvent) => {
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      const from = selectedPos < 0 ? (e.key === "ArrowDown" ? -1 : visible.length) : selectedPos;
      const to = Math.min(Math.max(from + (e.key === "ArrowDown" ? 1 : -1), 0), visible.length - 1);
      onSelect(visible[to]);
      onFollowChange(false);
      v.scrollToIndex(to, { align: "auto" });
    } else if (e.key === "Escape") {
      onSelect(undefined);
    } else if (e.key === "End") {
      e.preventDefault();
      onFollowChange(true);
    } else if (e.key === "Home") {
      e.preventDefault();
      onFollowChange(false);
      v.scrollToIndex(0);
    } else if (e.key === "PageUp") {
      onFollowChange(false);
    }
  };

  // While following unwrapped rows, draw the last ones: the scroll position is at the end
  // (set above), whatever offset the virtualizer last heard of.
  const drawTail = follow && !wrap && visible.length > 0;
  const tail = drawTail ? Math.ceil((scrollRef.current?.clientHeight ?? 1200) / ROW_HEIGHT) + OVERSCAN : 0;
  // getTotalSize builds the virtualizer's measurements for the current row count, which
  // measurementsCache then holds.
  const totalSize = v.getTotalSize();
  const items = drawTail ? v.measurementsCache.slice(-tail) : v.getVirtualItems();
  if (visible.length === 0 && empty) return <div className="loglist-wrap">{empty}</div>;
  return (
    <div className="loglist-wrap">
      <div
        ref={scrollRef}
        className={`loglist${wrap ? " wrap" : ""}${showChannel ? "" : " no-ch"}`}
        onScroll={onScroll}
        onWheel={onWheel}
        onPointerDown={onPointerDown}
        tabIndex={0}
        role="log"
        aria-label="RTT output"
        onKeyDown={onKeyDown}
        onClick={(e) => {
          const rowEl = (e.target as HTMLElement).closest<HTMLElement>("[data-abs]");
          if (!rowEl) return;
          const abs = Number(rowEl.dataset.abs);
          onSelect(abs === selected ? undefined : abs);
        }}
      >
        <div style={{ height: totalSize, position: "relative" }}>
          {items.map((item) => {
            const abs = visible[item.index];
            const row = buffer.at(abs);
            if (!row) return null;
            const prev = timeMode === "delta" && item.index > 0 ? buffer.at(visible[item.index - 1]) : undefined;
            return (
              <div
                key={abs}
                data-index={item.index}
                ref={wrap ? v.measureElement : undefined}
                style={{
                  position: "absolute",
                  top: 0,
                  left: 0,
                  right: 0,
                  transform: `translateY(${item.start}px)`,
                  height: wrap ? undefined : ROW_HEIGHT,
                }}
              >
                <LogRow
                  row={row}
                  abs={abs}
                  prevUs={prev?.host_time_us}
                  timeMode={timeMode}
                  originUs={buffer.originUs}
                  selected={abs === selected}
                  hit={indexOfSorted(hits, item.index) >= 0}
                  currentHit={item.index === currentHitPos}
                  highlights={highlights}
                  channelName={channelNames[row.channel]}
                  showChannel={showChannel}
                />
              </div>
            );
          })}
        </div>
      </div>
      {!follow && visible.length > 0 && (
        <button type="button" className="jump" onClick={() => onFollowChange(true)}>
          <ArrowDown size={14} /> Latest
        </button>
      )}
    </div>
  );
}

/** One row of server search results; not virtualized, as results are capped at 500. */
export function ResultRow({
  line,
  highlights,
  timeMode,
  onClick,
}: {
  line: RttLine;
  highlights: RegExp[];
  timeMode: TimeMode;
  onClick: () => void;
}) {
  return (
    <div onClick={onClick} className="result">
      <LogRow
        row={toRow(line)}
        abs={-1}
        timeMode={timeMode === "delta" ? "clock" : timeMode}
        originUs={buffer.originUs}
        selected={false}
        hit={false}
        currentHit={false}
        highlights={highlights}
        showChannel
      />
    </div>
  );
}
