import { describe, expect, it } from "vitest";
import { indexOfSorted } from "./sorted";

describe("indexOfSorted", () => {
  it("finds values in an ascending array", () => {
    const a = [2, 3, 5, 8, 13, 21];
    a.forEach((v, i) => expect(indexOfSorted(a, v)).toBe(i));
  });

  it("returns -1 for values that are not there", () => {
    expect(indexOfSorted([2, 3, 5], 4)).toBe(-1);
    expect(indexOfSorted([2, 3, 5], 1)).toBe(-1);
    expect(indexOfSorted([2, 3, 5], 9)).toBe(-1);
    expect(indexOfSorted([], 0)).toBe(-1);
  });
});
