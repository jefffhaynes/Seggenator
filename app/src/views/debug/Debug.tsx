// The debug view: call stack and breakpoints on the left; source, the fault report and the
// console in the middle; watch, registers, memory and the chip on the right.

import { CircleAlert, CircleDot, FileCode2, ShieldAlert } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import type { Frame, Location } from "../../api/generated";
import { RpcError } from "../../api/rpc";
import { hex32, location } from "../../lib/format";
import { api, rpc, useApp } from "../../store/app";
import { isFault } from "../../shell";
import { Empty, Split, Tabs } from "../../ui";
import { Console } from "../console/Console";
import { useLoad } from "./hooks";
import { Breakpoints, CallStack, ChipPanel, Memory, Registers, Watch } from "./Panels";
import "./debug.css";

type Center = "source" | "fault";
type Right = "watch" | "registers" | "memory" | "chip";

export function Debug() {
  const state = useApp((s) => s.state);
  const session = useApp((s) => s.session);
  const fault = isFault(state);
  const [frame, setFrame] = useState<Frame | undefined>();
  const [center, setCenter] = useState<Center>("source");
  const [right, setRight] = useState<Right>(() => (localStorage.getItem("dbg-right") as Right) ?? "watch");
  const haltCount = useApp((s) => s.haltCount);

  useEffect(() => setFrame(undefined), [haltCount, session]);
  useEffect(() => {
    if (fault) setCenter("fault");
  }, [fault]);

  if (!session) return <Empty title="No target attached">Open a session from Probes to debug it.</Empty>;

  const shownLocation: Location | undefined = frame?.location ?? state?.pc ?? undefined;

  return (
    <div className="debug">
      <Split storageKey="debug-cols" initial={[0.22, 0.5, 0.28]} min={220}>
        <Split direction="col" storageKey="debug-left" initial={[0.6, 0.4]} min={100}>
          <section className="panel">
            <div className="panel-head">
              <h2>Call stack</h2>
            </div>
            <div className="panel-body">
              <CallStack frame={frame?.index ?? 0} onFrame={setFrame} />
            </div>
          </section>
          <section className="panel">
            <div className="panel-head">
              <h2>Breakpoints</h2>
            </div>
            <div className="panel-body">
              <Breakpoints />
            </div>
          </section>
        </Split>
        <Split direction="col" storageKey="debug-center" initial={[0.62, 0.38]} min={120}>
          <section className="panel">
            <Tabs
              label="Code"
              value={center}
              onChange={setCenter}
              tabs={[
                { value: "source", label: <><FileCode2 size={13} /> Source</> },
                {
                  value: "fault",
                  label: (
                    <>
                      <ShieldAlert size={13} color={fault ? "var(--error)" : undefined} /> Fault report
                    </>
                  ),
                },
              ]}
            />
            <div className="panel-body">
              {center === "source" ? <Source loc={shownLocation} isPc={!frame || frame.index === 0} /> : <FaultReport />}
            </div>
          </section>
          <Console compact />
        </Split>
        <section className="panel">
          <Tabs
            label="Inspect"
            value={right}
            onChange={(v) => {
              setRight(v);
              localStorage.setItem("dbg-right", v);
            }}
            tabs={[
              { value: "watch", label: "Variables" },
              { value: "registers", label: "Registers" },
              { value: "memory", label: "Memory" },
              { value: "chip", label: "Chip" },
            ]}
          />
          <div className="panel-body">
            {right === "watch" && <Watch frame={frame?.index ?? 0} />}
            {right === "registers" && <Registers />}
            {right === "memory" && <Memory />}
            {right === "chip" && <ChipPanel />}
          </div>
        </section>
      </Split>
    </div>
  );
}

/* Source */

interface SourceLines {
  file: string;
  first: number;
  lines: string[];
}

/** Reads source lines with sym.source. */
async function readSource(file: string, from: number, to: number, signal: AbortSignal): Promise<SourceLines> {
  const session = useApp.getState().session;
  const r = await rpc.call("sym.source", { session, file, from_line: from, to_line: to }, { signal });
  return { file: r.path, first: r.from_line, lines: r.lines };
}

