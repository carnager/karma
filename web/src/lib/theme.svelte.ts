// Light, dark, or whatever the system uses. index.html applies the saved
// choice before the first paint.

export type Theme = "system" | "light" | "dark";

const KEY = "karma.theme";

function load(): Theme {
  try {
    const saved = localStorage.getItem(KEY);
    return saved === "light" || saved === "dark" ? saved : "system";
  } catch {
    return "system";
  }
}

class ThemeChoice {
  current = $state<Theme>(load());

  set(theme: Theme): void {
    this.current = theme;
    if (theme === "system") delete document.documentElement.dataset.theme;
    else document.documentElement.dataset.theme = theme;
    try {
      if (theme === "system") localStorage.removeItem(KEY);
      else localStorage.setItem(KEY, theme);
    } catch {
      // Private mode: the choice lasts until the page closes.
    }
  }
}

export const theme = new ThemeChoice();
