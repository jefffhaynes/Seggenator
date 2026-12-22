// The RTT query language, evaluated in the app over the lines it holds, so filtering a live
// console is instant. It follows the syntax of the server's rtt.query (the dseg_rtt::query
// module): terms separated by spaces must all match, `-` or `!` negates a term, and `or`
// (or `|`) between two terms matches either.
//
// Terms that need the whole recording (before:, after:, around:, limit:, tail:) are not
// evaluated here; `needsServer` tells the caller to send the query to rtt.query instead.

export interface QueryLine {
  seq: number;
  channel: number;
  host_time_us: number;
  level?: string | null;
  module?: string | null;
  text: string;
  terminal?: number | null;
  kind: string;
}

export interface QueryContext {
  /** "Now" for relative times, in microseconds since the epoch. */
  nowUs: number;
  /** Host time of the first line held, for `since:+12s`. */
  firstUs: number;
}

export interface Query {
  /** The query as typed. */
  source: string;
  /** Whether the query has no terms. */
  empty: boolean;
  matches(line: QueryLine, ctx: QueryContext): boolean;
  /** Terms the app cannot evaluate locally; run the query on the server. */
  needsServer: boolean;
  /** Plain words and regexes, for highlighting matches in the text. */
  highlights: RegExp[];
}

export class QueryError extends Error {}

export const LEVELS = ["trace", "debug", "info", "warn", "error"] as const;
export type Level = (typeof LEVELS)[number];

export function levelRank(level: string | null | undefined): number {
  if (!level) return -1;
  const i = LEVELS.indexOf(level.toLowerCase() as Level);
  if (i >= 0) return i;
  if (level === "warning") return 3;
  if (level === "err") return 4;
  return -1;
}

type Pred = (line: QueryLine, ctx: QueryContext) => boolean;

const SERVER_ONLY = new Set(["before", "after", "around", "limit", "tail"]);

