// The app's view of the daemon: fetched once, then kept current by the
// WebSocket of events.

import { SvelteMap } from "svelte/reactivity";
import { ApiError, configure, eventsUrl, loadToken, request, requestImage, saveToken } from "./api";
import type {
  DirListing,
  Download,
  Event,
  Removed,
  Search,
  SearchResult,
  SearchResults,
  Settings,
  SettingsUpdate,
  ShareStatus,
  Shares,
  Status,
  Upload,
  UserInfo,
} from "./types";

type SocketState = "connecting" | "open" | "closed";

/** Bytes per second, smoothed over the last few progress updates. */
interface Rate {
  bytes: number;
  at: number;
  perSecond: number;
}

/** Total transfer speeds at one moment. */
export interface Sample {
  /** `Date.now()` */
  at: number;
  down: number;
  up: number;
}

/** How far back the speed history goes. */
export const HISTORY_MS = 120_000;
/** Progress comes every half second; without any for this long it's stalled. */
const STALLED_MS = 5_000;

class Karma {
  token = $state<string | null>(loadToken());
  status = $state<Status | null>(null);
  settings = $state<Settings | null>(null);
  shares = $state<ShareStatus | null>(null);
  socket = $state<SocketState>("closed");
  downloads = new SvelteMap<number, Download>();
  /** Current download speed per transferring download. */
  rates = new SvelteMap<number, number>();
  uploads = new SvelteMap<number, Upload>();
  /** Current upload speed per transferring upload. */
  uploadRates = new SvelteMap<number, number>();
  searches = $state<Search[]>([]);
  /** Results of searches that have been opened. */
  results = new SvelteMap<number, SearchResult[]>();
  /** A short message shown at the bottom of the screen. */
  notice = $state<{ text: string; error: boolean; href?: string } | null>(null);
  /** Current time, ticking every second. */
  now = $state(Date.now());
  /** Total speeds over the last two minutes, oldest first. */
  history = $state.raw<Sample[]>([]);
  downRate = $derived(sum(this.rates.values()));
  upRate = $derived(sum(this.uploadRates.values()));

  #ws: WebSocket | null = null;
  #retry: ReturnType<typeof setTimeout> | null = null;
  #noticeTimer: ReturnType<typeof setTimeout> | null = null;
  #rates = new Map<number, Rate>();
  #uploadRates = new Map<number, Rate>();
  #started = false;
  #sampler: ReturnType<typeof setInterval> | null = null;

  constructor() {
    configure(this.token, () => this.logout());
  }

  login(token: string): void {
    this.token = token.trim();
    saveToken(this.token);
    configure(this.token, () => this.logout());
    this.#started = false;
    void this.start();
  }

