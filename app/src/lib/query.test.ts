import { describe, expect, it } from "vitest";
import { parseQuery, tokenize, type QueryLine } from "./query";

const base: QueryLine = { seq: 1, channel: 0, host_time_us: 1_000_000_000, text: "", kind: "text" };
const ctx = { nowUs: 1_000_010_000_000, firstUs: 1_000_000_000 };

function line(p: Partial<QueryLine>): QueryLine {
  return { ...base, ...p };
}

function m(q: string, l: Partial<QueryLine>) {
  return parseQuery(q).matches(line(l), ctx);
}

describe("tokenize", () => {
  it("keeps phrases and regexes whole", () => {
    expect(tokenize('level>=warn "motor stall" /time out/i -/ok/ mod:"a b"')).toEqual([
      "level>=warn",
      '"motor stall"',
      "/time out/i",
      "-/ok/",
      'mod:"a b"',
    ]);
  });
});

describe("parseQuery", () => {
  it("matches levels by comparison and by list", () => {
    expect(m("level>=warn", { level: "error" })).toBe(true);
    expect(m("level>=warn", { level: "info" })).toBe(false);
    expect(m("level>=warn", {})).toBe(false);
    expect(m("level:info,debug", { level: "debug" })).toBe(true);
    expect(m("lvl<info", { level: "trace" })).toBe(true);
  });

  it("matches modules with wildcards, channels and kinds", () => {
    expect(m("module:i2c*", { module: "i2c_bus" })).toBe(true);
    expect(m("mod:motor,pid", { module: "pid" })).toBe(true);
    expect(m("mod:motor", { module: "pid" })).toBe(false);
    expect(m("ch:1,2", { channel: 2 })).toBe(true);
    expect(m("channel:0", { channel: 2 })).toBe(false);
    expect(m("kind:gap", { kind: "gap" })).toBe(true);
  });

  it("matches words, phrases and regexes, ignoring case for words", () => {
    expect(m("TIMEOUT", { text: "i2c timeout on bus 1" })).toBe(true);
    expect(m('"on bus"', { text: "i2c timeout on bus 1" })).toBe(true);
    expect(m("/bus \\d/", { text: "i2c timeout on bus 1" })).toBe(true);
    expect(m("/BUS/", { text: "bus" })).toBe(false);
    expect(m("/BUS/i", { text: "bus" })).toBe(true);
    expect(m("motor", { text: "x", module: "motor" })).toBe(true);
  });

  it("negates and joins with or, which binds tighter than spaces", () => {
    expect(m("-ok", { text: "all ok" })).toBe(false);
    expect(m("!/ok/", { text: "fail" })).toBe(true);
    const q = "ch:0 level:error or /timeout/";
    expect(m(q, { channel: 0, level: "error" })).toBe(true);
    expect(m(q, { channel: 0, text: "timeout" })).toBe(true);
    expect(m(q, { channel: 1, level: "error" })).toBe(false);
  });

  it("matches times relative to now and to the first line", () => {
    expect(m("last:30s", { host_time_us: ctx.nowUs - 10_000_000 })).toBe(true);
    expect(m("since:-30s", { host_time_us: ctx.nowUs - 40_000_000 })).toBe(false);
    expect(m("since:+1s", { host_time_us: ctx.firstUs + 2_000_000 })).toBe(true);
    expect(m("until:+1s", { host_time_us: ctx.firstUs + 2_000_000 })).toBe(false);
  });

  it("matches sequence numbers", () => {
    expect(m("seq>=5", { seq: 5 })).toBe(true);
    expect(m("seq:3..4", { seq: 5 })).toBe(false);
    expect(m("from:2", { seq: 5 })).toBe(true);
  });

  it("sends anchored queries to the server", () => {
    expect(parseQuery("around:fault,2s").needsServer).toBe(true);
    expect(parseQuery("level>=warn").needsServer).toBe(false);
  });

  it("reports bad terms", () => {
    expect(() => parseQuery("level>=loud")).toThrow(/not a level/);
    expect(() => parseQuery("/(/")).toThrow(/bad regex/);
    expect(() => parseQuery("a or")).toThrow(/or/);
  });

  it("collects highlights for words and regexes but not negated terms", () => {
    const q = parseQuery("motor /t\\w+/ -idle");
    expect(q.highlights.map((r) => r.source)).toEqual(["motor", "t\\w+"]);
  });
});
