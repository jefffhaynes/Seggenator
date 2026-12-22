// The app frame: the top bar with the session, its state and run control; the navigation
// rail; the status bar; toasts; and the dialog where a person confirms an agent's
// irreversible request.

import {
  Activity,
  Bug,
  ChevronDown,
  CircleAlert,
  CircleCheck,
  Cpu,
  Info,
  Moon,
  Pause,
  Play,
  RotateCcw,
  ShieldAlert,
  StepForward,
  Sun,
  TerminalSquare,
  Undo2,
  X,
  ArrowDownToLine,
  Hand,
  LoaderCircle,
  Zap,
} from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { ResetMode, StepMode } from "./api/generated";
import { RpcError } from "./api/rpc";
import { hex32, location, plural } from "./lib/format";
import { api, refreshProbes, selectSession, useApp, type View } from "./store/app";
import { flash, useFlash } from "./store/flash";
import { useTheme } from "./theme";
import { IconButton, Menu, MenuItem, MenuLabel, MenuSeparator, useHotkey } from "./ui";

export function Logo() {
  return (
    <svg width="24" height="24" viewBox="0 0 24 24" aria-hidden="true">
      <rect x="2.5" y="2.5" width="19" height="19" rx="5" fill="none" stroke="currentColor" strokeWidth="1.8" />
      <path d="M7 9.5 10 12l-3 2.5" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" />
      <path d="M12.5 15h4.5" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" />
    </svg>
  );
}

export function TopBar() {
  const theme = useTheme();
  return (
    <header className="topbar">
      <div className="brand" title="dseg">
        <Logo />
      </div>
      <SessionSwitcher />
      <span className="divider-v" />
      <StatePill />
      <RunControls />
      <FlashAgain />
      <LeaseChip />
      <span className="spacer" />
      <IconButton
        label={theme.resolved === "dark" ? "Switch to light theme" : "Switch to dark theme"}
        onClick={theme.toggle}
      >
        {theme.resolved === "dark" ? <Sun size={16} /> : <Moon size={16} />}
      </IconButton>
    </header>
  );
}

function SessionSwitcher() {
  const { status, sessions, session, probes, setView } = useApp();
  const chip = status?.chip;
  const current = sessions.find((s) => s.session === session);
  return (
    <Menu
      label="Session"
      className="session-btn"
      trigger={
        <>
          <Cpu size={16} className="faint" />
          <span style={{ display: "grid", minWidth: 0 }}>
            <span className="chip">{chip?.name ?? (session ? "Attached" : "No target")}</span>
            <span className="sub">
              {current ? current.probe.replace(/^probe:/, "") : session ? session : "Choose a probe"}
              {chip ? ` · ${chip.core}` : ""}
            </span>
          </span>
          <ChevronDown size={14} className="faint" />
        </>
      }
    >
      <MenuLabel>Open sessions</MenuLabel>
      {sessions.length === 0 && (
        <MenuItem onSelect={() => {}} disabled>
          None open
        </MenuItem>
      )}
      {sessions.map((s) => (
        <MenuItem key={s.session} checked={s.session === session} onSelect={() => void selectSession(s.session)} hint={s.session}>
          {s.chip.name} on {s.probe.replace(/^probe:/, "")}
        </MenuItem>
      ))}
      <MenuSeparator />
      <MenuItem onSelect={() => setView("probes")} hint={plural(probes.length, "probe")}>
        Probes and targets…
      </MenuItem>
      <MenuItem onSelect={() => void refreshProbes()}>Refresh</MenuItem>
    </Menu>
  );
}

function haltText(state: NonNullable<ReturnType<typeof useApp.getState>["state"]>) {
  const r = state.halt_reason;
  if (!r) return "";
  switch (r.kind) {
    case "breakpoint":
      return `breakpoint ${r.breakpoint ?? hex32(r.address)}`;
    case "fault":
      return r.exception;
    case "watchpoint":
      return "watchpoint";
    case "reset_catch":
      return "reset vector";
    case "request":
      return "paused";
    case "rtt_match":
      return "RTT line matched";
    case "condition":
      return `${r.expression} met`;
    case "timeout":
      return "timed out";
    default:
      return r.kind.replace("_", " ");
  }
}