  logout(): void {
    this.token = null;
    saveToken(null);
    configure(null, () => {});
    this.#closeSocket();
    if (this.#sampler) clearInterval(this.#sampler);
    this.#sampler = null;
    this.#started = false;
  }

  /** Loads everything and starts listening for events. */
  async start(): Promise<void> {
    if (!this.token || this.#started) return;
    this.#started = true;
    this.#openSocket();
    this.#sampler ??= setInterval(() => this.#sample(), 1000);
    await this.refresh();
  }

  #sample(): void {
    this.now = Date.now();
    dropStalled(this.#rates, this.rates);
    dropStalled(this.#uploadRates, this.uploadRates);
    const kept = this.history.filter((s) => s.at >= this.now - HISTORY_MS);
    this.history = [...kept, { at: this.now, down: this.downRate, up: this.upRate }];
  }

  async refresh(): Promise<void> {
    try {
      const [status, downloads, searches, settings, shares, uploads] = await Promise.all([
        request<Status>("GET", "/status"),
        request<Download[]>("GET", "/downloads"),
        request<Search[]>("GET", "/searches"),
        request<Settings>("GET", "/settings"),
        request<ShareStatus>("GET", "/shares"),
        request<Upload[]>("GET", "/uploads"),
      ]);
      this.uploads.clear();
      for (const u of uploads) this.uploads.set(u.id, u);
      this.status = status;
      this.settings = settings;
      this.shares = shares;
      this.downloads.clear();
      for (const d of downloads) this.downloads.set(d.id, d);
      this.searches = searches;
      // Results we already show may have missed events.
      for (const id of [...this.results.keys()]) void this.loadResults(id);
    } catch (e) {
      if (!(e instanceof ApiError && e.status === 401)) this.fail(e);
    }
  }

  #openSocket(): void {
    this.#closeSocket();
    this.socket = "connecting";
    const ws = new WebSocket(eventsUrl());
    this.#ws = ws;
    let opened = false;
    ws.onopen = () => {
      opened = true;
      this.socket = "open";
    };
    ws.onmessage = (message) => this.#apply(JSON.parse(message.data as string) as Event);
    ws.onclose = () => {
      if (this.#ws !== ws) return;
      this.socket = "closed";
      this.#ws = null;
      if (!this.token) return;
      // Missed events while away: reload on the next connection.
      this.#retry = setTimeout(() => {
        this.#openSocket();
        void this.refresh();
      }, opened ? 1000 : 3000);
    };
  }

  #closeSocket(): void {
    if (this.#retry) clearTimeout(this.#retry);
    this.#retry = null;
    const ws = this.#ws;
    this.#ws = null;
    ws?.close();
    this.socket = "closed";
  }

  #apply(event: Event): void {
    switch (event.type) {
      case "status": {
        const { type: _, ...status } = event;
        this.status = status;
        break;
      }
      case "settings": {
        const { type: _, ...settings } = event;
        this.settings = settings;
        break;
      }
      case "shares": {
        const { type: _, ...shares } = event;
        this.shares = shares;
        break;
      }
      case "download": {
        const { type: _, ...download } = event;
        this.#trackRate(download);
        this.downloads.set(download.id, download);
        break;
      }
      case "upload": {
        const { type: _, ...upload } = event;
        this.#trackUploadRate(upload);
        this.uploads.set(upload.id, upload);
        break;
      }
      case "upload_removed":
        this.uploads.delete(event.id);
        this.uploadRates.delete(event.id);
        this.#uploadRates.delete(event.id);
        break;
      case "download_removed":
        this.downloads.delete(event.id);
        this.rates.delete(event.id);
        this.#rates.delete(event.id);
        break;
      case "search_result": {
        const current = this.results.get(event.search_id);
        if (current) this.results.set(event.search_id, [...current, event.result]);
        this.searches = this.searches.map((s) =>
          s.id === event.search_id
            ? { ...s, responses: s.responses + 1, files: s.files + event.result.files.length }
            : s,
        );
        break;
      }
      case "lagged":
        void this.refresh();
        break;
    }
  }

  #trackRate(download: Download): void {
    trackRate(download.id, download.state, this.#rates, this.rates);
  }

  #trackUploadRate(upload: Upload): void {
    trackRate(upload.id, upload.state, this.#uploadRates, this.uploadRates);
  }

  // --- actions ---