/** Why an address has no source line, and what to do about it. */
function NoLine() {
  const image = useApp((s) => s.status?.image);
  const setView = useApp((s) => s.setView);
  if (!image) {
    return (
      <Empty
        title="No firmware image loaded"
        action={
          <button type="button" className="btn" onClick={() => setView("flash")}>
            Flash or load symbols…
          </button>
        }
      >
        Load the firmware's ELF, built with debug information, to see source lines.
      </Empty>
    );
  }
  if (!image.debug_info) {
    return (
      <Empty title="No source line for this address">
        {image.path.split(/[\\/]/).pop()} has no debug information. Build it with -g to see source lines.
      </Empty>
    );
  }
  return (
    <Empty title="No source line for this address">
      The debug information has no line here, as in library code built without -g or code the compiler generated. Step
      out (Shift+F11) to get back to code with source.
    </Empty>
  );
}

function Source({ loc, isPc }: { loc?: Location; isPc: boolean }) {
  const methods = useApp((s) => s.methods);
  const hasSource = methods.has("sym.source");
  const file = loc?.file ?? undefined;
  const line = loc?.line ?? undefined;
  const from = line ? Math.max(1, line - 40) : 1;
  const { data, error } = useLoad(
    (signal) => (file && hasSource ? readSource(file, from, from + 120, signal) : Promise.resolve(undefined)),
    [file, from, hasSource],
  );
  const bps = useLoad((signal) => api("breakpoint.list", {}, { signal, quiet: true }), [file]);
  const bpLines = useMemo(() => {
    const set = new Map<number, string>();
    for (const b of bps.data?.breakpoints ?? []) {
      if (b.location.file && file && b.location.file.split(/[\\/]/).pop() === file.split(/[\\/]/).pop() && b.location.line) {
        set.set(b.location.line, b.breakpoint);
      }
    }
    return set;
  }, [bps.data, file]);
  const current = useRef<HTMLDivElement>(null);
  // A block body: scrollIntoView returns a promise in newer browsers, and an effect may
  // return only a cleanup function.
  useEffect(() => {
    void current.current?.scrollIntoView({ block: "center" });
  }, [data, line]);

  if (!loc) return <Empty title="The core is running">Halt it, or stop at a breakpoint, to see where it is.</Empty>;

  const toggle = async (n: number) => {
    const existing = bpLines.get(n);
    const name = file!.split(/[\\/]/).pop();
    try {
      if (existing) await api("breakpoint.clear", { breakpoint: existing });
      else await api("breakpoint.set", { location: `${name}:${n}` });
    } finally {
      bps.reload();
    }
  };

  const header = (
    <div className="src-head">
      <span className="mono">{loc.function ?? hex32(loc.address)}</span>
      <span className="faint mono">
        {file ? `${file}:${line}` : "no line information"} · {hex32(loc.address)}
      </span>
      {!isPc && <span className="badge">caller frame</span>}
    </div>
  );

  if (!file || !line) {
    return (
      <div className="src">
        {header}
        <NoLine />
      </div>
    );
  }
  if (!hasSource || error || !data) {
    return (
      <div className="src">
        {header}
        <Empty title={`${file.split(/[\\/]/).pop()}, line ${line}`} icon={<FileCode2 size={26} />}>
          {error
            ? error.message
            : hasSource
              ? "Loading…"
              : "This engine does not serve source text yet. The location above comes from the image's debug information."}
        </Empty>
      </div>
    );
  }
  return (
    <div className="src">
      {header}
      <div className="code mono" role="table" aria-label={`Source of ${data.file}`}>
        {data.lines.map((text, i) => {
          const n = data.first + i;
          const here = n === line;
          return (
            <div key={n} className="code-line" data-current={here || undefined} ref={here ? current : undefined} role="row">
              <button
                type="button"
                className="gutter-btn"
                aria-label={`${bpLines.has(n) ? "Remove" : "Set"} breakpoint at line ${n}`}
                onClick={() => void toggle(n)}
              >
                {bpLines.has(n) ? <CircleDot size={11} color="var(--error)" /> : <span className="ln">{n}</span>}
              </button>
              <span className="code-text">{text || " "}</span>
            </div>
          );
        })}
      </div>
    </div>
  );
}

