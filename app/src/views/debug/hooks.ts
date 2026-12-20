// Data loading for the debug views: reload when the core halts somewhere new, and keep
// the last good answer on screen while a reload runs.

import { useCallback, useEffect, useRef, useState } from "react";
import { RpcError } from "../../api/rpc";
import { useApp } from "../../store/app";

export interface Loaded<T> {
  data?: T;
  error?: RpcError;
  loading: boolean;
  reload: () => void;
}

/**
 * Runs `load` when the session changes, when the core halts at a new place, when `deps`
 * change, and on `reload()`. With `whileHaltedOnly`, it waits for a halt instead.
 */
export function useLoad<T>(
  load: (signal: AbortSignal) => Promise<T>,
  deps: unknown[],
  { whileHaltedOnly = false, everyMs }: { whileHaltedOnly?: boolean; everyMs?: number } = {},
): Loaded<T> {
  const session = useApp((s) => s.session);
  const haltCount = useApp((s) => s.haltCount);
  const run = useApp((s) => s.state?.run);
  const halted = run === "halted" || run === "locked_up";
  const [data, setData] = useState<T>();
  const [error, setError] = useState<RpcError>();
  const [loading, setLoading] = useState(false);
  const [nonce, setNonce] = useState(0);
  const loadRef = useRef(load);
  loadRef.current = load;
  const reload = useCallback(() => setNonce((n) => n + 1), []);
  const active = !!session && (!whileHaltedOnly || halted);

  useEffect(() => {
    if (!active) return;
    const ctrl = new AbortController();
    let timer: ReturnType<typeof setTimeout> | undefined;
    const go = async () => {
      setLoading(true);
      try {
        const d = await loadRef.current(ctrl.signal);
        if (!ctrl.signal.aborted) {
          setData(d);
          setError(undefined);
        }
      } catch (e) {
        if (!ctrl.signal.aborted && e instanceof RpcError && e.kind !== "aborted") setError(e);
      } finally {
        if (!ctrl.signal.aborted) {
          setLoading(false);
          if (everyMs) timer = setTimeout(go, everyMs);
        }
      }
    };
    void go();
    return () => {
      ctrl.abort();
      if (timer) clearTimeout(timer);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [session, haltCount, active, nonce, everyMs, ...deps]);

  return { data, error, loading, reload };
}

/** Values that changed since the previous answer, by key. */
export function useChanged<T>(entries: Array<[string, T]> | undefined): Set<string> {
  const prev = useRef(new Map<string, T>());
  const [changed, setChanged] = useState(new Set<string>());
  useEffect(() => {
    if (!entries) return;
    const next = new Set<string>();
    for (const [k, v] of entries) {
      if (prev.current.has(k) && JSON.stringify(prev.current.get(k)) !== JSON.stringify(v)) next.add(k);
    }
    prev.current = new Map(entries);
    setChanged(next);
  }, [entries]);
  return changed;
}
