import { describe, expect, it } from "vitest";
import { paneSizes } from "./split";

describe("paneSizes", () => {
  it("uses the saved sizes only for the number of panes they were saved for", () => {
    expect(paneSizes("[0.6,0.4]", [0.7, 0.3])).toEqual([0.6, 0.4]);
    expect(paneSizes("[1]", [0.7, 0.3])).toEqual([0.7, 0.3]);
    expect(paneSizes("[0.6,0.4]", [1])).toEqual([1]);
  });

  it("falls back to the initial sizes when nothing usable is saved", () => {
    expect(paneSizes(null, [0.7, 0.3])).toEqual([0.7, 0.3]);
    expect(paneSizes("not json", [0.7, 0.3])).toEqual([0.7, 0.3]);
    expect(paneSizes("[null,1]", [0.7, 0.3])).toEqual([0.7, 0.3]);
  });
});
