import { describe, expect, it } from "vitest";
import { channelNames } from "./format";

describe("channelNames", () => {
  it("indexes names by channel number", () => {
    expect(channelNames(["0 (Terminal)", "1 (Telemetry-CBOR)"])).toEqual(["Terminal", "Telemetry-CBOR"]);
    expect(channelNames(["0 (Terminal)", "2 (Log)"])).toEqual(["Terminal", "", "Log"]);
    expect(channelNames(["0", "1 (x)"])).toEqual(["", "x"]);
    expect(channelNames(["Terminal"])).toEqual(["Terminal"]);
    expect(channelNames(undefined)).toEqual([]);
  });
});
