// Details of the selected console row, with actions that build on it.

import { Copy, Crosshair, Filter, OctagonPause, X } from "lucide-react";
import { useState } from "react";
import { clockTime, duration } from "../../lib/format";
import { lookalikePattern } from "../../lib/message";
import { buffer, useConsole } from "../../store/rtt";
import { useApp } from "../../store/app";
import { IconButton } from "../../ui";
import { channelColor } from "./LogList";

export function Inspector({
  abs,
  channelNames,
  onHaltOn,
  onAround,
}: {
  abs: number;
  channelNames: string[];
  onHaltOn: (query: { channel?: number; regex?: string; level?: string }) => void;
  /** Searches the whole recording for lines near the line with this sequence number. */
  onAround: (seq: number) => void;
}) {
  const row = buffer.at(abs);
  const set = useConsole((s) => s.set);
  const toast = useApp((s) => s.toast);
  // The pattern being edited before arming "halt when a line like this appears", by row.
  const [halt, setHalt] = useState<{ abs: number; pattern: string }>();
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
            <button type="button" className="btn small" onClick={() => onAround(row.seq)}>
              <Crosshair size={13} /> Lines within 2 s
            </button>
          )}
          {isLine && halt?.abs !== abs && (
            <button type="button" className="btn small" onClick={() => setHalt({ abs, pattern: lookalikePattern(row) })}>
              <OctagonPause size={13} /> Halt when this appears
            </button>
          )}
        </div>
        {isLine && halt?.abs === abs && (
          <form
            className="halt-form"
            onSubmit={(e) => {
              e.preventDefault();
              if (!halt.pattern.trim()) return;
              onHaltOn({ channel: row.channel, regex: halt.pattern });
              setHalt(undefined);
            }}
          >
            <label htmlFor="halt-pattern">Halt when a line on channel {row.channel} matches</label>
            <input
              id="halt-pattern"
              className="input mono"
              value={halt.pattern}
              onChange={(e) => setHalt({ abs, pattern: e.target.value })}
              spellCheck={false}
              autoFocus
            />
            <span className="faint">A regular expression. Numbers in the line match any number.</span>
            <div className="row">
              <button type="submit" className="btn small primary" disabled={!halt.pattern.trim()}>
                <OctagonPause size={13} /> Run until it appears
              </button>
              <button type="button" className="btn small ghost" onClick={() => setHalt(undefined)}>
                Cancel
              </button>
            </div>
          </form>
        )}
        <details className="raw">
          <summary>Raw record</summary>
          <pre className="mono">{json}</pre>
        </details>
      </div>
    </aside>
  );
}
