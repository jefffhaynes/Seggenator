// Lookups in ascending arrays of numbers, such as the console's visible row indices.

/**
 * The position of `value` in `sorted`, an ascending array, or -1. The console's visible
 * rows and search hits are both ascending, and can hold a few hundred thousand entries,
 * so lookups made on every frame use a binary search rather than a scan or a copy.
 */
export function indexOfSorted(sorted: readonly number[], value: number): number {
  let lo = 0;
  let hi = sorted.length - 1;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    const v = sorted[mid];
    if (v === value) return mid;
    if (v < value) lo = mid + 1;
    else hi = mid - 1;
  }
  return -1;
}

/** How many entries of `sorted`, an ascending array, are less than `value`. */
export function countBelow(sorted: readonly number[], value: number): number {
  let lo = 0;
  let hi = sorted.length;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (sorted[mid] < value) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}
