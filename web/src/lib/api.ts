// Thin HTTP client for karmad's API.

export const TOKEN_KEY = "karma.token";

export class ApiError extends Error {
  constructor(
    readonly status: number,
    message: string,
  ) {
    super(message);
  }
}

export function loadToken(): string | null {
  try {
    return localStorage.getItem(TOKEN_KEY);
  } catch {
    return null;
  }
}

export function saveToken(token: string | null): void {
  try {
    if (token) localStorage.setItem(TOKEN_KEY, token);
    else localStorage.removeItem(TOKEN_KEY);
  } catch {
    // Private mode: the token lives for this tab only.
  }
}

/**
 * Takes a token from a `#token=…` login link and removes it from the address
 * bar, so it doesn't linger in history or get copied along with the URL.
 */
export function takeTokenFromUrl(): string | null {
  const match = location.hash.match(/^#token=([0-9a-f]+)/i);
  if (!match) return null;
  history.replaceState(null, "", `${location.pathname}${location.search}#/search`);
  return match[1] ?? null;
}

let token: string | null = null;
let onUnauthorized: () => void = () => {};

export function configure(newToken: string | null, unauthorized: () => void): void {
  token = newToken;
  onUnauthorized = unauthorized;
}

export async function request<T>(method: string, path: string, body?: unknown): Promise<T> {
  const headers: Record<string, string> = {};
  if (token) headers["authorization"] = `Bearer ${token}`;
  if (body !== undefined) headers["content-type"] = "application/json";
  const response = await fetch(`/api/v1${path}`, {
    method,
    headers,
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  if (response.status === 401) {
    onUnauthorized();
  }
  if (!response.ok) {
    let message = `${response.status} ${response.statusText}`;
    try {
      const error = (await response.json()) as { error?: string };
      if (error.error) message = error.error;
    } catch {
      // Not JSON; keep the status line.
    }
    throw new ApiError(response.status, message);
  }
  if (response.status === 204 || response.headers.get("content-length") === "0") {
    return undefined as T;
  }
  const text = await response.text();
  return (text ? JSON.parse(text) : undefined) as T;
}

/** Fetches an image; the token goes in a header, so `<img src>` can't. */
export async function requestImage(path: string): Promise<Blob> {
  const response = await fetch(`/api/v1${path}`, {
    headers: token ? { authorization: `Bearer ${token}` } : {},
  });
  if (!response.ok) throw new ApiError(response.status, response.statusText);
  return response.blob();
}

export async function putBytes(path: string, body: Blob): Promise<void> {
  const response = await fetch(`/api/v1${path}`, {
    method: "PUT",
    headers: token ? { authorization: `Bearer ${token}` } : {},
    body,
  });
  if (response.ok) return;
  const error = (await response.json().catch(() => null)) as { error?: string } | null;
  throw new ApiError(
    response.status,
    error?.error ?? (response.status === 413 ? "that file is too big" : response.statusText),
  );
}

export function eventsUrl(): string {
  const scheme = location.protocol === "https:" ? "wss" : "ws";
  return `${scheme}://${location.host}/api/v1/events?token=${encodeURIComponent(token ?? "")}`;
}
