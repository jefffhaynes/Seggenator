// Sizes of the panes of a split view.

/**
 * The sizes for as many panes as `initial` has: the saved ones (JSON, as the split view
 * stores them) when they are for that many panes, or else `initial`.
 */
export function paneSizes(saved: string | null, initial: number[]): number[] {
  try {
    const sizes: unknown = JSON.parse(saved ?? "null");
    if (Array.isArray(sizes) && sizes.length === initial.length && sizes.every((s) => typeof s === "number" && s > 0)) {
      return sizes as number[];
    }
  } catch {
    // Not sizes: use the initial ones.
  }
  return initial;
}
