import { describe, expect, it } from "vitest";
import type { BreakpointInfo } from "../api/generated";
import { breakpointLines } from "./breakpoints";

const at = (breakpoint: string, file: string | null, line: number | null) =>
  ({ breakpoint, location: { address: "0x08000100", file, line }, requested: "", hits: 0 }) as BreakpointInfo;

describe("breakpointLines", () => {
  it("shows a breakpoint only in its own file, not in another of the same name", () => {
    const all = [at("bp:1", "motor/pid.c", 3), at("bp:2", "heater/pid.c", 7), at("bp:3", null, null)];
    expect([...breakpointLines(all, "motor/pid.c")]).toEqual([[3, "bp:1"]]);
    expect([...breakpointLines(all, "heater/pid.c")]).toEqual([[7, "bp:2"]]);
    expect(breakpointLines(all, undefined).size).toBe(0);
  });
});
