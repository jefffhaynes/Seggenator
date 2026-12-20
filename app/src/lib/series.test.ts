import { describe, expect, it } from "vitest";
import { SeriesSet, extractPairs, valuePairs } from "./series";

describe("extractPairs", () => {
  it("finds name=value and name: value pairs", () => {
    expect(extractPairs("rpm=1200 temp: 41.5 duty=-0.25 err=1e-3")).toEqual([
      ["rpm", 1200],
      ["temp", 41.5],
      ["duty", -0.25],
      ["err", 0.001],
    ]);
  });

  it("ignores times, versions and words", () => {
    expect(extractPairs("at 12:30:01 version=1.2.3 state=RUN")).toEqual([]);
    expect(extractPairs("adc[3]=512 motor.speed=10")).toEqual([
      ["adc[3]", 512],
      ["motor.speed", 10],
    ]);
  });
});

describe("SeriesSet", () => {
  it("collects points per name and caps them", () => {
    const s = new SeriesSet(10);
    for (let i = 0; i < 30; i++) s.add(`rpm=${i}`, i * 1e6, i);
    const rpm = s.series.get("rpm")!;
    expect(rpm.v.length).toBeLessThanOrEqual(12);
    expect(rpm.t.length).toBe(rpm.v.length);
    expect(rpm.seq.length).toBe(rpm.v.length);
    expect(rpm.v[rpm.v.length - 1]).toBe(29);
    expect(rpm.t[rpm.t.length - 1]).toBe(29);
    expect(rpm.seq[rpm.seq.length - 1]).toBe(29);
    expect(s.names()[0].name).toBe("rpm");
  });
});

describe("valuePairs", () => {
  it("names the numbers in a structured value by their path", () => {
    expect(valuePairs({ rpm: 1200, motor: { temp: 41.5, ok: true }, label: "x", v: [1, 2] })).toEqual([
      ["rpm", 1200],
      ["motor.temp", 41.5],
      ["motor.ok", 1],
      ["v.0", 1],
      ["v.1", 2],
    ]);
    expect(valuePairs(7)).toEqual([]);
  });
});
