// Colour scheme: follows the system unless the person pins light or dark. The choice lives
// in localStorage and in <meta name="color-scheme">, which the stylesheet maps to the
// color-scheme property (public/theme.js applies it before first paint).

import { create } from "zustand";

type Scheme = "light" | "dark";

const KEY = "color-scheme";
const media = window.matchMedia("(prefers-color-scheme: dark)");

function stored(): Scheme | null {
  try {
    const v = localStorage.getItem(KEY);
    return v === "light" || v === "dark" ? v : null;
  } catch {
    return null;
  }
}

function system(): Scheme {
  return media.matches ? "dark" : "light";
}

function apply(pinned: Scheme | null) {
  const meta = document.querySelector<HTMLMetaElement>('meta[name="color-scheme"]');
  if (meta) meta.content = pinned ?? "light dark";
}

export const useTheme = create<{ pinned: Scheme | null; resolved: Scheme; toggle(): void }>((set, get) => ({
  pinned: stored(),
  resolved: stored() ?? system(),
  toggle() {
    // Switch to the opposite of what is on screen. Landing on the system's own scheme
    // means following the system again, rather than pinning a copy of it.
    const target: Scheme = get().resolved === "dark" ? "light" : "dark";
    const pinned = target === system() ? null : target;
    try {
      if (pinned) localStorage.setItem(KEY, pinned);
      else localStorage.removeItem(KEY);
    } catch {
      // Storage can be blocked; the scheme still applies for this page.
    }
    apply(pinned);
    set({ pinned, resolved: target });
  },
}));

media.addEventListener("change", () => {
  const { pinned } = useTheme.getState();
  if (!pinned) useTheme.setState({ resolved: system() });
});

window.addEventListener("storage", (e) => {
  if (e.key !== KEY) return;
  const pinned = stored();
  apply(pinned);
  useTheme.setState({ pinned, resolved: pinned ?? system() });
});
