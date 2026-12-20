// Details of the selected console row, with actions that build on it.

import { Copy, Crosshair, Filter, OctagonPause, X } from "lucide-react";
import { clockTime, duration } from "../../lib/format";
import { escapeRe } from "../../lib/query";
import { buffer, useConsole } from "../../store/rtt";
import { useApp } from "../../store/app";
import { IconButton } from "../../ui";
import { channelColor } from "./LogList";

export function Inspector({
  abs,
  channelNames,
  onHaltOn,
}: {
  abs: number;
  channelNames: string[];
  onHaltOn: (query: { channel?: number; regex?: string; level?: string }) => void;
}) {
  const row = buffer.at(abs);
  const set = useConsole((s) => s.set);
  const toast = useApp((s) => s.toast);
  if (!row) return null;
  const first = buffer.originUs;
  const copy = async (text: string) => {
    await navigator.clipboard.writeText(text);
    toast({ tone: "success", title: "Copied" });
  };
  const json = JSON.stringify(row.event ?? { ...row, event: undefined }, null, 2);
  const isLine = !row.event && row.kind !== "gap" && row.kind !== "marker";
  return (
    <aside className="inspector panel" aria-label="Line details">
      <div className="panel-head">
        <h2>{row.event ? "Event" : row.kind === "gap" ? "Gap" : "Line"}</h2>
        {!row.event && <span className="count">#{row.seq}</span>}
        <span className="spacer" />
        <IconButton label="Copy text" small onClick={() => copy(row.text)}>
          <Copy size={14} />
        </IconButton>
        <IconButton label="Close" small onClick={() => set({ selected: undefined })}>
          <X size={14} />
        </IconButton>
      </div>
      <div className="panel-body inspector-body">
        <pre className="inspector-text">{row.text || <span className="faint">(empty)</span>}</pre>
        <dl className="kv">
          <dt>Host time</dt>
          <dd className="mono">
            {clockTime(row.host_time_us)} <span className="faint">({duration(row.host_time_us - first)} in)</span>
          </dd>
          {row.target_time && (
            <>
              <dt>Target time</dt>
              <dd className="mono">{row.target_time}</dd>
            </>
          )}
          {row.channel >= 0 && (
            <>
              <dt>Channel</dt>
              <dd>
                <span className="chdot" style={{ "--ch": channelColor(row.channel), display: "inline-block", marginRight: 6 } as React.CSSProperties} />
                {row.channel}
                {channelNames[row.channel] ? ` · ${channelNames[row.channel]}` : ""}
                {row.terminal ? ` · terminal ${row.terminal}` : ""}
              </dd>
            </>
          )}
          {row.level && (
            <>
              <dt>Level</dt>
              <dd>{row.level}</dd>
            </>
          )}
          {row.module && (
            <>
              <dt>Module</dt>
              <dd className="mono">{row.module}</dd>
            </>
          )}
          <dt>Kind</dt>
          <dd>{row.event ? `event · ${row.event.kind}` : row.kind}</dd>
          {!row.event && (
            <>
              <dt>Sequence</dt>
              <dd className="mono">
                {row.seq} <span className="faint">(channel {row.channel_seq})</span>
              </dd>
            </>
          )}
        </dl>
        <div className="inspector-actions">
          {row.module && (
            <button type="button" className="btn small" onClick={() => set({ query: `module:${row.module}`, onlyMatching: true })}>
              <Filter size={13} /> Only {row.module}
            </button>
          )}
          {!row.event && (
            <button type="button" className="btn small" onClick={() => set({ query: `around:seq=${row.seq},2s` })}>
              <Crosshair size={13} /> Lines within 2 s
            </button>
          )}
          {isLine && (
            <button
              type="button"
              className="btn small"
              onClick={() => onHaltOn({ channel: row.channel, regex: escapeRe(row.text.slice(0, 60)) })}
            >
              <OctagonPause size={13} /> Halt when this appears
            </button>
          )}
        </div>
        <details className="raw">
          <summary>Raw record</summary>
          <pre className="mono">{json}</pre>
        </details>
      </div>
    </aside>
  );
}
