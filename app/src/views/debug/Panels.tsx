// The debug view's panels: call stack, breakpoints, registers, memory, watch expressions
// and the chip. Each is a plain client of one or two API methods.

import { ChevronRight, CircleDot, Plus, RefreshCw, Trash2, X, Pause, Radio } from "lucide-react";
import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import type { Frame, Variable } from "../../api/generated";
import { RpcError } from "../../api/rpc";
import { hex32, hex8, location, parseNumber, toNumber } from "../../lib/format";
import { api, useApp } from "../../store/app";
import { Empty, IconButton } from "../../ui";
import { useChanged, useLoad } from "./hooks";

function Halt({ what }: { what: string }) {
  return (
    <Empty title={`Halt the core to read ${what}`}>
      <button type="button" className="btn small" onClick={() => void api("core.halt", {}).catch(() => {})}>
        <Pause size={13} /> Halt
      </button>
    </Empty>
  );
}

function ErrorNote({ error }: { error: RpcError }) {
  return (
    <div className="callout warn" style={{ margin: 10 }}>
      <b>{error.message}</b>
      {error.hint && <div className="faint">{error.hint}</div>}
    </div>
  );
}

function useHalted() {
  const run = useApp((s) => s.state?.run);
  return run === "halted" || run === "locked_up";
}

/* Call stack */

export function CallStack({ frame, onFrame }: { frame: number; onFrame: (f: Frame) => void }) {
  const halted = useHalted();
  const { data, error } = useLoad((signal) => api("core.backtrace", { max_frames: 32 }, { signal, quiet: true }), [], {
    whileHaltedOnly: true,
  });
  if (!halted) return <Halt what="the call stack" />;
  if (error) return <ErrorNote error={error} />;
  if (!data) return null;
  return (
    <ol className="frames">
      {data.frames.map((f) => (
        <li key={f.index}>
          <button type="button" aria-pressed={f.index === frame} onClick={() => onFrame(f)}>
            <span className="fi mono">{f.index}</span>
            <span className="fn mono">{f.location.function ?? hex32(f.location.address)}</span>
            {f.inlined && <span className="badge">inlined</span>}
            {f.interrupted_by && <span className="badge error">← {f.interrupted_by}</span>}
            <span className="loc faint mono">
              {f.location.file ? `${f.location.file.split(/[\\/]/).pop()}:${f.location.line}` : hex32(f.location.address)}
            </span>
          </button>
        </li>
      ))}
      {!data.complete && data.note && <li className="faint frames-note">{data.note}</li>}
    </ol>
  );
}

/* Breakpoints */

export function Breakpoints() {
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  const { data, reload, error } = useLoad((signal) => api("breakpoint.list", {}, { signal, quiet: true }), []);
  const add = async () => {
    if (!text.trim()) return;
    setBusy(true);
    try {
      await api("breakpoint.set", { location: text.trim() });
      setText("");
      reload();
    } catch {
      // Shown as a toast.
    } finally {
      setBusy(false);
    }
  };
  const clear = async (breakpoint?: string) => {
    try {
      await api("breakpoint.clear", breakpoint ? { breakpoint } : { all: true });
    } finally {
      reload();
    }
  };
  return (
    <div className="bp">
      <form
        className="row-form"
        onSubmit={(e) => {
          e.preventDefault();
          void add();
        }}
      >
        <input
          className="input mono"
          placeholder="main, motor.c:212 or 0x08000400"
          value={text}
          onChange={(e) => setText(e.target.value)}
          aria-label="Breakpoint location"
        />
        <button type="submit" className="btn small" disabled={busy || !text.trim()}>
          <Plus size={13} /> Add
        </button>
      </form>
      {error && <ErrorNote error={error} />}
      {data && data.breakpoints.length === 0 && <p className="faint pad">No breakpoints.</p>}
      <ul className="bplist">
        {data?.breakpoints.map((b) => (
          <li key={b.breakpoint}>
            <CircleDot size={13} color="var(--error)" />
            <span className="mono grow" title={hex32(b.location.address)}>
              {b.requested}
              <span className="faint"> · {location(b.location)}</span>
            </span>
            {b.hits > 0 && <span className="badge">{b.hits} hits</span>}
            <IconButton label="Remove breakpoint" small onClick={() => void clear(b.breakpoint)}>
              <X size={13} />
            </IconButton>
          </li>
        ))}
      </ul>
      {data && (
        <div className="bp-foot faint">
          {data.free_slots} of {data.hardware_slots} hardware comparators free
          {data.breakpoints.length > 0 && (
            <button type="button" className="btn ghost small" onClick={() => void clear()}>
              <Trash2 size={12} /> Clear all
            </button>
          )}
        </div>
      )}
    </div>
  );
}

