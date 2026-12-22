// App-wide state: the connection, probes, the session being viewed, its latest state block,
// and the events and confirmations the server reports. Every API answer that carries a
// state block for the current session updates `state`, so the whole UI follows the target
// without polling.

import { create } from "zustand";
import { Rpc, RpcError, launchParams, rpcUrlFromLocation, type ConnectionStatus } from "../api/rpc";
import { METHOD_INFO } from "../api/generated";
import type {
  ChipDetailReply,
  ConfirmationRequest,
  Event,
  MethodName,
  Methods,
  ProbeInfo,
  SessionInfo,
  State,
  StatusDetailReply,
} from "../api/generated";

export type View = "console" | "debug" | "flash" | "probes" | "activity";

export const VIEWS: readonly View[] = ["console", "debug", "flash", "probes", "activity"];

/** The view to open with: the one the launch URL names (`dseg app --view`), else the last one. */
function firstView(): View {
  const asked = launchParams().get("view") ?? localStorage.getItem("dseg-view");
  return VIEWS.find((v) => v === asked) ?? "console";
}

export interface Toast {
  id: number;
  tone: "info" | "error" | "success";
  title: string;
  body?: string;
}

interface AppStore {
  conn: ConnectionStatus;
  view: View;
  probes: ProbeInfo[];
  probesLoaded: boolean;
  sessions: SessionInfo[];
  session?: string;
  status?: StatusDetailReply;
  chip?: ChipDetailReply;
  state?: State;
  /** Bumped on every halt, so views that read a halted core refresh. */
  haltCount: number;
  events: Event[];
  confirmations: ConfirmationRequest[];
  /** Methods the server offers, from api.describe. */
  methods: Set<string>;
  toasts: Toast[];
  setView(view: View): void;
  toast(t: Omit<Toast, "id">): void;
  dismiss(id: number): void;
}

export const useApp = create<AppStore>((set) => ({
  conn: "connecting",
  view: firstView(),
  probes: [],
  probesLoaded: false,
  sessions: [],
  haltCount: 0,
  events: [],
  confirmations: [],
  methods: new Set(),
  toasts: [],
  setView(view) {
    localStorage.setItem("dseg-view", view);
    set({ view });
  },
  toast(t) {
    const id = nextToast++;
    set((s) => ({ toasts: [...s.toasts.slice(-3), { ...t, id }] }));
    setTimeout(() => useApp.getState().dismiss(id), t.tone === "error" ? 9000 : 4000);
  },
  dismiss(id) {
    set((s) => ({ toasts: s.toasts.filter((t) => t.id !== id) }));
  },
}));

let nextToast = 1;

export const rpc = new Rpc(rpcUrlFromLocation());

rpc.onStatus((conn) => {
  useApp.setState({ conn });
  if (conn === "open") void bootstrap();
});

/** Methods whose parameters take an optional `session`. */
type SessionParams<M extends MethodName> = Methods[M]["params"] extends { session?: unknown } ? M : never;

/**
 * Calls the API for the current session: fills in `session` when the method takes one,
 * and takes the state block from the answer.
 */
export async function api<M extends MethodName>(
  method: M,
  params: Methods[M]["params"],
  options: { signal?: AbortSignal; timeoutMs?: number; quiet?: boolean } = {},
): Promise<Methods[M]["result"]> {
  const session = useApp.getState().session;
  const p = { ...(params as object) } as Record<string, unknown>;
  if (session && takesSession(method) && p.session === undefined) p.session = session;
  try {
    const result = await shared(method, p as Methods[M]["params"], options);
    absorbState((result as { state?: State | null }).state);
    return result;
  } catch (e) {
    if (!options.quiet && e instanceof RpcError && e.kind !== "aborted") {
      useApp.getState().toast({ tone: "error", title: e.message, body: e.hint ?? undefined });
    }
    throw e;
  }
}

/** Reads in flight, by method and parameters, so panels asking the same thing share one call. */
const inFlight = new Map<string, Promise<unknown>>();

/**
 * Makes a call, joining an identical read already in flight. Only reads that change
 * nothing are shared. A caller's abort signal cancels its own wait, not the shared call.
 */
function shared<M extends MethodName>(
  method: M,
  params: Methods[M]["params"],
  options: { signal?: AbortSignal; timeoutMs?: number },
): Promise<Methods[M]["result"]> {
  const info = METHOD_INFO[method];
  const isRead = info.tier === "observe" && info.idempotent && !/^(lease|confirm)\.|\.wait$/.test(method);
  if (!isRead) return rpc.call(method, params, options);
  const key = `${method} ${JSON.stringify(params)}`;
  let call = inFlight.get(key) as Promise<Methods[M]["result"]> | undefined;
  if (!call) {
    call = rpc.call(method, params, { timeoutMs: options.timeoutMs }).finally(() => inFlight.delete(key));
    inFlight.set(key, call);
  }
  const signal = options.signal;
  if (!signal) return call;
  if (signal.aborted) return Promise.reject(new RpcError({ kind: "aborted", message: "Cancelled." }));
  return new Promise((resolve, reject) => {
    const onAbort = () => reject(new RpcError({ kind: "aborted", message: "Cancelled." }));
    signal.addEventListener("abort", onAbort, { once: true });
    call.then(resolve, reject).finally(() => signal.removeEventListener("abort", onAbort));
  });
}

