// JSON-RPC 2.0 over a WebSocket to the debug server, with typed methods generated from the
// API schema. One connection carries every call; calls run concurrently on the server, so
// long polls (rtt.read with wait_ms, events.wait) don't hold up anything else.

import type { ErrorKind, MethodName, Methods, Next } from "./generated";

export type ConnectionStatus = "connecting" | "open" | "closed";

/** An error answer from the API, or a transport failure on the app's side. */
export class RpcError extends Error {
  readonly kind: ErrorKind | "transport" | "aborted";
  readonly hint?: string | null;
  readonly next: Next[];
  readonly retryable: boolean;
  readonly details?: unknown;
  readonly code?: number;

  constructor(init: {
    message: string;
    kind: RpcError["kind"];
    hint?: string | null;
    next?: Next[];
    retryable?: boolean;
    details?: unknown;
    code?: number;
  }) {
    super(init.message);
    this.name = "RpcError";
    this.kind = init.kind;
    this.hint = init.hint;
    this.next = init.next ?? [];
    this.retryable = init.retryable ?? false;
    this.details = init.details;
    this.code = init.code;
  }
}

interface Pending {
  resolve: (value: unknown) => void;
  reject: (error: RpcError) => void;
  cleanup: () => void;
}

export interface CallOptions {
  /** Gives up on the call, and cancels it on the server if it is waiting for something. */
  signal?: AbortSignal;
  /** Give up after this long. Long polls pass a little more than their server-side wait. */
  timeoutMs?: number;
}

type Listener = (status: ConnectionStatus) => void;

const HELLO = { name: "dseg-app", kind: "person", version: "0.1.0" } as const;

export class Rpc {
  private ws?: WebSocket;
  private nextId = 1;
  private pending = new Map<number, Pending>();
  private listeners = new Set<Listener>();
  private retryMs = 250;
  private stopped = false;
  private opened?: Promise<void>;
  private openedResolve?: () => void;
  status: ConnectionStatus = "connecting";

  constructor(private readonly url: string) {
    this.resetOpened();
    this.connect();
  }

  onStatus(listener: Listener): () => void {
    this.listeners.add(listener);
    listener(this.status);
    return () => this.listeners.delete(listener);
  }

  /** Calls `method` once the connection is open. */
  async call<M extends MethodName>(
    method: M,
    params: Methods[M]["params"],
    options: CallOptions = {},
  ): Promise<Methods[M]["result"]> {
    await this.ready(options.signal);
    return (await this.send(method, params, options)) as Methods[M]["result"];
  }

  close() {
    this.stopped = true;
    this.ws?.close();
  }

  private resetOpened() {
    this.opened = new Promise((resolve) => (this.openedResolve = resolve));
  }

  private async ready(signal?: AbortSignal) {
    if (this.status === "open") return;
    await new Promise<void>((resolve, reject) => {
      const abort = () => reject(aborted());
      signal?.addEventListener("abort", abort, { once: true });
      this.opened!.then(() => {
        signal?.removeEventListener("abort", abort);
        resolve();
      });
    });
  }

  private setStatus(status: ConnectionStatus) {
    this.status = status;
    for (const l of this.listeners) l(status);
  }

  private connect() {
    if (this.stopped) return;
    this.setStatus("connecting");
    const ws = new WebSocket(this.url);
    this.ws = ws;
    ws.onopen = () => {
      this.retryMs = 250;
      // The hello goes out before anything else, so every call is attributed to a person.
      this.send("client.hello", HELLO, {}).catch(() => {});
      this.setStatus("open");
      this.openedResolve?.();
    };
    ws.onmessage = (event) => this.receive(event.data);
    ws.onclose = () => {
      if (this.ws !== ws) return;
      const wasOpen = this.status === "open";
      this.failAll("The connection to the debug server closed.");
      if (wasOpen) this.resetOpened();
      this.setStatus("closed");
      if (!this.stopped) {
        setTimeout(() => this.connect(), this.retryMs);
        this.retryMs = Math.min(this.retryMs * 2, 4000);
      }
    };
  }

