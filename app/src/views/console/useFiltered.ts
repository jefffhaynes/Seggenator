// The console's visible rows for the current filter, kept up to date incrementally: new
// rows are tested as they arrive, and only a change of filter rescans the whole buffer.

import { useEffect, useMemo, useReducer, useRef } from "react";
import { buffer, rowPasses, type Filter } from "../../store/rtt";
import type { QueryContext } from "../../lib/query";

export interface Filtered {
  /** Absolute indices of visible rows, oldest first. */
  visible: number[];
  /** Positions in `visible` of rows matching the query, when the query highlights rather
   * than filters. */
  hits: number[];
}

interface Scan extends Filtered {
  key: string;
  checked: number;
  base: number;
  /** The clock tick of the last full scan, for queries with relative times. */
  tick: number;
}

const TIME_TERMS = /\b(last|since|until):[-]?|\bsince:\d|\buntil:\d/;

export function useFiltered(filter: Filter, highlightOnly: boolean, version: number): Filtered {
  const key = useMemo(
    () =>
      JSON.stringify([filter.channels, filter.minLevel, filter.showEvents, filter.query?.source ?? "", highlightOnly]),
    [filter.channels, filter.minLevel, filter.showEvents, filter.query, highlightOnly],
  );
  const scan = useRef<Scan>({ key: "", checked: 0, base: 0, tick: 0, visible: [], hits: [] });
  const timeDependent = !!filter.query && TIME_TERMS.test(filter.query.source);
  const [tick, bump] = useReducer((n: number) => n + 1, 0);

  useEffect(() => {
    if (!timeDependent) return;
    const t = setInterval(bump, 1000);
    return () => clearInterval(t);
  }, [timeDependent]);

  return useMemo(() => {
    const s = scan.current;
    // A query with relative times (last:30s) rescans everything once a second, as rows age
    // out of its window; between ticks, new rows are tested as they arrive like any other.
    const restart =
      s.key !== key || (timeDependent && s.tick !== tick) || buffer.base < s.base || buffer.total < s.checked;
    if (restart) {
      s.key = key;
      s.tick = tick;
      s.checked = buffer.base;
      s.visible = [];
      s.hits = [];
    } else if (buffer.base > s.base) {
      // Rows were trimmed from the front.
      const firstKept = s.visible.findIndex((i) => i >= buffer.base);
      const drop = firstKept < 0 ? s.visible.length : firstKept;
      s.visible = s.visible.slice(drop);
      s.hits = s.hits.filter((h) => h >= drop).map((h) => h - drop);
    }
    s.base = buffer.base;
    const ctx: QueryContext = { nowUs: Date.now() * 1000, firstUs: buffer.originUs };
    const rowFilter: Filter = highlightOnly ? { ...filter, query: undefined } : filter;
    const visible = restart ? s.visible : s.visible.slice();
    const hits = restart ? s.hits : s.hits.slice();
    for (let abs = Math.max(s.checked, buffer.base); abs < buffer.total; abs++) {
      const row = buffer.at(abs)!;
      if (!rowPasses(row, rowFilter, ctx)) continue;
      if (highlightOnly && filter.query && !filter.query.empty && !row.event && filter.query.matches(row, ctx)) {
        hits.push(visible.length);
      }
      visible.push(abs);
    }
    s.checked = buffer.total;
    s.visible = visible;
    s.hits = hits;
    return { visible, hits };
    // `version` and `tick` drive rescans of the shared buffer.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key, version, tick, timeDependent]);
}