function takesSession(method: MethodName): method is SessionParams<MethodName> {
  return !["api.describe", "client.hello", "probe.list", "session.open", "session.list", "confirm.grant", "confirm.list", "job.status", "job.wait", "job.cancel", "resource.read"].includes(method);
}

export function absorbState(state?: State | null) {
  if (!state) return;
  const { session, state: prev, haltCount } = useApp.getState();
  if (session && state.session !== session) return;
  const halted = state.run === "halted" && (prev?.run !== "halted" || prev?.pc?.address !== state.pc?.address);
  useApp.setState({ state, haltCount: halted ? haltCount + 1 : haltCount });
}

let generation = 0;

/** Finds or opens a session, then follows its events. Runs on every (re)connect. */
async function bootstrap() {
  const gen = ++generation;
  try {
    const [{ probes }, { sessions }, described] = await Promise.all([
      api("probe.list", {}, { quiet: true }),
      api("session.list", {}, { quiet: true }),
      api("api.describe", {}, { quiet: true }).catch(() => undefined),
    ]);
    useApp.setState({
      probes,
      sessions,
      probesLoaded: true,
      methods: new Set(described?.methods.map((m) => m.name) ?? []),
    });
    const remembered = localStorage.getItem("dseg-session");
    let session = sessions.find((s) => s.session === remembered)?.session ?? sessions[0]?.session;
    if (!session && probes.length === 1 && localStorage.getItem("dseg-auto-open") !== "off") {
      // Opening is non-invasive: the core keeps running.
      const opened = await api("session.open", { probe: probes[0].probe });
      session = opened.session;
      void refreshProbes().catch(() => {});
    }
    if (session) await selectSession(session);
  } catch (e) {
    console.warn("bootstrap", e);
  }
  if (gen === generation) {
    void followEvents(gen);
    void followConfirmations(gen);
    void followStatus(gen);
  }
}

export async function refreshProbes() {
  const [{ probes }, { sessions }] = await Promise.all([api("probe.list", {}), api("session.list", {})]);
  useApp.setState({ probes, sessions, probesLoaded: true });
}

export async function selectSession(session: string | undefined) {
  if (session) localStorage.setItem("dseg-session", session);
  useApp.setState({ session, status: undefined, chip: undefined, state: undefined });
  if (!session) return;
  await refreshStatus();
  try {
    const chip = await api("chip.info", {}, { quiet: true });
    useApp.setState({ chip });
  } catch {
    // Not every server knows the chip in detail; the status block names it.
  }
}

let statusTimer: ReturnType<typeof setTimeout> | undefined;

export async function refreshStatus() {
  if (!useApp.getState().session) return;
  try {
    const status = await api("session.status", {}, { quiet: true });
    useApp.setState({ status });
  } catch (e) {
    if (e instanceof RpcError && (e.kind === "not_found" || e.kind === "invalid_params")) {
      useApp.setState({ session: undefined, status: undefined, state: undefined });
    }
  }
}

/** Coalesces a burst of events into one status refresh. */
function refreshStatusSoon() {
  if (statusTimer) clearTimeout(statusTimer);
  statusTimer = setTimeout(() => void refreshStatus(), 60);
}

type EventListener = (e: Event) => void;
const eventListeners = new Set<EventListener>();

export function onEvent(listener: EventListener): () => void {
  eventListeners.add(listener);
  return () => eventListeners.delete(listener);
}

async function followEvents(gen: number) {
  let after: number | undefined;
  while (gen === generation && rpc.status === "open") {
    try {
      const r = await rpc.call(
        "events.wait",
        { after: after ?? null, timeout_ms: 25_000 },
        { timeoutMs: 35_000 },
      );
      after = r.latest;
      if (r.event) {
        const event = r.event;
        after = event.seq;
        useApp.setState((s) => ({ events: [...s.events.slice(-499), event] }));
        for (const l of eventListeners) l(event);
        if (["probe_attached", "probe_detached", "session"].includes(event.kind)) {
          void refreshProbes().catch(() => {});
        }
        refreshStatusSoon();
      }
    } catch (e) {
      if (e instanceof RpcError && e.kind === "transport") return;
      await sleep(1000);
    }
  }
}

async function followConfirmations(gen: number) {
  while (gen === generation && rpc.status === "open") {
    try {
      const r = await rpc.call("confirm.list", {});
      useApp.setState({ confirmations: r.pending });
    } catch {
      // Servers without confirmations still run the app.
    }
    await sleep(1500);
  }
}

/**
 * Refreshes the session's status every few seconds while the window is visible, for what
 * changes without an event, such as RTT attaching or another client joining.
 */
async function followStatus(gen: number) {
  while (gen === generation && rpc.status === "open") {
    await sleep(3000);
    if (document.visibilityState === "visible") await refreshStatus();
  }
}

export function sleep(ms: number) {
  return new Promise((r) => setTimeout(r, ms));
}