export function isFault(state?: ReturnType<typeof useApp.getState>["state"]) {
  return !!state && (state.run === "locked_up" || state.halt_reason?.kind === "fault" || state.halt_reason?.kind === "lockup");
}

function StatePill() {
  const state = useApp((s) => s.state);
  const setView = useApp((s) => s.setView);
  if (!state) return <div className="state-pill" data-run="unknown"><span className="dot" /><span className="faint">No target</span></div>;
  const fault = isFault(state);
  const where = state.run === "halted" || fault ? location(state.pc) : "";
  const reason = haltText(state);
  return (
    <button
      type="button"
      className="state-pill"
      data-run={state.run}
      data-fault={fault}
      onClick={() => setView("debug")}
      title="Open the debug view"
      style={{ cursor: "pointer" }}
    >
      <span className="dot" />
      <span className="run">{fault ? "Faulted" : state.run === "detached" ? "No contact" : state.run.replace("_", " ")}</span>
      {(reason || where) && (
        <span className="where">
          {reason && state.run === "halted" ? `${reason} · ` : ""}
          {where}
        </span>
      )}
    </button>
  );
}

async function control(fn: () => Promise<unknown>) {
  try {
    await fn();
  } catch (e) {
    if (!(e instanceof RpcError)) console.error(e);
  }
}

export function RunControls() {
  const state = useApp((s) => s.state);
  const session = useApp((s) => s.session);
  const [busy, setBusy] = useState(false);
  const run = (fn: () => Promise<unknown>) => async () => {
    setBusy(true);
    await control(fn);
    setBusy(false);
  };
  const halted = state?.run === "halted" || state?.run === "locked_up";
  const running = state?.run === "running" || state?.run === "sleeping";
  // Resuming also lets go of a target held in reset.
  const resumable = halted || state?.run === "in_reset";
  const step = (mode: StepMode) => run(() => api("core.step", { mode, count: 1 }));
  const reset = (mode: ResetMode) => run(() => api("core.reset", { mode }));
  const disabled = !session || busy;

  useHotkey("F5", (e) => { e.preventDefault(); if (resumable && !disabled) void run(() => api("core.resume", {}))(); }, [resumable, disabled]);
  useHotkey("F6", (e) => { e.preventDefault(); if (running && !disabled) void run(() => api("core.halt", {}))(); }, [running, disabled]);
  useHotkey("F10", (e) => { e.preventDefault(); if (halted && !disabled) void step("over")(); }, [halted, disabled]);
  useHotkey("F11", (e) => { e.preventDefault(); if (halted && !disabled) void step("into")(); }, [halted, disabled]);
  useHotkey("Shift+F11", (e) => { e.preventDefault(); if (halted && !disabled) void step("out")(); }, [halted, disabled]);

  return (
    <div className="controls" role="toolbar" aria-label="Run control">
      {running || !state ? (
        <IconButton label="Halt" shortcut="F6" disabled={disabled || !running} onClick={run(() => api("core.halt", {}))}>
          <Pause size={16} />
        </IconButton>
      ) : (
        <IconButton label="Resume" shortcut="F5" disabled={disabled || !resumable} onClick={run(() => api("core.resume", {}))}>
          <Play size={16} />
        </IconButton>
      )}
      <IconButton label="Step over" shortcut="F10" disabled={disabled || !halted} onClick={step("over")}>
        <StepForward size={16} />
      </IconButton>
      <IconButton label="Step into" shortcut="F11" disabled={disabled || !halted} onClick={step("into")}>
        <ArrowDownToLine size={16} />
      </IconButton>
      <IconButton label="Step out" shortcut="⇧F11" disabled={disabled || !halted} onClick={step("out")}>
        <Undo2 size={16} />
      </IconButton>
      <IconButton label="Step one instruction" disabled={disabled || !halted} onClick={step("instruction")}>
        <span className="mono" style={{ fontSize: 10, fontWeight: 700 }}>
          ASM
        </span>
      </IconButton>
      <Menu label="Reset" className="icon-btn" trigger={<RotateCcw size={16} />}>
        <MenuLabel>Reset the target</MenuLabel>
        <MenuItem onSelect={reset("run")} disabled={disabled}>
          Reset and run
        </MenuItem>
        <MenuItem onSelect={reset("halt")} disabled={disabled}>
          Reset and halt at the reset vector
        </MenuItem>
        <MenuItem onSelect={reset("hold")} disabled={disabled}>
          Hold in reset
        </MenuItem>
      </Menu>
    </div>
  );
}