  notify(text: string, error = false, href?: string): void {
    this.notice = { text, error, href };
    if (this.#noticeTimer) clearTimeout(this.#noticeTimer);
    this.#noticeTimer = setTimeout(() => (this.notice = null), error ? 6000 : 3000);
  }

  fail(e: unknown): void {
    this.notify(e instanceof Error ? e.message : String(e), true);
  }

  async reconnect(): Promise<void> {
    try {
      await request("POST", "/connect");
    } catch (e) {
      this.fail(e);
    }
  }

  async search(query: string): Promise<number | null> {
    try {
      const search = await request<Search>("POST", "/searches", { query });
      this.searches = [...this.searches, search];
      this.results.set(search.id, []);
      return search.id;
    } catch (e) {
      this.fail(e);
      return null;
    }
  }

  async loadResults(id: number): Promise<void> {
    try {
      const results = await request<SearchResults>("GET", `/searches/${id}`);
      this.results.set(id, results.results);
      this.searches = this.searches.map((s) => (s.id === id ? results.search : s));
    } catch (e) {
      if (e instanceof ApiError && e.status === 404) {
        this.searches = this.searches.filter((s) => s.id !== id);
        this.results.delete(id);
      } else {
        this.fail(e);
      }
    }
  }

  async removeSearch(id: number): Promise<void> {
    this.searches = this.searches.filter((s) => s.id !== id);
    this.results.delete(id);
    try {
      await request("DELETE", `/searches/${id}`);
    } catch (e) {
      if (!(e instanceof ApiError && e.status === 404)) this.fail(e);
    }
  }

  async download(username: string, files: string[]): Promise<void> {
    if (files.length === 0) return;
    try {
      const added = await request<Download[]>("POST", "/downloads", { username, files });
      for (const d of added) this.downloads.set(d.id, d);
      this.notify(
        added.length === 1 ? "Added 1 file to transfers" : `Added ${added.length} files to transfers`,
        false,
        "#/transfers",
      );
    } catch (e) {
      this.fail(e);
    }
  }

  async removeDownload(id: number): Promise<void> {
    try {
      await request("DELETE", `/downloads/${id}`);
      this.downloads.delete(id);
    } catch (e) {
      this.fail(e);
    }
  }

  async retryDownload(id: number): Promise<void> {
    try {
      const download = await request<Download>("POST", `/downloads/${id}/retry`);
      this.downloads.set(download.id, download);
    } catch (e) {
      this.fail(e);
    }
  }

  async clearFinished(state: "finished" | "completed" | "failed" = "finished"): Promise<void> {
    try {
      const removed = await request<Removed>("DELETE", `/downloads?state=${state}`);
      for (const id of removed.ids) this.downloads.delete(id);
    } catch (e) {
      this.fail(e);
    }
  }

  /** Saves settings; throws with the daemon's reason if they're refused. */
  async updateSettings(update: SettingsUpdate): Promise<void> {
    this.settings = await request<Settings>("PUT", "/settings", update);
  }

  async rescanShares(): Promise<void> {
    try {
      await request("POST", "/shares/rescan");
    } catch (e) {
      this.fail(e);
    }
  }

  listDirectories(path?: string): Promise<DirListing> {
    const query = path ? `?path=${encodeURIComponent(path)}` : "";
    return request<DirListing>("GET", `/directories${query}`);
  }

  async removeUpload(id: number): Promise<void> {
    try {
      await request("DELETE", `/uploads/${id}`);
      this.uploads.delete(id);
    } catch (e) {
      this.fail(e);
    }
  }

  async clearUploads(): Promise<void> {
    try {
      const removed = await request<Removed>("DELETE", "/uploads");
      for (const id of removed.ids) this.uploads.delete(id);
    } catch (e) {
      this.fail(e);
    }
  }

  browse(username: string): Promise<Shares> {
    return request<Shares>("GET", `/users/${encodeURIComponent(username)}/shares`);
  }

  userInfo(username: string): Promise<UserInfo> {
    return request<UserInfo>("GET", `/users/${encodeURIComponent(username)}/info`);
  }

  userPicture(username: string): Promise<Blob> {
    return requestImage(`/users/${encodeURIComponent(username)}/picture`);
  }

  /** Every listed download by `username\npath`, for quick lookups. */
  #byFile = $derived(new Map([...this.downloads.values()].map((d) => [`${d.username}\n${d.path}`, d])));

  /** The download of a remote file, if it's in the list. */
  downloadOf(username: string, path: string): Download | undefined {
    return this.#byFile.get(`${username}\n${path}`);
  }

  /** Whether a remote file is already in the download list. */
  isQueued(username: string, path: string): boolean {
    return this.#byFile.has(`${username}\n${path}`);
  }
}

function sum(values: Iterable<number>): number {
  let total = 0;
  for (const v of values) total += v;
  return total;
}

/** A transfer without progress keeps its last speed; make that zero. */
function dropStalled(raw: Map<number, Rate>, shown: SvelteMap<number, number>): void {
  const now = performance.now();
  for (const [id, rate] of raw) {
    if (now - rate.at > STALLED_MS && shown.get(id)) {
      rate.perSecond = 0;
      shown.set(id, 0);
    }
  }
}

/**
 * Smooths transfer speed over the last few progress updates. `raw` keeps the
 * bookkeeping, `shown` the speeds the UI reads.
 */
function trackRate(
  id: number,
  state: { state: string; bytes?: number },
  raw: Map<number, Rate>,
  shown: SvelteMap<number, number>,
): void {
  if (state.state !== "transferring" || state.bytes == null) {
    raw.delete(id);
    shown.delete(id);
    return;
  }
  const now = performance.now();
  const last = raw.get(id);
  if (!last) {
    raw.set(id, { bytes: state.bytes, at: now, perSecond: 0 });
    return;
  }
  const seconds = (now - last.at) / 1000;
  if (seconds < 0.2) return;
  const instant = Math.max(0, state.bytes - last.bytes) / seconds;
  const perSecond = last.perSecond ? last.perSecond * 0.6 + instant * 0.4 : instant;
  raw.set(id, { bytes: state.bytes, at: now, perSecond });
  shown.set(id, perSecond);
}

export const karma = new Karma();
