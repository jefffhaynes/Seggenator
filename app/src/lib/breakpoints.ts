import type { BreakpointInfo } from "../api/generated";

/**
 * The breakpoints of a source file, as line number to breakpoint id. `file` is the name
 * the server gives in a location: the shortest one no other source file shares, such as
 * "main.c", or "heater/pid.c" when there is also a "motor/pid.c".
 */
export function breakpointLines(breakpoints: readonly BreakpointInfo[], file: string | undefined): Map<number, string> {
  const lines = new Map<number, string>();
  if (!file) return lines;
  for (const b of breakpoints) {
    if (b.location.file === file && b.location.line) lines.set(b.location.line, b.breakpoint);
  }
  return lines;
}
