import { describe, expect, it } from "vitest";
import { channelNames } from "./format";

describe("channelNames", () => {
  it("indexes names by channel number", () => {
    expect(channelNames([{ index: 0, name: "Terminal" }, { index: 1, name: "Telemetry" }])).toEqual(["Terminal", "Telemetry"]);
    expect(channelNames([{ index: 0, name: "Terminal" }, { index: 2, name: null }])).toEqual(["Terminal", "", ""]);
    expect(channelNames(undefined)).toEqual([]);
  });
});
