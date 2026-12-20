import { describe, expect, it } from "vitest";
import { ago, byteSize, channelNames } from "./format";

describe("channelNames", () => {
  it("indexes names by channel number", () => {
    expect(channelNames([{ index: 0, name: "Terminal" }, { index: 1, name: "Telemetry" }])).toEqual(["Terminal", "Telemetry"]);
    expect(channelNames([{ index: 0, name: "Terminal" }, { index: 2, name: null }])).toEqual(["Terminal", "", ""]);
    expect(channelNames(undefined)).toEqual([]);
  });
});

describe("byteSize", () => {
  it("uses the largest unit that keeps the number readable", () => {
    expect(byteSize(812)).toBe("812 B");
    expect(byteSize(49_357)).toBe("48.2 KB");
    expect(byteSize(421_888)).toBe("412 KB");
    expect(byteSize(1_363_149)).toBe("1.3 MB");
  });
});

describe("ago", () => {
  it("rounds to the unit a person would say", () => {
    const now = 1_700_000_000_000;
    expect(ago(now - 3_000, now)).toBe("just now");
    expect(ago(now - 42_000, now)).toBe("42 s ago");
    expect(ago(now - 5 * 60_000, now)).toBe("5 min ago");
    expect(ago(now - 3 * 3_600_000, now)).toBe("3 h ago");
    expect(ago(now + 5_000, now)).toBe("just now");
  });
});
