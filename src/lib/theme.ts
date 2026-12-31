// The theme is a saved setting, but settings arrive from the backend after
// the first paint. The last theme applied is kept in localStorage, which
// both windows share, so a window can start in the right colours.

import type { Theme } from "./api";

const STORAGE_KEY = "spectre.theme";

/** The theme used until the saved settings say otherwise. */
export const DEFAULT_THEME: Theme = "dark";

/**
 * Reads a theme from a value that may be anything.
 *
 * @param value - A stored or received value.
 * @returns The theme it names, or the default when it names none.
 */
export function themeFrom(value: unknown): Theme {
  if (value === "light" || value === "dark") {
    return value;
  }
  return DEFAULT_THEME;
}

/**
 * The theme this window last applied, for use before settings have loaded.
 *
 * @returns The remembered theme, or the default on a first run.
 */
export function rememberedTheme(): Theme {
  try {
    return themeFrom(localStorage.getItem(STORAGE_KEY));
  } catch {
    // Storage can be unavailable; the default is still a usable theme.
    return DEFAULT_THEME;
  }
}

/**
 * Switches this window to a theme and remembers it for the next launch.
 *
 * @param theme - The theme to show.
 * @returns Nothing.
 */
export function applyTheme(theme: Theme): void {
  document.documentElement.dataset.theme = theme;
  try {
    localStorage.setItem(STORAGE_KEY, theme);
  } catch {
    // Not remembered: the next launch starts dark until settings load.
  }
}
