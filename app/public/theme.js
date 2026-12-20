// Applies a pinned colour scheme before the first paint. Loaded as a classic, blocking
// script right after <meta name="color-scheme">; src/theme.ts handles changes later.
try {
  document.querySelector('meta[name="color-scheme"]').content = localStorage.getItem("color-scheme") ?? "light dark";
} catch {
  // Storage can be blocked; the page then follows the system scheme.
}
