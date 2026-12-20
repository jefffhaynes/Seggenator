// Probes and targets: what is plugged in, target voltage, and sessions. Opening, closing,
// loading an image for symbols, and flashing.

import { Cable, Cpu, FileCode2, Plug, RefreshCw, Zap } from "lucide-react";
import { useState } from "react";
import type { JobState } from "../api/generated";
import { RpcError } from "../api/rpc";
import { plural } from "../lib/format";
import { api, refreshProbes, refreshStatus, selectSession, sleep, useApp } from "../store/app";
import { Empty, IconButton } from "../ui";

export function Probes() {
  const { probes, probesLoaded, session, status, setView } = useApp();
  const [chip, setChip] = useState("");
  const [image, setImage] = useState(() => localStorage.getItem("dbg-image") ?? "");
  const [busy, setBusy] = useState<string>();

  const open = async (probe: string) => {
    setBusy(probe);
    try {
      if (image) localStorage.setItem("dbg-image", image);
      const r = await api("session.open", { probe, chip: chip || null, image: image || null });
      await selectSession(r.session);
      await refreshProbes();
      useApp.getState().toast({ tone: "success", title: r.summary });
      setView("console");
    } catch {
      // Shown as a toast.
    } finally {
      setBusy(undefined);
    }
  };

  const close = async (s: string) => {
    setBusy(s);
    try {
      await api("session.close", { session: s, resume: true });
      if (s === session) await selectSession(undefined);
      await refreshProbes();
    } catch {
      // Shown as a toast.
    } finally {
      setBusy(undefined);
    }
  };

  return (
    <div className="page">
      <div style={{ display: "flex", alignItems: "center", gap: 12 }}>
        <div style={{ flex: 1 }}>
          <h1>Probes and targets</h1>
          <p className="lede">
            {probesLoaded ? plural(probes.length, "probe") + " found." : "Looking for probes…"} A session is shared: the CLI, agents
            and this app can use one target at once.
          </p>
        </div>
        <IconButton label="Refresh" onClick={() => void refreshProbes()}>
          <RefreshCw size={16} />
        </IconButton>
      </div>

      <div className="open-options card" style={{ marginBottom: 16 }}>
        <h3>
          <Cable size={15} /> When opening a session
        </h3>
        <div className="form-grid">
          <label>
            <span>Chip</span>
            <input className="input" value={chip} onChange={(e) => setChip(e.target.value)} placeholder="Detect automatically" />
          </label>
          <label>
            <span>Firmware ELF, for symbols and source lines</span>
            <input
              className="input mono"
              value={image}
              onChange={(e) => setImage(e.target.value)}
              placeholder="/path/to/firmware.elf (optional)"
            />
          </label>
        </div>
      </div>

      {probesLoaded && probes.length === 0 ? (
        <Empty title="No probes plugged in" icon={<Plug size={28} />}>
          Plug in a CMSIS-DAP probe such as probe-hs, a Raspberry Pi Debug Probe or a DAPLink board. To try the app without
          hardware, start it with <code>dbg app --sim</code>.
        </Empty>
      ) : (
        <div className="cards">
          {probes.map((p) => {
            const ok = (p.vtref_v ?? 0) > 0.5;
            return (
              <article key={p.probe} className="card">
                <h3>
                  <Cpu size={16} /> {p.name}
                  {p.session === session && session && <span className="badge accent">viewing</span>}
                </h3>
                <div className="meta mono">
                  {[p.serial, p.kind].filter(Boolean).join(" · ")}
                  {p.firmware ? ` · firmware ${p.firmware}` : ""}
                </div>
                <dl className="kv" style={{ marginTop: 12 }}>
                  <dt>Target voltage</dt>
                  <dd>
                    {p.vtref_v === null || p.vtref_v === undefined ? (
                      "Not measured"
                    ) : (
                      <>
                        <span className="vtref" data-ok={ok}>
                          {p.vtref_v.toFixed(2)} V
                        </span>{" "}
                        <span className="faint">{ok ? "powered" : "unpowered"}</span>
                      </>
                    )}
                  </dd>
                  {!!p.capabilities?.length && (
                    <>
                      <dt>Can do</dt>
                      <dd>
                        {p.capabilities.map((c) => (
                          <span key={c} className="badge" style={{ marginRight: 4 }}>
                            {c.replace("_", " ")}
                          </span>
                        ))}
                      </dd>
                    </>
                  )}
                  <dt>Session</dt>
                  <dd className="mono">{p.session ?? <span className="faint">none</span>}</dd>
                </dl>
                {p.note && <p className="faint">{p.note}</p>}
                <div className="actions">
                  {p.session ? (
                    <>
                      <button
                        type="button"
                        className="btn primary"
                        onClick={() => {
                          void selectSession(p.session!);
                          setView("console");
                        }}
                      >
                        View
                      </button>
                      <button type="button" className="btn" disabled={busy === p.session} onClick={() => void close(p.session!)}>
                        Close session
                      </button>
                    </>
                  ) : (
                    <button type="button" className="btn primary" disabled={busy === p.probe} onClick={() => void open(p.probe)}>
                      {busy === p.probe ? "Opening…" : "Open session"}
                    </button>
                  )}
                </div>
              </article>
            );
          })}
        </div>
      )}

      {session && <ImageCard key={session} currentPath={status?.image?.path} />}
    </div>
  );
}