/** Splits a query into tokens, keeping "quoted phrases" and /regexes/ whole. */
export function tokenize(src: string): string[] {
  const tokens: string[] = [];
  let i = 0;
  while (i < src.length) {
    while (i < src.length && /\s/.test(src[i])) i++;
    if (i >= src.length) break;
    let start = i;
    let neg = "";
    if ((src[i] === "-" || src[i] === "!") && i + 1 < src.length && /["/]/.test(src[i + 1])) {
      neg = src[i];
      i++;
      start = i;
    }
    if (src[i] === '"') {
      const end = src.indexOf('"', i + 1);
      const close = end < 0 ? src.length : end;
      tokens.push(neg + src.slice(start, close + 1));
      i = close + 1;
      continue;
    }
    if (src[i] === "/") {
      let j = i + 1;
      while (j < src.length && src[j] !== "/") j += src[j] === "\\" ? 2 : 1;
      j++;
      while (j < src.length && /[a-z]/.test(src[j])) j++;
      tokens.push(neg + src.slice(start, j));
      i = j;
      continue;
    }
    while (i < src.length && !/\s/.test(src[i])) {
      // A key:"quoted value" keeps its spaces.
      if (src[i] === '"') {
        const end = src.indexOf('"', i + 1);
        i = end < 0 ? src.length : end + 1;
      } else i++;
    }
    tokens.push(src.slice(start, i));
  }
  return tokens;
}

export function parseDuration(text: string): number {
  const m = /^(\d+(?:\.\d+)?)(us|µs|ms|s|m|min|h)?$/.exec(text.trim());
  if (!m) throw new QueryError(`"${text}" is not a duration such as 10s, 500ms or 2m`);
  const n = Number(m[1]);
  const unit = m[2] ?? "s";
  const us = { us: 1, µs: 1, ms: 1e3, s: 1e6, m: 60e6, min: 60e6, h: 3600e6 }[unit]!;
  return n * us;
}

function parseRegex(token: string): RegExp {
  const m = /^\/(.*)\/([a-z]*)$/.exec(token);
  if (!m) throw new QueryError(`"${token}" is not a /regex/`);
  try {
    return new RegExp(m[1], m[2].replace(/[^ims]/g, ""));
  } catch (e) {
    throw new QueryError(`bad regex ${token}: ${(e as Error).message}`);
  }
}

function wildcard(pattern: string): RegExp {
  const escaped = pattern.replace(/[.+?^${}()|[\]\\]/g, "\\$&").replace(/\*/g, ".*");
  return new RegExp(`^${escaped}$`, "i");
}

function unquote(s: string) {
  return s.length >= 2 && s.startsWith('"') && s.endsWith('"') ? s.slice(1, -1) : s;
}

function numberList(value: string, what: string): number[] {
  return value.split(",").map((v) => {
    const n = Number(v);
    if (!Number.isInteger(n)) throw new QueryError(`"${v}" is not a ${what} number`);
    return n;
  });
}

type Cmp = "<" | "<=" | "=" | ">=" | ">";

function compare(a: number, cmp: Cmp, b: number) {
  switch (cmp) {
    case "<":
      return a < b;
    case "<=":
      return a <= b;
    case "=":
      return a === b;
    case ">=":
      return a >= b;
    case ">":
      return a > b;
  }
}

/** A time spec resolved against the context: absolute microseconds. */
function timeSpec(value: string): (ctx: QueryContext) => number {
  const v = value.trim();
  if (v.startsWith("-")) {
    const d = parseDuration(v.slice(1));
    return (ctx) => ctx.nowUs - d;
  }
  if (v.startsWith("+")) {
    const d = parseDuration(v.slice(1));
    return (ctx) => ctx.firstUs + d;
  }
  const tod = /^(\d{1,2}):(\d{2})(?::(\d{2})(?:\.(\d+))?)?$/.exec(v);
  if (tod) {
    return (ctx) => {
      const d = new Date(ctx.nowUs / 1000);
      d.setHours(Number(tod[1]), Number(tod[2]), Number(tod[3] ?? 0), Number((tod[4] ?? "0").padEnd(3, "0").slice(0, 3)));
      return d.getTime() * 1000;
    };
  }
  const abs = Date.parse(v);
  if (!Number.isNaN(abs)) return () => abs * 1000;
  throw new QueryError(`"${value}" is not a time such as -10s, +12.5s, 02:31:00 or an RFC 3339 time`);
}

function term(token: string, highlights: RegExp[], server: { needed: boolean }): Pred {
  let neg = false;
  let t = token;
  if ((t.startsWith("-") || t.startsWith("!")) && t.length > 1) {
    neg = true;
    t = t.slice(1);
  }
  const pred = positive(t, neg ? [] : highlights, server);
  return neg ? (l, c) => !pred(l, c) : pred;
}

function positive(t: string, highlights: RegExp[], server: { needed: boolean }): Pred {
  if (t.startsWith("/")) {
    const re = parseRegex(t);
    highlights.push(new RegExp(re.source, re.flags.includes("i") ? "gi" : "g"));
    return (l) => re.test(l.text);
  }
  if (t.startsWith('"')) {
    const phrase = unquote(t).toLowerCase();
    if (phrase) highlights.push(new RegExp(escapeRe(phrase), "gi"));
    return (l) => l.text.toLowerCase().includes(phrase) || (l.module ?? "").toLowerCase().includes(phrase);
  }
  const level = /^(level|lvl)(>=|<=|>|<|=|:)(.+)$/.exec(t);
  if (level) {
    const cmp = (level[2] === ":" ? "=" : level[2]) as Cmp;
    const ranks = level[3].split(",").map((v) => {
      const r = levelRank(v);
      if (r < 0) throw new QueryError(`"${v}" is not a level: trace, debug, info, warn or error`);
      return r;
    });
    if (cmp === "=") return (l) => ranks.includes(levelRank(l.level));
    return (l) => {
      const r = levelRank(l.level);
      return r >= 0 && compare(r, cmp, ranks[0]);
    };
  }
  const seq = /^seq(>=|<=|>|<|=|:)(.+)$/.exec(t);
  if (seq) {
    const range = /^(\d+)\.\.(\d+)$/.exec(seq[2]);
    if (range) {
      const [a, b] = [Number(range[1]), Number(range[2])];
      return (l) => l.seq >= a && l.seq <= b;
    }
    const n = Number(seq[2]);
    if (!Number.isInteger(n)) throw new QueryError(`"${seq[2]}" is not a sequence number`);
    const cmp = (seq[1] === ":" ? "=" : seq[1]) as Cmp;
    return (l) => compare(l.seq, cmp, n);
  }
  const colon = t.indexOf(":");
  if (colon > 0) {
    const key = t.slice(0, colon).toLowerCase();
    const value = unquote(t.slice(colon + 1));
    switch (key) {
      case "module":
      case "mod": {
        const pats = value.split(",").map(wildcard);
        return (l) => !!l.module && pats.some((p) => p.test(l.module!));
      }
      case "ch":
      case "channel": {
        const chans = numberList(value, "channel");
        return (l) => chans.includes(l.channel);
      }
      case "term": {
        const terms = numberList(value, "terminal");
        return (l) => terms.includes(l.terminal ?? 0);
      }
      case "kind": {
        const kinds = value.toLowerCase().split(",");
        return (l) => kinds.includes(l.kind);
      }
      case "re": {
        const re = parseRegex(`/${value}/`);
        highlights.push(new RegExp(re.source, "g"));
        return (l) => re.test(l.text);
      }
      case "since": {
        const at = timeSpec(value);
        return (l, c) => l.host_time_us >= at(c);
      }
      case "until": {
        const at = timeSpec(value);
        return (l, c) => l.host_time_us <= at(c);
      }
      case "last": {
        const d = parseDuration(value);
        return (l, c) => l.host_time_us >= c.nowUs - d;
      }
      case "from": {
        const n = Number(value);
        if (!Number.isInteger(n)) throw new QueryError(`"${value}" is not a sequence number`);
        return (l) => l.seq >= n;
      }
      default:
        if (SERVER_ONLY.has(key)) {
          server.needed = true;
          return () => true;
        }
    }
  }
  const word = t.toLowerCase();
  highlights.push(new RegExp(escapeRe(word), "gi"));
  return (l) => l.text.toLowerCase().includes(word) || (l.module ?? "").toLowerCase().includes(word);
}

export function escapeRe(s: string) {
  return s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

/** Parses a query. Throws QueryError with a message that names the bad term. */
export function parseQuery(source: string): Query {
  const tokens = tokenize(source);
  const highlights: RegExp[] = [];
  const server = { needed: false };
  const groups: Pred[][] = [];
  let joinNext = false;
  for (const token of tokens) {
    if (token === "or" || token === "|" || token === "OR") {
      if (groups.length === 0) throw new QueryError(`"${token}" needs a term on each side`);
      joinNext = true;
      continue;
    }
    const pred = term(token, highlights, server);
    if (joinNext) groups[groups.length - 1].push(pred);
    else groups.push([pred]);
    joinNext = false;
  }
  if (joinNext) throw new QueryError(`"or" needs a term on each side`);
  return {
    source,
    empty: groups.length === 0,
    needsServer: server.needed,
    highlights,
    matches: (line, ctx) => groups.every((alts) => alts.some((p) => p(line, ctx))),
  };
}

/** A query, or the error from parsing it. */
export function tryParseQuery(source: string): { query?: Query; error?: string } {
  try {
    return { query: parseQuery(source) };
  } catch (e) {
    return { error: (e as Error).message };
  }
}