/* Registers */

const FPU = ["fpscr", ...Array.from({ length: 32 }, (_, i) => `s${i}`)];
const SPECIAL = ["primask", "basepri", "faultmask", "control"];

export function Registers() {
  const halted = useHalted();
  const chip = useApp((s) => s.chip);
  const [extra, setExtra] = useState<"none" | "special" | "fpu">("none");
  const [radix, setRadix] = useState<"hex" | "dec">("hex");
  const hasFpu = chip?.cores?.[0]?.fpu ?? false;
  const names = extra === "fpu" ? FPU : extra === "special" ? SPECIAL : undefined;
  const { data, error, reload } = useLoad(
    (signal) => api("core.registers", names ? { names } : {}, { signal, quiet: true }),
    [extra],
    { whileHaltedOnly: true },
  );
  const entries = useMemo(() => data?.registers.map((r) => [r.name, r.value] as [string, unknown]), [data]);
  const changed = useChanged(entries);
  const [editing, setEditing] = useState<string>();

  if (!halted) return <Halt what="registers" />;
  const write = async (name: string, text: string) => {
    setEditing(undefined);
    const v = parseNumber(text);
    if (v === undefined) return;
    try {
      await api("core.write_register", { name, value: `0x${(v >>> 0).toString(16)}` });
    } finally {
      reload();
    }
  };
  return (
    <div className="regs">
      <div className="subbar">
        <div className="seg" role="group" aria-label="Register set">
          <button type="button" aria-pressed={extra === "none"} onClick={() => setExtra("none")}>
            Core
          </button>
          <button type="button" aria-pressed={extra === "special"} onClick={() => setExtra("special")}>
            System
          </button>
          {hasFpu && (
            <button type="button" aria-pressed={extra === "fpu"} onClick={() => setExtra("fpu")}>
              FPU
            </button>
          )}
        </div>
        <span className="spacer" />
        <div className="seg" role="group" aria-label="Number format">
          <button type="button" aria-pressed={radix === "hex"} onClick={() => setRadix("hex")}>
            Hex
          </button>
          <button type="button" aria-pressed={radix === "dec"} onClick={() => setRadix("dec")}>
            Dec
          </button>
        </div>
      </div>
      {error && <ErrorNote error={error} />}
      <table className="grid">
        <tbody>
          {data?.registers.map((r) => {
            const n = toNumber(r.value);
            const shown = radix === "hex" ? hex32(r.value) : String(n ?? r.value);
            return (
              <tr key={r.name} className={changed.has(r.name) ? "changed-row" : undefined}>
                <td className="mono reg-name">{r.name}</td>
                <td className={`mono${changed.has(r.name) ? " changed" : ""}`} onDoubleClick={() => setEditing(r.name)}>
                  {editing === r.name ? (
                    <input
                      className="input mono inline-edit"
                      defaultValue={hex32(r.value)}
                      autoFocus
                      onBlur={(e) => void write(r.name, e.target.value)}
                      onKeyDown={(e) => {
                        if (e.key === "Enter") (e.target as HTMLInputElement).blur();
                        if (e.key === "Escape") setEditing(undefined);
                      }}
                      aria-label={`New value for ${r.name}`}
                    />
                  ) : (
                    <span title="Double-click to edit">{shown}</span>
                  )}
                </td>
                <td className="faint mono points">{r.points_to ?? ""}</td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}

/* Memory */

const BYTES = 256;

/**
 * Bytes per hex dump row that fit a panel `width` pixels wide, for a monospace character
 * `ch` pixels wide: 16 when there is room, else 8 or 4. A row is the address (8
 * characters), the bytes (2 characters each, 0.7 apart, with a wider gap after the eighth),
 * the ASCII column (one character a byte), two 14 px gaps and the dump's 20 px padding.
 */
function bytesPerRow(width: number, ch: number): number {
  for (const n of [16, 8]) {
    const chars = 8 + n * 2 + (n - 1) * 0.7 + 0.6 + n;
    if (chars * ch + 2 * 14 + 20 <= width) return n;
  }
  return 4;
}

/** How many bytes the hex dump's rows hold, following the width of the element `ref`. */
function useBytesPerRow(ref: React.RefObject<HTMLElement | null>): number {
  const [perRow, setPerRow] = useState(16);
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const measure = () => {
      // The width of one character of the dump's font, from a probe of ten of them.
      const probe = document.createElement("span");
      probe.className = "mono";
      probe.style.cssText = "position:absolute;visibility:hidden;font-size:12px";
      probe.textContent = "0000000000";
      el.appendChild(probe);
      const ch = probe.getBoundingClientRect().width / 10;
      probe.remove();
      setPerRow(bytesPerRow(el.clientWidth, ch || 7.2));
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, [ref]);
  return perRow;
}

export function Memory() {
  const [target, setTarget] = useState(() => localStorage.getItem("dseg-mem") ?? "0x20000000");
  const [input, setInput] = useState(target);
  const [live, setLive] = useState(false);
  const running = !useHalted();
  const parsedAddr = parseNumber(target);
  const { data, error, reload } = useLoad(
    (signal) =>
      api(
        "mem.read",
        parsedAddr !== undefined ? { address: hex32(parsedAddr), length: BYTES, format: "hex" } : { symbol: target, length: BYTES, format: "hex" },
        { signal, quiet: true },
      ),
    [target],
    { everyMs: live ? 500 : undefined },
  );
  const bytes = useMemo(() => {
    const hex = (data?.data ?? "").replace(/[^0-9a-f]/gi, "");
    const out: number[] = [];
    for (let i = 0; i + 1 < hex.length; i += 2) out.push(Number.parseInt(hex.slice(i, i + 2), 16));
    return out;
  }, [data]);
  const entries = useMemo(() => bytes.map((b, i) => [String(i), b] as [string, number]), [bytes]);
  const changed = useChanged(entries);
  const base = toNumber(data?.address) ?? parsedAddr ?? 0;
  const [editing, setEditing] = useState<number>();
  const box = useRef<HTMLDivElement>(null);
  const perRow = useBytesPerRow(box);

  const go = (t: string) => {
    setTarget(t);
    setInput(t);
    localStorage.setItem("dseg-mem", t);
  };
  const page = (dir: number) => go(hex32(Math.max(0, base + dir * BYTES)));
  const write = async (offset: number, text: string) => {
    setEditing(undefined);
    const v = parseNumber(text.startsWith("0x") ? text : `0x${text}`);
    if (v === undefined || v > 255) return;
    try {
      await api("mem.write", { address: hex32(base + offset), hex: hex8(v) });
    } finally {
      reload();
    }
  };

  const rows: ReactNode[] = [];
  for (let r = 0; r < bytes.length; r += perRow) {
    const slice = bytes.slice(r, r + perRow);
    rows.push(
      <div className="hexrow" key={r}>
        <span className="addr">{hex32(base + r).slice(2)}</span>
        <span className="hexbytes" style={{ gridTemplateColumns: `repeat(${perRow}, 2ch)` }}>
          {slice.map((b, i) => {
            const off = r + i;
            return editing === off ? (
              <input
                key={i}
                className="byte-edit mono"
                defaultValue={hex8(b)}
                maxLength={2}
                autoFocus
                onBlur={(e) => void write(off, e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") (e.target as HTMLInputElement).blur();
                  if (e.key === "Escape") setEditing(undefined);
                }}
                aria-label={`Byte at ${hex32(base + off)}`}
              />
            ) : (
              <span
                key={i}
                className={`byte${changed.has(String(off)) ? " changed" : ""}${b === 0 ? " zero" : ""}`}
                onDoubleClick={() => setEditing(off)}
                title={`${hex32(base + off)} = ${b}`}
              >
                {hex8(b)}
              </span>
            );
          })}
        </span>
        <span className="ascii">{slice.map((b) => (b >= 32 && b < 127 ? String.fromCharCode(b) : "·")).join("")}</span>
      </div>,
    );
  }

  return (
    <div className="mem" ref={box}>
      <form
        className="row-form"
        onSubmit={(e) => {
          e.preventDefault();
          go(input.trim());
        }}
      >
        <input
          className="input mono"
          value={input}
          onChange={(e) => setInput(e.target.value)}
          placeholder="Address or symbol, such as 0x20000000 or g_rx_buf"
          aria-label="Address or symbol"
        />
        <button type="submit" className="btn small">
          Go
        </button>
        <IconButton label="Previous 256 bytes" small onClick={() => page(-1)}>
          <ChevronRight size={14} style={{ rotate: "180deg" }} />
        </IconButton>
        <IconButton label="Next 256 bytes" small onClick={() => page(1)}>
          <ChevronRight size={14} />
        </IconButton>
        <IconButton label={live ? "Stop live refresh" : "Refresh live (twice a second)"} small pressed={live} onClick={() => setLive(!live)}>
          <Radio size={14} />
        </IconButton>
        <IconButton label="Refresh" small onClick={reload}>
          <RefreshCw size={13} />
        </IconButton>
      </form>
      {data?.region && (
        <div className="faint pad-x">
          {data.region}
          {running && " · read while running"}
        </div>
      )}
      {error && <ErrorNote error={error} />}
      <div className="hexdump mono">{rows}</div>
    </div>
  );
}

/* Watch and locals */

function ValueTree({ value, depth = 0 }: { value: unknown; depth?: number }): ReactNode {
  if (value === null || value === undefined) return <span className="faint">null</span>;
  if (Array.isArray(value)) {
    return (
      <details open={depth < 1 && value.length <= 16} className="vtree">
        <summary className="faint">[{value.length}]</summary>
        <ul>
          {value.map((v, i) => (
            <li key={i}>
              <span className="k faint">[{i}]</span> <ValueTree value={v} depth={depth + 1} />
            </li>
          ))}
        </ul>
      </details>
    );
  }
  if (typeof value === "object") {
    const entries = Object.entries(value as Record<string, unknown>);
    return (
      <details open={depth < 1} className="vtree">
        <summary className="faint">{`{${entries.length}}`}</summary>
        <ul>
          {entries.map(([k, v]) => (
            <li key={k}>
              <span className="k">{k}</span> <ValueTree value={v} depth={depth + 1} />
            </li>
          ))}
        </ul>
      </details>
    );
  }
  if (typeof value === "number") return <span className="num">{value}</span>;
  if (typeof value === "boolean") return <span className="num">{String(value)}</span>;
  return <span className="str">{String(value)}</span>;
}

function WatchRow({ expression, frame, live, onRemove }: { expression: string; frame: number; live: boolean; onRemove: () => void }) {
  const { data, error, reload } = useLoad(
    (signal) => api("var.inspect", { expression, frame }, { signal, quiet: true }),
    [expression, frame],
    { everyMs: live ? 500 : undefined },
  );
  const [editing, setEditing] = useState(false);
  const scalar = data && (typeof data.value !== "object" || data.value === null);
  const write = async (text: string) => {
    setEditing(false);
    const n = parseNumber(text);
    try {
      await api("var.set", { expression, frame, value: n ?? text });
    } finally {
      reload();
    }
  };
  return (
    <li className="watch-row">
      <div className="watch-head">
        <span className="mono expr">{expression}</span>
        {data && <span className="faint mono type">{data.type}</span>}
        <span className="spacer" />
        <IconButton label={`Remove ${expression}`} small onClick={onRemove}>
          <X size={13} />
        </IconButton>
      </div>
      <div className="mono watch-value" onDoubleClick={() => scalar && setEditing(true)} title={scalar ? "Double-click to edit" : undefined}>
        {error ? (
          <span className="err">{error.message}</span>
        ) : editing ? (
          <input
            className="input mono inline-edit"
            defaultValue={String(data?.value ?? "")}
            autoFocus
            onBlur={(e) => void write(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") (e.target as HTMLInputElement).blur();
              if (e.key === "Escape") setEditing(false);
            }}
            aria-label={`New value for ${expression}`}
          />
        ) : data ? (
          <ValueTree value={data.value} />
        ) : (
          <span className="faint">…</span>
        )}
      </div>
      {data?.note && <div className="faint note">{data.note}</div>}
    </li>
  );
}

export function Watch({ frame }: { frame: number }) {
  const [exprs, setExprs] = useState<string[]>(() => {
    try {
      return JSON.parse(localStorage.getItem("dseg-watch") ?? "[]");
    } catch {
      return [];
    }
  });
  const [text, setText] = useState("");
  const [live, setLive] = useState(false);
  const halted = useHalted();
  const save = (next: string[]) => {
    setExprs(next);
    localStorage.setItem("dseg-watch", JSON.stringify(next));
  };
  const locals = useLoad(
    (signal) => api("core.backtrace", { max_frames: frame + 1, locals: true }, { signal, quiet: true }),
    [frame],
    { whileHaltedOnly: true },
  );
  const frameLocals: Variable[] = locals.data?.frames.find((f) => f.index === frame)?.locals ?? [];
  return (
    <div className="watch">
      <form
        className="row-form"
        onSubmit={(e) => {
          e.preventDefault();
          if (text.trim() && !exprs.includes(text.trim())) save([...exprs, text.trim()]);
          setText("");
        }}
      >
        <input
          className="input mono"
          value={text}
          onChange={(e) => setText(e.target.value)}
          placeholder="Expression, such as g_motor.state or buf[3]"
          aria-label="Watch expression"
        />
        <button type="submit" className="btn small" disabled={!text.trim()}>
          <Plus size={13} /> Watch
        </button>
        <IconButton label={live ? "Stop live refresh" : "Refresh live while running"} small pressed={live} onClick={() => setLive(!live)}>
          <Radio size={14} />
        </IconButton>
      </form>
      <ul className="watch-list">
        {exprs.map((e) => (
          <WatchRow key={e} expression={e} frame={frame} live={live} onRemove={() => save(exprs.filter((x) => x !== e))} />
        ))}
      </ul>
      {exprs.length === 0 && <p className="faint pad">Add a variable to watch. Globals read while the core runs.</p>}
      <h3 className="section-title">Locals {halted ? `· frame ${frame}` : ""}</h3>
      {!halted ? (
        <p className="faint pad">Halt the core to see locals.</p>
      ) : locals.error ? (
        <ErrorNote error={locals.error} />
      ) : frameLocals.length === 0 ? (
        <p className="faint pad">No locals in this frame.</p>
      ) : (
        <ul className="watch-list">
          {frameLocals.map((v) => (
            <li key={v.name} className="watch-row">
              <div className="watch-head">
                <span className="mono expr">{v.name}</span>
                <span className="faint mono type">{v.type}</span>
                <span className="spacer" />
                <span className="faint mono">{v.location ?? "optimized out"}</span>
              </div>
              <div className="mono watch-value">
                <ValueTree value={v.value} />
              </div>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

/* Chip */

export function ChipPanel() {
  const chip = useApp((s) => s.chip);
  const status = useApp((s) => s.status);
  if (!chip) return <Empty title="No chip details" />;
  return (
    <div className="pad">
      <dl className="kv">
        <dt>Chip</dt>
        <dd>
          {chip.name}
          {chip.vendor ? ` · ${chip.vendor}` : ""}
        </dd>
        <dt>Cores</dt>
        <dd>
          {chip.cores.map((c) => `${c.arch}${c.fpu ? " + FPU" : ""}${c.trustzone ? " + TrustZone" : ""}`).join(", ")}
        </dd>
        <dt>Breakpoints</dt>
        <dd>
          {chip.debug.breakpoints} hardware · {chip.debug.watchpoints} watchpoints
        </dd>
        <dt>Background reads</dt>
        <dd>{chip.debug.background_reads ? "Yes, memory reads while running" : "No"}</dd>
        <dt>SWO</dt>
        <dd>{chip.debug.swo ? "Yes" : "No"}</dd>
        {status?.image && (
          <>
            <dt>Image</dt>
            <dd className="mono">{status.image.path}</dd>
            <dt>Symbols</dt>
            <dd>
              {status.image.functions.toLocaleString()} functions · {status.image.variables.toLocaleString()} variables
              {status.image.debug_info ? "" : " · no debug info"}
            </dd>
          </>
        )}
      </dl>
      <h3 className="section-title">Memory map</h3>
      <table className="grid">
        <thead>
          <tr>
            <th>Region</th>
            <th>Kind</th>
            <th>Start</th>
            <th>Size</th>
          </tr>
        </thead>
        <tbody>
          {chip.memory.map((m) => (
            <tr key={`${m.name}${m.start}`}>
              <td>{m.name}</td>
              <td className="faint">{m.kind}</td>
              <td className="mono">{hex32(m.start)}</td>
              <td className="mono">{m.size >= 1024 ? `${(m.size / 1024).toLocaleString()} KiB` : `${m.size} B`}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}
