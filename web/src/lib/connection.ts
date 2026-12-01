import type { Status } from "./types";

/** The daemon's connection for display. */
export function connectionView(status: Status | null, socket: string) {
  const connection = status?.connection;
  const view = (dot: string, text: string, canReconnect = false, detail?: string) => ({
    dot,
    text,
    canReconnect,
    detail,
    action: connection?.state === "logged_in_elsewhere" ? "Take back" : "Reconnect",
  });
  if (socket !== "open") return view("bg-muted", "Daemon unreachable");
  switch (connection?.state) {
    case "connected":
      return view("bg-ok", "Online");
    case "connecting":
      return view("bg-warn animate-pulse", "Connecting…");
    case "logged_in_elsewhere":
      return view("bg-err", "Logged in elsewhere", true);
    case "disconnected":
      return view("bg-err", "Disconnected", true, connection.reason);
    default:
      return view("bg-muted", "…");
  }
}