/* Fault report */

function FaultReport() {
  const state = useApp((s) => s.state);
  const { data, error } = useLoad((signal) => api("fault.diagnose", {}, { signal, quiet: true }), [state?.run]);
  if (error) {
    return (
      <Empty title="Could not read the fault registers" icon={<CircleAlert size={26} />}>
        {error.message} {error instanceof RpcError ? error.hint : ""}
      </Empty>
    );
  }
  if (!data) return null;
  if (!data.faulted) {
    return (
      <Empty title="No fault" icon={<ShieldAlert size={26} />}>
        {data.summary}
      </Empty>
    );
  }
  return (
    <div className="fault">
      <div className="fault-hero">
        <ShieldAlert size={22} />
        <div>
          <h2>
            {data.exception ?? "Fault"}
            {data.escalated_from && <span className="faint"> (escalated from {data.escalated_from})</span>}
          </h2>
          <p>{data.summary}</p>
          {data.location && (
            <p className="mono faint">
              {data.location.function || data.location.file
                ? `${location(data.location)} · ${hex32(data.location.address)}`
                : hex32(data.location.address)}
            </p>
          )}
        </div>
      </div>
      {!!data.causes?.length && (
        <section>
          <h3 className="section-title">Causes</h3>
          <ul className="causes">
            {data.causes.map((c) => (
              <li key={c.code}>
                <span className="badge error mono">{c.code}</span> {c.description}
              </li>
            ))}
          </ul>
        </section>
      )}
      {data.fault_address && (
        <p>
          Faulting data address <span className="mono">{hex32(data.fault_address.address)}</span>
          {data.fault_address.points_to && <span className="faint"> · {data.fault_address.points_to}</span>}
        </p>
      )}
      <div className="fault-cols">
        {data.frame && (
          <section>
            <h3 className="section-title">Stacked registers ({data.frame.stack})</h3>
            <table className="grid compact">
              <tbody>
                {(["r0", "r1", "r2", "r3", "r12", "lr", "pc", "xpsr", "sp"] as const).map((r) => (
                  <tr key={r}>
                    <td className="mono reg-name">{r}</td>
                    <td className="mono">{hex32(data.frame![r])}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </section>
        )}
        {data.registers && (
          <section>
            <h3 className="section-title">Fault status registers</h3>
            <table className="grid compact">
              <tbody>
                {Object.entries(data.registers)
                  .filter(([, v]) => v !== null && v !== undefined)
                  .map(([k, v]) => (
                    <tr key={k}>
                      <td className="mono reg-name">{k.toUpperCase()}</td>
                      <td className="mono">{hex32(v as string)}</td>
                    </tr>
                  ))}
              </tbody>
            </table>
          </section>
        )}
      </div>
      {!!data.backtrace?.length && (
        <section>
          <h3 className="section-title">Call stack at the fault</h3>
          <ol className="frames static">
            {data.backtrace.map((f) => (
              <li key={f.index}>
                <span className="fi mono">{f.index}</span>
                <span className="fn mono">{f.location.function ?? hex32(f.location.address)}</span>
                {f.interrupted_by && <span className="badge error">← {f.interrupted_by}</span>}
                <span className="loc faint mono">{f.location.file ? `${f.location.file}:${f.location.line}` : ""}</span>
              </li>
            ))}
          </ol>
        </section>
      )}
      {!!data.rtt_tail?.lines.length && (
        <section>
          <h3 className="section-title">Last RTT lines before the fault</h3>
          <pre className="tail mono">
            {data.rtt_tail.lines.map((l) => `${l.level ? `${l.level.toUpperCase().padEnd(5)} ` : ""}${l.text}`).join("\n")}
          </pre>
        </section>
      )}
    </div>
  );
}
