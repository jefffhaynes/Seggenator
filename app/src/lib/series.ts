// Numbers pulled from log lines for plotting, without firmware changes: every
// `name=value` or `name: value` pair in a line's text becomes a point in the series `name`,
// at the line's host time.

export interface Point {
  t: number; // host time, seconds since the epoch
  v: number;
  seq: number;
}

const PAIR = /([A-Za-z_][\w.[\]-]*)\s*(?:=|:)\s*(-?(?:\d+\.?\d*|\.\d+)(?:[eE][-+]?\d+)?)(?![\w.])/g;

/** The `name=value` pairs in a line, in order. */
export function extractPairs(text: string): Array<[string, number]> {
  const out: Array<[string, number]> = [];
  PAIR.lastIndex = 0;
  for (let m = PAIR.exec(text); m; m = PAIR.exec(text)) {
    const v = Number(m[2]);
    if (Number.isFinite(v)) out.push([m[1], v]);
  }
  return out;
}

/**
 * The numbers in a structured value, such as a decoded CBOR record, named by their path:
 * `{motor: {rpm: 1200}}` gives `motor.rpm`. Looks at most three levels deep.
 */
export function valuePairs(value: unknown, prefix = "", depth = 0): Array<[string, number]> {
  if (typeof value === "number") return Number.isFinite(value) && prefix ? [[prefix, value]] : [];
  if (typeof value === "boolean") return prefix ? [[prefix, value ? 1 : 0]] : [];
  if (!value || typeof value !== "object" || depth >= 3) return [];
  const out: Array<[string, number]> = [];
  const entries = Array.isArray(value) ? value.map((v, i) => [String(i), v] as const) : Object.entries(value);
  for (const [k, v] of entries) out.push(...valuePairs(v, prefix ? `${prefix}.${k}` : k, depth + 1));
  return out;
}

/** Series by name, kept in time order, each capped at `limit` points. */
export class SeriesSet {
  readonly series = new Map<string, Point[]>();
  private version = 0;

  constructor(private readonly limit = 50_000) {}

  get changed() {
    return this.version;
  }

  add(text: string, tUs: number, seq: number) {
    this.addPairs(extractPairs(text), tUs, seq);
  }

  addPairs(pairs: Array<[string, number]>, tUs: number, seq: number) {
    if (pairs.length === 0) return;
    for (const [name, v] of pairs) {
      let s = this.series.get(name);
      if (!s) {
        s = [];
        this.series.set(name, s);
      }
      s.push({ t: tUs / 1e6, v, seq });
      if (s.length > this.limit * 1.2) s.splice(0, s.length - this.limit);
    }
    this.version++;
  }

  clear() {
    this.series.clear();
    this.version++;
  }

  names(): Array<{ name: string; count: number; last: number }> {
    return [...this.series.entries()]
      .map(([name, pts]) => ({ name, count: pts.length, last: pts[pts.length - 1]?.v ?? 0 }))
      .sort((a, b) => b.count - a.count || a.name.localeCompare(b.name));
  }
}