  private send(method: string, params: unknown, options: CallOptions): Promise<unknown> {
    const ws = this.ws;
    if (!ws || ws.readyState !== WebSocket.OPEN) {
      return Promise.reject(
        new RpcError({ kind: "transport", message: "Not connected to the debug server.", retryable: true }),
      );
    }
    if (options.signal?.aborted) return Promise.reject(aborted());
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      let timer: ReturnType<typeof setTimeout> | undefined;
      // Tells the server that nobody waits for the answer any more. Without this, a call that
      // waits for something would go on, and act when it happens.
      const cancel = () => {
        if (ws.readyState !== WebSocket.OPEN) return;
        ws.send(JSON.stringify({ jsonrpc: "2.0", method: "rpc.cancel", params: { id } }));
      };
      const onAbort = () => {
        this.pending.get(id)?.cleanup();
        cancel();
        reject(aborted());
      };
      const cleanup = () => {
        this.pending.delete(id);
        if (timer) clearTimeout(timer);
        options.signal?.removeEventListener("abort", onAbort);
      };
      this.pending.set(id, { resolve, reject, cleanup });
      options.signal?.addEventListener("abort", onAbort, { once: true });
      if (options.timeoutMs) {
        timer = setTimeout(() => {
          cleanup();
          cancel();
          reject(
            new RpcError({
              kind: "transport",
              message: `${method} did not answer within ${Math.round(options.timeoutMs! / 1000)} s.`,
              retryable: true,
            }),
          );
        }, options.timeoutMs);
      }
      ws.send(JSON.stringify({ jsonrpc: "2.0", id, method, params: params ?? {} }));
    });
  }

  private receive(data: unknown) {
    if (typeof data !== "string") return;
    let message: unknown;
    try {
      message = JSON.parse(data);
    } catch {
      return;
    }
    for (const m of Array.isArray(message) ? message : [message]) {
      const id = (m as { id?: unknown }).id;
      if (typeof id !== "number") continue;
      const pending = this.pending.get(id);
      if (!pending) continue;
      pending.cleanup();
      if ("error" in m && m.error) pending.reject(fromRpcError(m.error));
      else pending.resolve(m.result);
    }
  }

  private failAll(message: string) {
    const waiting = [...this.pending.values()];
    this.pending.clear();
    for (const p of waiting) {
      p.cleanup();
      p.reject(new RpcError({ kind: "transport", message, retryable: true }));
    }
  }
}

function aborted() {
  return new RpcError({ kind: "aborted", message: "Cancelled." });
}

function fromRpcError(error: {
  code?: number;
  message?: string;
  data?: { kind?: ErrorKind; hint?: string; next?: Next[]; retryable?: boolean; details?: unknown };
}): RpcError {
  return new RpcError({
    message: error.message ?? "The server returned an error.",
    kind: error.data?.kind ?? "internal",
    hint: error.data?.hint,
    next: error.data?.next,
    retryable: error.data?.retryable,
    details: error.data?.details,
    code: error.code,
  });
}

let launch: URLSearchParams | undefined;

/**
 * What the URL that opened the app carried in its fragment: the token, and optionally the
 * view to show first (`#token=…&view=flash`). Read once; the fragment is then removed from
 * the address bar, which keeps the token out of screenshots and copied links.
 */
export function launchParams(loc: Location = window.location): URLSearchParams {
  if (!launch) {
    launch = new URLSearchParams(loc.hash.replace(/^#/, ""));
    const token = launch.get("token");
    if (token) {
      sessionStorage.setItem("dseg-token", token);
      history.replaceState(null, "", loc.pathname + loc.search);
    }
  }
  return launch;
}

/** The launch token, which the server requires on the API socket and on file uploads. */
export function appToken(): string {
  return launchParams().get("token") ?? sessionStorage.getItem("dseg-token") ?? "";
}

/** The WebSocket URL for this page: the server that served it, with the launch token. */
export function rpcUrlFromLocation(loc: Location = window.location): string {
  launchParams(loc);
  const scheme = loc.protocol === "https:" ? "wss:" : "ws:";
  return `${scheme}//${loc.host}/rpc?token=${encodeURIComponent(appToken())}`;
}
