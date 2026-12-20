// Formatting for times, addresses and values shown in the app.

export type TimeMode = "clock" | "relative" | "delta";

function pad(n: number, w = 2) {
  return String(n).padStart(w, "0");
}

/** 14:03:22.481 in local time. */
export function clockTime(us: number): string {
  const d = new Date(us / 1000);
  return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}.${pad(d.getMilliseconds(), 3)}`;
}

/** Seconds with sign and three decimals, such as +12.345 s. */
export function relativeTime(us: number, originUs: number): string {
  const s = (us - originUs) / 1e6;
  return `${s >= 0 ? "+" : "−"}${Math.abs(s).toFixed(3)}`;
}

/** A gap between lines: 820 µs, 12.4 ms, 3.20 s. */
export function duration(us: number): string {
  const a = Math.abs(us);
  if (a < 1000) return `${Math.round(us)} µs`;
  if (a < 1e6) return `${(us / 1000).toFixed(a < 1e4 ? 2 : 1)} ms`;
  if (a < 60e6) return `${(us / 1e6).toFixed(2)} s`;
  const m = Math.floor(a / 60e6);
  return `${m} min ${Math.round((a - m * 60e6) / 1e6)} s`;
}

export function formatTime(mode: TimeMode, us: number, originUs: number, prevUs?: number): string {
  switch (mode) {
    case "clock":
      return clockTime(us);
    case "relative":
      return relativeTime(us, originUs);
    case "delta":
      return prevUs === undefined ? "" : `+${duration(us - prevUs)}`;
  }
}

/** A value of the API's Addr or Word type as a number. */
export function toNumber(v: string | number | null | undefined): number | undefined {
  if (v === null || v === undefined) return undefined;
  if (typeof v === "number") return v;
  const n = v.startsWith("0x") || v.startsWith("0X") ? Number.parseInt(v.slice(2), 16) : Number(v);
  return Number.isFinite(n) ? n : undefined;
}

/** 0x2000_0100 style hex, eight digits. */
export function hex32(v: string | number | null | undefined): string {
  const n = toNumber(v);
  if (n === undefined) return String(v ?? "");
  return `0x${(n >>> 0).toString(16).toUpperCase().padStart(8, "0")}`;
}

export function hex8(n: number): string {
  return n.toString(16).toUpperCase().padStart(2, "0");
}

/** Parses what a person types as a number: 0x1F, 31, 0b11111, -4. */
export function parseNumber(text: string): number | undefined {
  const t = text.trim().replace(/_/g, "");
  if (/^-?0x[0-9a-f]+$/i.test(t)) return Number.parseInt(t, 16);
  if (/^0b[01]+$/i.test(t)) return Number.parseInt(t.slice(2), 2);
  if (/^-?\d+(\.\d+)?$/.test(t)) return Number(t);
  return undefined;
}

export function plural(n: number, one: string, many = `${one}s`) {
  return `${n.toLocaleString()} ${n === 1 ? one : many}`;
}

export function location(loc?: { function?: string | null; file?: string | null; line?: number | null; address?: string | number } | null): string {
  if (!loc) return "";
  const where = loc.file && loc.line ? `${loc.file}:${loc.line}` : "";
  if (loc.function && where) return `${loc.function} · ${where}`;
  if (loc.function) return loc.function;
  if (where) return where;
  return loc.address !== undefined ? hex32(loc.address) : "";
}

/**
 * Channel names indexed by channel number, from session.status's channel list, whose
 * entries read like "0 (Terminal)". Entries in another shape are taken as names in order.
 */
export function channelNames(list: readonly string[] | undefined): string[] {
  const out: string[] = [];
  (list ?? []).forEach((entry, i) => {
    const m = /^(\d+)\s*(?:\((.*)\))?$/.exec(entry.trim());
    if (m) out[Number(m[1])] = m[2] ?? "";
    else out[i] = entry;
  });
  for (let i = 0; i < out.length; i++) out[i] ??= "";
  return out;
}
