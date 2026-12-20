import { describe, expect, it } from "vitest";
import { lookalikePattern, messageText } from "./message";

describe("messageText", () => {
  it("drops the prefix that the level and module columns show", () => {
    expect(messageText({ text: "[00:00:01.234,567] <err> i2c: timeout", level: "error", module: "i2c", target_time: "00:00:01.234,567" })).toBe("timeout");
    expect(messageText({ text: "<wrn> net: slow", level: "warn", module: "net" })).toBe("slow");
    expect(messageText({ text: "E (1234) wifi: gone", level: "error", module: "wifi", target_time: "1234" })).toBe("gone");
    expect(messageText({ text: "[2026-12-20T02:31:07Z WARN  app::motor] stall", level: "warn", module: "app::motor" })).toBe("stall");
    expect(messageText({ text: "[ERROR] motor: stall", level: "error", module: "motor" })).toBe("stall");
    expect(messageText({ text: "[W] [motor] stall", level: "warn", module: "motor" })).toBe("stall");
    expect(messageText({ text: "[ 12.5] [INF] boot", level: "info", target_time: "12.5" })).toBe("boot");
    expect(messageText({ text: "ERROR motor: stall", level: "error", module: "motor" })).toBe("stall");
    expect(messageText({ text: "Warning: low battery", level: "warn" })).toBe("low battery");
    expect(messageText({ text: "0.512 INFO  boot done", level: "info", target_time: "0.512" })).toBe("boot done");
  });

  it("keeps lines it does not recognise whole", () => {
    expect(messageText({ text: "rpm=1200 temp=36.5" })).toBe("rpm=1200 temp=36.5");
    expect(messageText({ text: "stall detected", level: "error" })).toBe("stall detected");
    expect(messageText({ text: "<err> i2c: ", level: "error", module: "i2c" })).toBe("<err> i2c: ");
  });
});

describe("lookalikePattern", () => {
  it("matches the same message with other numbers, without the timestamp", () => {
    const line = { text: "[00:00:01.234,567] <err> motor: stall at 1200 rpm (3.5 A)", level: "error", module: "motor", target_time: "00:00:01.234,567" };
    const re = new RegExp(lookalikePattern(line));
    expect(re.test("[00:09:41.000,001] <err> motor: stall at 1312 rpm (4.25 A)")).toBe(true);
    expect(re.test("[00:09:41.000,001] <err> motor: started at 1312 rpm")).toBe(false);
    expect(re.test("[00:09:41.000,001] <err> pump: stall at 1312 rpm (4.25 A)")).toBe(false);
  });

  it("escapes what regular expressions treat specially", () => {
    const re = new RegExp(lookalikePattern({ text: "assert (x[2] > 0) failed?" }));
    expect(re.test("assert (x[7] > 0) failed?")).toBe(true);
  });
});
