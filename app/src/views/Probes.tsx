// Probes and targets: what is plugged in, target voltage, and sessions: opening and closing
// them. Flashing and loading symbols are in the Flash view.

import { Cable, Cpu, FileCode2, Plug, RefreshCw, Zap } from "lucide-react";
import { useState } from "react";
import { plural } from "../lib/format";
import { api, refreshProbes, selectSession, useApp } from "../store/app";
import { Empty, IconButton } from "../ui";

export function Probes() {
  const { probes, probesLoaded, session, setView } = useApp();
  const [chip, setChip] = useState("");
  const [image, setImage] = useState(() => localStorage.getItem("dseg-image") ?? "");
  const [busy, setBusy] = useState<string>();

  const open = async (probe: string) => {
    setBusy(probe);
    try {
      if (image) localStorage.setItem("dseg-image", image);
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
          hardware, start it with <code>dseg app --sim</code>.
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

      {session && <FirmwareCard />}
    </div>
  );
}

/** The session's firmware image, with the way to the Flash view to change it. */
function FirmwareCard() {
  const status = useApp((s) => s.status);
  const setView = useApp((s) => s.setView);
  const image = status?.image;
  return (
    <article className="card" style={{ marginTop: 16 }}>
      <h3>
        <FileCode2 size={16} /> Firmware image
        {image && (
          <span className={`badge${image.status === "differs" ? " warn" : image.status === "matches" ? " accent" : ""}`}>
            {image.status === "matches" ? "matches flash" : image.status === "differs" ? "differs from flash" : image.status}
          </span>
        )}
      </h3>
      <p className="meta mono" style={{ overflowWrap: "anywhere" }}>
        {image ? image.path : <span style={{ fontFamily: "var(--font)" }}>No image loaded: answers carry addresses without names.</span>}
      </p>
      <div className="actions">
        <button type="button" className="btn primary" onClick={() => setView("flash")}>
          <Zap size={14} /> Flash or load symbols…
        </button>
      </div>
    </article>
  );
}