/** Flashes the file chosen in the Flash view again, from any view. */
function FlashAgain() {
  const source = useFlash((s) => s.source);
  const run = useFlash((s) => s.run);
  const session = useApp((s) => s.session);
  const setView = useApp((s) => s.setView);
  const running = run?.state === "running";
  useHotkey(
    "F8",
    (e) => {
      e.preventDefault();
      if (!source) setView("flash");
      else if (session && !running) void flash();
    },
    [source, session, running],
  );
  if (!source) return null;
  return (
    <IconButton
      label={running ? `Flashing ${source.name}: ${run.stage}` : `Flash ${source.name}`}
      shortcut="F8"
      className="flash-again"
      data-running={running}
      disabled={!session}
      onClick={() => (running ? setView("flash") : void flash())}
    >
      {running ? <LoaderCircle size={16} className="spin" /> : <Zap size={16} />}
    </IconButton>
  );
}

function LeaseChip() {
  // The server names a holder only when it is another client.
  const state = useApp((s) => s.state);
  if (!state?.controlled_by) return null;
  return (
    <span className="lease" title="Only one client controls a core at a time. Others observe.">
      <Hand size={13} />
      Controlled by {state.controlled_by}
      <button type="button" className="btn small" onClick={() => void control(() => api("lease.take", {}))}>
        Take control
      </button>
    </span>
  );
}

const NAV: Array<{ view: View; label: string; icon: React.ReactNode; key: string }> = [
  { view: "console", label: "Console", icon: <TerminalSquare size={20} />, key: "1" },
  { view: "debug", label: "Debug", icon: <Bug size={20} />, key: "2" },
  { view: "flash", label: "Flash", icon: <Zap size={20} />, key: "3" },
  { view: "probes", label: "Probes", icon: <Cpu size={20} />, key: "4" },
  { view: "activity", label: "Activity", icon: <Activity size={20} />, key: "5" },
];

export function NavRail() {
  const { view, setView, state, confirmations } = useApp();
  for (const n of NAV) {
    // eslint-disable-next-line react-hooks/rules-of-hooks
    useHotkey(`Mod+${n.key}`, (e) => {
      e.preventDefault();
      setView(n.view);
    });
  }
  return (
    <nav className="rail" aria-label="Views">
      {NAV.map((n) => (
        <IconButton
          key={n.view}
          label={n.label}
          shortcut={`Ctrl+${n.key}`}
          aria-current={view === n.view ? "page" : undefined}
          aria-pressed={undefined}
          onClick={() => setView(n.view)}
        >
          {n.icon}
          {n.view === "debug" && isFault(state) && <span className="badge-dot" />}
          {n.view === "activity" && confirmations.length > 0 && <span className="badge-dot" />}
        </IconButton>
      ))}
    </nav>
  );
}