function ImageCard({ currentPath }: { currentPath?: string }) {
  const [path, setPath] = useState(currentPath ?? localStorage.getItem("dbg-image") ?? "");
  const [flash, setFlash] = useState<{ state: JobState; fraction: number; stage: string; summary: string }>();
  const status = useApp((s) => s.status);

  const load = async () => {
    try {
      const r = await api("session.load_image", { path });
      localStorage.setItem("dbg-image", path);
      useApp.getState().toast({ tone: "success", title: r.summary });
      await refreshStatus();
    } catch {
      // Shown as a toast.
    }
  };

  const program = async () => {
    setFlash({ state: "running", fraction: 0, stage: "starting", summary: "Starting…" });
    try {
      let r = await api("flash.program", { image: path || null, then: "run", verify: true, wait_ms: 500 });
      setFlash({ state: r.job_state, fraction: r.progress?.fraction ?? 0, stage: r.progress?.stage ?? "", summary: r.summary });
      while (r.job_state === "running") {
        await sleep(300);
        const j = await api("job.status", { job: r.job });
        setFlash({ state: j.job_state, fraction: j.progress?.fraction ?? 0, stage: j.progress?.stage ?? "", summary: j.summary });
        if (j.job_state !== "running") break;
      }
      await refreshStatus();
    } catch (e) {
      setFlash({ state: "failed", fraction: 0, stage: "", summary: e instanceof RpcError ? e.message : String(e) });
    }
  };

  return (
    <article className="card" style={{ marginTop: 16 }}>
      <h3>
        <FileCode2 size={16} /> Firmware image
      </h3>
      <p className="meta">
        {status?.image
          ? `${status.image.path} · ${status.image.status === "matches" ? "matches flash" : status.image.status === "differs" ? "differs from flash" : status.image.status}`
          : "No image loaded: answers carry addresses without names."}
      </p>
      <div className="row-form" style={{ padding: "10px 0 0" }}>
        <input
          className="input mono"
          value={path}
          onChange={(e) => setPath(e.target.value)}
          placeholder="/path/to/firmware.elf"
          aria-label="Firmware ELF path"
          style={{ flex: 1 }}
        />
        <button type="button" className="btn" disabled={!path} onClick={() => void load()}>
          Load symbols
        </button>
        <button type="button" className="btn primary" disabled={!path || flash?.state === "running"} onClick={() => void program()}>
          <Zap size={14} /> Flash and run
        </button>
      </div>
      {flash && (
        <div className="flash-progress">
          <progress max={1} value={flash.state === "done" ? 1 : flash.fraction} />
          <span className={flash.state === "failed" ? "err" : "faint"}>
            {flash.stage && flash.state === "running" ? `${flash.stage} · ` : ""}
            {flash.summary}
          </span>
        </div>
      )}
    </article>
  );
}
