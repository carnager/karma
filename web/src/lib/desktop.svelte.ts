// Notifications outside the page, for when nobody looks at it. A choice of
// this browser, and only possible on https or this machine.

const KEY = "karma.notifications";

function load(): boolean {
  try {
    return localStorage.getItem(KEY) === "on";
  } catch {
    return false;
  }
}

class Desktop {
  /** Whether the browser can show them at all. */
  readonly possible = typeof Notification !== "undefined" && window.isSecureContext;
  on = $state(load() && this.possible && Notification.permission === "granted");

  /** Returns whether they're on now; the browser may have to ask first. */
  async set(on: boolean): Promise<boolean> {
    if (on && this.possible) {
      const permission = await Notification.requestPermission();
      this.on = permission === "granted";
    } else {
      this.on = false;
    }
    try {
      if (this.on) localStorage.setItem(KEY, "on");
      else localStorage.removeItem(KEY);
    } catch {
      // Private mode: the choice lasts until the page closes.
    }
    return this.on;
  }

  /** Shows one unless someone is looking. `tag` keeps tabs from repeating it. */
  show(title: string, body: string, href: string, tag: string): void {
    if (!this.on || document.hasFocus()) return;
    try {
      const shown = new Notification(title, { body, tag, icon: "/favicon.svg" });
      shown.onclick = () => {
        window.focus();
        location.hash = href;
        shown.close();
      };
    } catch {
      // Some browsers only allow them from service workers.
    }
  }
}

export const desktop = new Desktop();
