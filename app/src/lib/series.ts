// Numbers pulled from log lines for plotting, without firmware changes: every
// `name=value` or `name: value` pair in a line's text becomes a point in the series `name`,
// at the line's host time.

/**
 * One series' points as parallel columns, oldest first. A chart takes `t` and `v` as they
 * are, so drawing a frame never copies a series.
 */
export interface Series {
  /** Host time of each point, in seconds since the epoch. */
  t: number[];
  v: number[];
  /** Sequence number of the line each point came from. */
  seq: number[];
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
  readonly series = new Map<string, Series>();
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
        s = { t: [], v: [], seq: [] };
        this.series.set(name, s);
      }
      s.t.push(tUs / 1e6);
      s.v.push(v);
      s.seq.push(seq);
      if (s.t.length > this.limit * 1.2) {
        const drop = s.t.length - this.limit;
        s.t.splice(0, drop);
        s.v.splice(0, drop);
        s.seq.splice(0, drop);
      }
    }
    this.version++;
  }

  clear() {
    this.series.clear();
    this.version++;
  }

  names(): Array<{ name: string; count: number; last: number }> {
    return [...this.series.entries()]
      .map(([name, s]) => ({ name, count: s.v.length, last: s.v[s.v.length - 1] ?? 0 }))
      .sort((a, b) => b.count - a.count || a.name.localeCompare(b.name));
  }
}
