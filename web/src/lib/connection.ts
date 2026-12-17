import type { Status } from "./types";

/** The daemon's connection for display. */
export function connectionView(status: Status | null, socket: string) {
  const connection = status?.connection;
  const view = (dot: string, text: string, action?: string, detail?: string) => ({
    dot,
    text,
    action,
    detail,
    online: connection?.state === "connected" || connection?.state === "connecting",
  });
  if (socket !== "open") return view("bg-muted", "Daemon unreachable");
  switch (connection?.state) {
    case "connected":
      return view("bg-ok", "Online", "Go offline");
    case "connecting":
      return view("bg-warn animate-pulse", "Connecting…", "Go offline");
    case "offline":
      return view("bg-muted", "Offline", "Go online");
    case "logged_in_elsewhere":
      return view("bg-err", "Logged in elsewhere", "Take back");
    case "disconnected":
      return view("bg-err", "Disconnected", "Reconnect", connection.reason);
    default:
      return view("bg-muted", "…");
  }
}
