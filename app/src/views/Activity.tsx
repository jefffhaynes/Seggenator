// Activity: the session's journal of every call, by people and agents, beside target
// events, plus who holds control and any confirmation waiting for a person. A person can
// watch an agent debug and step in at any point.

import { Bot, Hand, ShieldAlert, User } from "lucide-react";
import { useEffect, useState } from "react";
import type { RecordsReply } from "../api/generated";
import { api, useApp } from "../store/app";
import { Empty, Segmented } from "../ui";

type Show = "all" | "changes" | "errors";

export function Activity() {
  const session = useApp((s) => s.session);
  const confirmations = useApp((s) => s.confirmations);
  const state = useApp((s) => s.state);
  const [show, setShow] = useState<Show>("all");
  const [records, setRecords] = useState<RecordsReply>();
  const [lease, setLease] = useState<{ holder?: string | null; yours: boolean; idle_s?: number | null }>();
  const [error, setError] = useState<string>();

  useEffect(() => {
    if (!session) return;
    let stop = false;
    const tick = async () => {
      try {
        const [r, l] = await Promise.all([
          api("record.query", { limit: 200, changes_only: show === "changes", errors_only: show === "errors" }, { quiet: true }),
          api("lease.status", {}, { quiet: true }).catch(() => undefined),
        ]);
        if (stop) return;
        setRecords(r);
        if (l) setLease(l);
        setError(undefined);
      } catch (e) {
        if (!stop) setError((e as Error).message);
      }
    };
    void tick();
    const t = setInterval(tick, 2000);
    return () => {
      stop = true;
      clearInterval(t);
    };
  }, [session, show, state?.run]);

  const grant = (confirmation: string, refuse: boolean) =>
    void api("confirm.grant", { confirmation, refuse }).catch(() => {});

  if (!session) return <Empty title="No target attached" />;

  return (
    <div className="page activity">
      <h1>Activity</h1>
      <p className="lede">Every call on this session, by people and agents, with what came back. Newest first.</p>

      {confirmations.length > 0 && (
        <section className="card danger-card" style={{ marginBottom: 16 }}>
          <h3>
            <ShieldAlert size={16} color="var(--error)" /> Waiting for you
          </h3>
          {confirmations.map((c) => (
            <div key={c.confirmation} className="confirm-row">
              <div>
                <code>{c.method}</code> <span className="badge error">{c.tier}</span>
                <p>{c.prompt}</p>
              </div>
              <div className="actions">
                <button type="button" className="btn" onClick={() => grant(c.confirmation, true)}>
                  Refuse
                </button>
                <button type="button" className="btn danger" onClick={() => grant(c.confirmation, false)}>
                  Allow once
                </button>
              </div>
            </div>
          ))}
        </section>
      )}

      <div className="activity-bar">
        <span className="lease-status">
          <Hand size={14} />
          {lease?.holder ? (
            <>
              Control: <b>{lease.yours ? "you" : lease.holder}</b>
              {lease.idle_s !== null && lease.idle_s !== undefined && (
                <span className="faint"> · idle {Math.round(lease.idle_s)} s</span>
              )}
              {!lease.yours && (
                <button type="button" className="btn small" onClick={() => void api("lease.take", {}).catch(() => {})}>
                  Take control
                </button>
              )}
              {lease.yours && (
                <button type="button" className="btn small" onClick={() => void api("lease.release", {}).catch(() => {})}>
                  Release
                </button>
              )}
            </>
          ) : (
            <span className="faint">No one holds control; the next control call takes it.</span>
          )}
        </span>
        <span style={{ flex: 1 }} />
        <Segmented
          label="Show"
          value={show}
          onChange={setShow}
          options={[
            { value: "all", label: "Everything" },
            { value: "changes", label: "Changes" },
            { value: "errors", label: "Errors" },
          ]}
        />
      </div>

      {error && <div className="callout warn">{error}</div>}
      <div className="card" style={{ padding: 0, overflow: "hidden" }}>
        <table className="grid journal">
          <thead>
            <tr>
              <th style={{ width: 80 }}>When</th>
              <th style={{ width: 200 }}>Who</th>
              <th style={{ width: 170 }}>Call</th>
              <th>Result</th>
            </tr>
          </thead>
          <tbody>
            {records?.entries.map((e) => {
              const agent = /\(agent\)/.test(e.actor);
              const person = /\(person\)/.test(e.actor);
              return (
                <tr key={e.seq} data-outcome={e.outcome}>
                  <td className="faint mono">{ago(e.age_s)}</td>
                  <td>
                    <span className="actor">
                      {agent ? <Bot size={13} /> : person ? <User size={13} /> : null}
                      {e.actor}
                    </span>
                  </td>
                  <td>
                    <code>{e.method}</code>
                    {e.tier && e.tier !== "observe" && <span className={`badge ${e.tier === "control" ? "" : "warn"}`}>{e.tier}</span>}
                  </td>
                  <td className={`summary${e.outcome === "error" ? " err" : ""}`} title={JSON.stringify(e.params ?? {})}>
                    {e.summary}
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
        {records && records.entries.length === 0 && <Empty title="Nothing yet" />}
      </div>
    </div>
  );
}

function ago(s: number) {
  if (s < 60) return `${Math.round(s)} s`;
  if (s < 3600) return `${Math.round(s / 60)} min`;
  return `${Math.round(s / 3600)} h`;
}