export function StatusBar() {
  const { conn, status, state, session } = useApp();
  return (
    <footer className="statusbar">
      <span className="item">
        <span className="conn-dot" data-status={conn} />
        {conn === "open" ? "Engine connected" : conn === "connecting" ? "Connecting…" : "Disconnected, retrying"}
      </span>
      {session && <span className="item mono">{session}</span>}
      {status?.image && (
        <span className="item" title={status.image.path}>
          {status.image.path.split(/[\\/]/).pop()}
          {status.image.status === "differs" && <span className="badge warn">differs from flash</span>}
        </span>
      )}
      {status?.rtt && (
        <span className="item" title={status.rtt.waiting_for ?? "RTT channels the target set up"}>
          {status.rtt.attached
            ? `RTT · ${status.rtt.up_channels.length} up / ${status.rtt.down_channels.length} down`
            : "RTT waiting"}
        </span>
      )}
      <span className="spacer" />
      {status && status.clients.length > 1 && (
        <span className="item" title={status.clients.join("\n")}>
          {plural(status.clients.length, "client")} on this session
        </span>
      )}
      {state?.vtref_v !== undefined && state?.vtref_v !== null && (
        <span className="item">
          VTREF <span className="vtref" data-ok={state.vtref_v > 0.5}>{state.vtref_v.toFixed(2)} V</span>
        </span>
      )}
    </footer>
  );
}

export function Toasts() {
  const { toasts, dismiss } = useApp();
  return (
    <div className="toasts" role="status" aria-live="polite">
      {toasts.map((t) => (
        <div key={t.id} className="toast" data-tone={t.tone}>
          <span className="icon">
            {t.tone === "error" ? <CircleAlert size={16} /> : t.tone === "success" ? <CircleCheck size={16} /> : <Info size={16} />}
          </span>
          <div>
            <div className="title">{t.title}</div>
            {t.body && <div className="body">{t.body}</div>}
          </div>
          <IconButton label="Dismiss" small onClick={() => dismiss(t.id)}>
            <X size={13} />
          </IconButton>
        </div>
      ))}
    </div>
  );
}

/** Asks the person to allow or refuse an irreversible call that a client is waiting on. */
export function ConfirmDialog() {
  const confirmations = useApp((s) => s.confirmations);
  const ref = useRef<HTMLDialogElement>(null);
  const [handled, setHandled] = useState<Set<string>>(new Set());
  const pending = confirmations.find((c) => !handled.has(c.confirmation));

  useEffect(() => {
    const d = ref.current;
    if (!d) return;
    if (pending && !d.open) d.showModal();
    if (!pending && d.open) d.close();
  }, [pending]);

  const decide = async (refuse: boolean) => {
    if (!pending) return;
    setHandled((h) => new Set(h).add(pending.confirmation));
    try {
      const r = await api("confirm.grant", { confirmation: pending.confirmation, refuse });
      useApp.getState().toast({ tone: refuse ? "info" : "success", title: r.summary });
    } catch {
      // Shown as a toast.
    }
  };

  return (
    <dialog ref={ref} className="modal" onCancel={(e) => e.preventDefault()} aria-labelledby="confirm-title">
      {pending && (
        <>
          <div className="modal-body">
            <h2 id="confirm-title">
              <ShieldAlert size={20} color="var(--error)" /> Confirm an irreversible action
            </h2>
            <p className="faint" style={{ marginTop: 0 }}>
              A client asked for <code>{pending.method}</code>, which is in the <b>{pending.tier}</b> tier. Nothing happens
              unless you allow it.
            </p>
            <div className="callout danger">{pending.prompt}</div>
            <p className="faint" style={{ fontSize: 12 }}>
              This request expires in {Math.round(pending.expires_in_s)} s.
            </p>
          </div>
          <div className="modal-actions">
            <button type="button" className="btn" onClick={() => void decide(true)} autoFocus>
              Refuse
            </button>
            <button type="button" className="btn danger" onClick={() => void decide(false)}>
              Allow once
            </button>
          </div>
        </>
      )}
    </dialog>
  );
}
