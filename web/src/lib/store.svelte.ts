// The app's view of the daemon: fetched once, then kept current by the
// WebSocket of events.

import { SvelteMap } from "svelte/reactivity";
import { ApiError, TOKEN_KEY, configure, eventsUrl, loadToken, putBytes, request, requestImage, saveToken } from "./api";
import { desktop } from "./desktop.svelte";
import { basename, folderName, isActive } from "./format";
import type {
  Conversation,
  DirListing,
  Download,
  Event,
  File,
  Message,
  NetworkInterfaces,
  Removed,
  Room,
  RoomDetails,
  RoomInfo,
  RoomMessage,
  Search,
  SearchResult,
  SearchResults,
  Settings,
  SettingsUpdate,
  ShareStatus,
  Shares,
  Status,
  Timers,
  Upload,
  User,
  UserInfo,
  UserUpdate,
  VpnSetup,
  Wish,
  WishResult,
  WishResults,
  WishUpdate,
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
  /** Users we have private messages with. */
  conversations = new SvelteMap<string, Conversation>();
  /** Messages of conversations that have been opened, oldest first. */
  threads = new SvelteMap<string, Message[]>();
  /** The conversation on screen. */
  reading = $state<string | null>(null);
  /** Chat rooms we're in. */
  rooms = new SvelteMap<string, Room>();
  /** Users and messages of rooms that have been opened. */
  roomDetails = new SvelteMap<string, { users: string[]; messages: RoomMessage[] }>();
  /** Public rooms, biggest first. */
  publicRooms = $state.raw<RoomInfo[]>([]);
  /** The room on screen. */
  inRoom = $state<string | null>(null);
  /** Buddies, blocked users and others we keep something about. */
  users = new SvelteMap<string, User>();
  wishes = new SvelteMap<number, Wish>();
  /** Results of wishes that have been opened. */
  wishResults = new SvelteMap<number, WishResult[]>();
  /** Messages to us not read: private ones, and rooms that said our name. */
  unread = $derived(
    sum([...this.conversations.values()].map((c) => c.unread)) +
      [...this.rooms.values()].filter((r) => r.mentioned).length,
  );
  /** Wishes with results not looked at. */
  freshWishes = $derived([...this.wishes.values()].filter((w) => w.fresh > 0).length);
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
  #wishTimers = new Map<number, ReturnType<typeof setTimeout>>();
  #sampler: ReturnType<typeof setInterval> | null = null;

  constructor() {
    configure(this.token, () => this.logout());
    if (typeof window !== "undefined") {
      window.addEventListener("storage", (event) => {
        if (event.key === TOKEN_KEY && !event.newValue && this.token) {
          this.logout();
        }
      });
    }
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
    if (this.#noticeTimer) clearTimeout(this.#noticeTimer);
    this.#noticeTimer = null;
    for (const timer of this.#wishTimers.values()) clearTimeout(timer);
    this.#wishTimers.clear();
    this.#rates.clear();
    this.#uploadRates.clear();
    this.status = null;
    this.settings = null;
    this.shares = null;
    this.downloads.clear();
    this.rates.clear();
    this.uploads.clear();
    this.uploadRates.clear();
    this.searches = [];
    this.results.clear();
    this.conversations.clear();
    this.threads.clear();
    this.reading = null;
    this.rooms.clear();
    this.roomDetails.clear();
    this.publicRooms = [];
    this.inRoom = null;
    this.users.clear();
    this.wishes.clear();
    this.wishResults.clear();
    this.notice = null;
    this.history = [];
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
      const [status, downloads, searches, settings, shares, uploads, conversations, wishes, rooms, users] = await Promise.all([
        request<Status>("GET", "/status"),
        request<Download[]>("GET", "/downloads"),
        request<Search[]>("GET", "/searches"),
        request<Settings>("GET", "/settings"),
        request<ShareStatus>("GET", "/shares"),
        request<Upload[]>("GET", "/uploads"),
        request<Conversation[]>("GET", "/conversations"),
        request<Wish[]>("GET", "/wishes"),
        request<Room[]>("GET", "/rooms"),
        request<User[]>("GET", "/users"),
      ]);
      this.rooms.clear();
      for (const r of rooms) this.rooms.set(r.name, r);
      this.roomDetails.clear();
      this.users.clear();
      for (const u of users) this.users.set(u.username, u);
      this.conversations.clear();
      for (const c of conversations) this.conversations.set(c.username, c);
      this.wishes.clear();
      for (const w of wishes) this.wishes.set(w.id, w);
      for (const id of [...this.wishResults.keys()]) void this.loadWish(id);
      // Opened again, they load what came in meanwhile.
      this.threads.clear();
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
        const before = this.downloads.get(download.id);
        this.downloads.set(download.id, download);
        if (before && before.state.state !== "completed" && download.state.state === "completed") {
          this.#onCompleted(download);
        }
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
      case "message": {
        const { type: _, ...message } = event;
        this.#onMessage(message);
        break;
      }
      case "conversation_read": {
        const known = this.conversations.get(event.username);
        if (known) this.conversations.set(event.username, { ...known, unread: 0 });
        break;
      }
      case "conversation_removed":
        this.conversations.delete(event.username);
        this.threads.delete(event.username);
        break;
      case "wish": {
        const { type: _, ...wish } = event;
        const before = this.wishes.get(wish.id);
        this.wishes.set(wish.id, wish);
        if (before && wish.fresh > before.fresh) {
          this.#reloadWishSoon(wish.id);
          if (before.fresh === 0) {
            desktop.show("Found something", wish.query, `#/wishlist/${wish.id}`, `wish-${wish.id}`);
          }
        }
        break;
      }
      case "wish_removed":
        this.wishes.delete(event.id);
        this.wishResults.delete(event.id);
        break;
      case "user": {
        const { type: _, ...user } = event;
        this.#takeUser(user);
        break;
      }
      case "room": {
        const { type: _, ...room } = event;
        const before = this.rooms.get(room.name);
        this.rooms.set(room.name, room);
        // Let in anew: others may be there now.
        if (room.joined && !before?.joined && this.roomDetails.has(room.name)) void this.loadRoom(room.name);
        break;
      }
      case "room_left":
        this.rooms.delete(event.room);
        this.roomDetails.delete(event.room);
        break;
      case "room_message":
        this.#onRoomMessage(event.room, event.message, event.mentioned);
        break;
      case "room_user":
        this.#onRoomUser(event.room, event.username, event.joined);
        break;
      case "rooms_listed":
        void this.loadPublicRooms();
        break;
      case "lagged":
        void this.refresh();
        break;
    }
  }

  #onMessage(message: Message): void {
    const { username } = message;
    const known = this.conversations.get(username);
    const unread = (known?.unread ?? 0) + (message.read ? 0 : 1);
    this.conversations.set(username, { username, last: message, unread });
    const thread = this.threads.get(username);
    // Our own arrive as an event and as the answer to sending them.
    if (thread && !thread.some((m) => m.id === message.id)) {
      this.threads.set(username, [...thread, message]);
    }
    if (!message.outgoing && !(this.reading === username && document.hasFocus())) {
      const href = `#/messages/${encodeURIComponent(username)}`;
      this.notify(`${username}: ${shorten(message.text)}`, false, href);
      desktop.show(username, shorten(message.text), href, `message-${message.id}`);
    }
  }

  /** Tells when the last file of a folder has arrived. */
  #onCompleted(download: Download): void {
    const folder = [...this.downloads.values()].filter((d) => d.directory === download.directory);
    if (folder.some((d) => isActive(d.state))) return;
    const name = folder.length > 1 ? folderName(download.directory) : basename(download.path);
    desktop.show("Download complete", name, "#/transfers", `done-${download.directory}`);
  }

  #takeUser(user: User): void {
    if (user.buddy || user.blocked || user.preferred || user.note) this.users.set(user.username, user);
    else this.users.delete(user.username);
  }

  #onRoomMessage(name: string, message: RoomMessage, mentioned: boolean): void {
    const room = this.rooms.get(name);
    const theirs = message.username !== this.status?.username;
    if (room && theirs) {
      this.rooms.set(name, { ...room, unread: room.unread + 1, mentioned: room.mentioned || mentioned });
    }
    const details = this.roomDetails.get(name);
    if (details && !details.messages.some((m) => m.id === message.id)) {
      const messages = [...details.messages, message].slice(-500);
      this.roomDetails.set(name, { ...details, messages });
    }
    if (mentioned && !(this.inRoom === name && document.hasFocus())) {
      const href = `#/rooms/${encodeURIComponent(name)}`;
      const text = `${message.username}: ${shorten(message.text)}`;
      this.notify(`${name} · ${text}`, false, href);
      desktop.show(name, text, href, `room-${message.id}`);
    }
  }

  #onRoomUser(name: string, username: string, joined: boolean): void {
    const room = this.rooms.get(name);
    if (room) this.rooms.set(name, { ...room, users: Math.max(0, room.users + (joined ? 1 : -1)) });
    const details = this.roomDetails.get(name);
    if (!details) return;
    const others = details.users.filter((u) => u !== username);
    this.roomDetails.set(name, { ...details, users: joined ? [...others, username] : others });
  }

  /** Results come in bursts; load them once things calm down. */
  #reloadWishSoon(id: number): void {
    if (!this.wishResults.has(id) || this.#wishTimers.has(id)) return;
    const timer = setTimeout(() => {
      this.#wishTimers.delete(id);
      if (this.wishResults.has(id)) void this.loadWish(id);
    }, 700);
    this.#wishTimers.set(id, timer);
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

  async setOnline(online: boolean): Promise<void> {
    try {
      await request("POST", online ? "/connect" : "/disconnect");
    } catch (e) {
      this.fail(e);
    }
  }

  async search(query: string): Promise<number | null> {
    try {
      const search = await request<Search>("POST", "/searches", { query });
      this.searches = [...this.searches, search];
      this.results.set(search.id, []);
      // Answers may have come in before this one.
      await this.loadResults(search.id);
      return search.id;
    } catch (e) {
      this.fail(e);
      return null;
    }
  }

  async loadResults(id: number): Promise<void> {
    try {
      const results = await request<SearchResults>("GET", `/searches/${id}`);
      // Answers that came in while loading aren't in what was loaded.
      const loaded = new Set(results.results.map((r) => r.username));
      const meanwhile = (this.results.get(id) ?? []).filter((r) => !loaded.has(r.username));
      this.results.set(id, [...results.results, ...meanwhile]);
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

  /**
   * Takes a download from the answer to a request. Events tell the same, and
   * may already have told what happened since.
   */
  #takeDownload(download: Download): void {
    if (this.socket !== "open" || !this.downloads.has(download.id)) {
      this.downloads.set(download.id, download);
    }
  }

  /** With a `root`, files keep their folders from that remote folder on. */
  async download(username: string, wanted: File[], root?: string): Promise<void> {
    if (wanted.length === 0) return;
    const files = wanted.map((f) => f.path);
    const sizes = wanted.map((f) => f.size);
    try {
      const added = await request<Download[]>("POST", "/downloads", { username, files, sizes, root });
      for (const d of added) this.#takeDownload(d);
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
      this.#takeDownload(download);
    } catch (e) {
      this.fail(e);
    }
  }

  /** Gets downloads from someone else; returns how many had another source. */
  async switchSource(ids: number[]): Promise<number> {
    try {
      const switched = await request<Download[]>("POST", "/downloads/switch", { ids });
      for (const d of switched) this.#takeDownload(d);
      return switched.length;
    } catch (e) {
      this.fail(e);
      return 0;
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

  networkInterfaces(): Promise<NetworkInterfaces> {
    return request<NetworkInterfaces>("GET", "/network-interfaces");
  }

  /** Starts a VPN Karma made; throws if it doesn't come up. */
  async startVpn(name: string): Promise<void> {
    await request("POST", `/vpn/${encodeURIComponent(name)}/start`);
  }

  async removeVpn(name: string): Promise<void> {
    await request("DELETE", `/vpn/${encodeURIComponent(name)}`);
  }

  /** Has Karma use the VPN of a WireGuard config; throws if it's refused. */
  setUpVpn(config: string): Promise<VpnSetup> {
    return request<VpnSetup>("POST", "/vpn", { config });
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

  /** Loads the latest messages with a user, or those before the ones we have. */
  async loadThread(username: string, older = false): Promise<void> {
    const have = this.threads.get(username) ?? [];
    const before = older && have[0] ? `?before=${have[0].id}` : "";
    try {
      const page = await request<Message[]>("GET", `/conversations/${encodeURIComponent(username)}${before}`);
      // Messages may have arrived while loading.
      const now = this.threads.get(username) ?? [];
      const ids = new Set(page.map((m) => m.id));
      this.threads.set(username, [...page, ...now.filter((m) => !ids.has(m.id))]);
    } catch (e) {
      this.fail(e);
    }
  }

  /** Returns whether it was sent. */
  async sendMessage(username: string, text: string): Promise<boolean> {
    try {
      const sent = await request<Message>("POST", `/conversations/${encodeURIComponent(username)}`, { text });
      this.#onMessage(sent);
      return true;
    } catch (e) {
      this.fail(e);
      return false;
    }
  }

  async markRead(username: string): Promise<void> {
    try {
      await request("POST", `/conversations/${encodeURIComponent(username)}/read`);
    } catch {
      // It stays unread.
    }
  }

  async removeConversation(username: string): Promise<void> {
    try {
      await request("DELETE", `/conversations/${encodeURIComponent(username)}`);
    } catch (e) {
      if (!(e instanceof ApiError && e.status === 404)) return this.fail(e);
    }
    this.conversations.delete(username);
    this.threads.delete(username);
  }

  async updateUser(username: string, update: UserUpdate): Promise<void> {
    try {
      this.#takeUser(await request<User>("PUT", `/users/${encodeURIComponent(username)}`, update));
    } catch (e) {
      this.fail(e);
    }
  }

  ownPicture(): Promise<Blob> {
    return requestImage("/profile/picture");
  }

  /** Throws with the daemon's reason if it's refused. */
  async setOwnPicture(picture: Blob | null): Promise<void> {
    if (picture) await putBytes("/profile/picture", picture);
    else await request("DELETE", "/profile/picture");
  }

  async loadPublicRooms(): Promise<void> {
    try {
      this.publicRooms = await request<RoomInfo[]>("GET", "/rooms/public");
    } catch (e) {
      this.fail(e);
    }
  }

  async loadRoom(name: string): Promise<void> {
    try {
      const found = await request<RoomDetails>("GET", `/rooms/joined/${encodeURIComponent(name)}`);
      // Events may already tell newer.
      if (this.socket !== "open" || !this.rooms.has(name)) this.rooms.set(name, found.room);
      // What was said while loading isn't in what was loaded.
      const ids = new Set(found.messages.map((m) => m.id));
      const meanwhile = (this.roomDetails.get(name)?.messages ?? []).filter((m) => !ids.has(m.id));
      this.roomDetails.set(name, { users: found.users, messages: [...found.messages, ...meanwhile] });
    } catch (e) {
      if (e instanceof ApiError && e.status === 404) {
        this.rooms.delete(name);
        this.roomDetails.delete(name);
      } else {
        this.fail(e);
      }
    }
  }

  async joinRoom(name: string): Promise<boolean> {
    try {
      const room = await request<Room>("PUT", `/rooms/joined/${encodeURIComponent(name)}`);
      if (!this.rooms.has(room.name)) this.rooms.set(room.name, room);
      return true;
    } catch (e) {
      this.fail(e);
      return false;
    }
  }

  async leaveRoom(name: string): Promise<void> {
    try {
      await request("DELETE", `/rooms/joined/${encodeURIComponent(name)}`);
    } catch (e) {
      if (!(e instanceof ApiError && e.status === 404)) return this.fail(e);
    }
    this.rooms.delete(name);
    this.roomDetails.delete(name);
  }

  /** Returns whether it was sent. */
  async say(room: string, text: string): Promise<boolean> {
    try {
      await request("POST", `/rooms/joined/${encodeURIComponent(room)}`, { text });
      return true;
    } catch (e) {
      this.fail(e);
      return false;
    }
  }

  async roomRead(name: string): Promise<void> {
    try {
      await request("POST", `/rooms/joined/${encodeURIComponent(name)}/read`);
    } catch {
      // It stays unread.
    }
  }

  async addWish(query: string, lossless: boolean, paused = false): Promise<number | null> {
    try {
      const wish = await request<Wish>("POST", "/wishes", { query, lossless, paused });
      this.wishes.set(wish.id, wish);
      return wish.id;
    } catch (e) {
      this.fail(e);
      return null;
    }
  }

  async updateWish(id: number, update: WishUpdate): Promise<Wish | null> {
    try {
      const wish = await request<Wish>("PUT", `/wishes/${id}`, update);
      this.wishes.set(wish.id, wish);
      return wish;
    } catch (e) {
      this.fail(e);
      return null;
    }
  }

  async loadWish(id: number): Promise<void> {
    try {
      const found = await request<WishResults>("GET", `/wishes/${id}`);
      this.wishResults.set(id, found.results);
      // Events may already tell newer.
      if (this.socket !== "open" || !this.wishes.has(id)) this.wishes.set(id, found.wish);
    } catch (e) {
      if (e instanceof ApiError && e.status === 404) {
        this.wishes.delete(id);
        this.wishResults.delete(id);
      } else {
        this.fail(e);
      }
    }
  }

  async wishSeen(id: number): Promise<void> {
    try {
      await request("POST", `/wishes/${id}/seen`);
    } catch {
      // It stays new.
    }
  }

  async removeWish(id: number): Promise<void> {
    try {
      await request("DELETE", `/wishes/${id}`);
    } catch (e) {
      if (!(e instanceof ApiError && e.status === 404)) return this.fail(e);
    }
    this.wishes.delete(id);
    this.wishResults.delete(id);
  }

  loadTimers(): Promise<Timers> {
    return request<Timers>("GET", "/timers");
  }

  userPicture(username: string): Promise<Blob> {
    return requestImage(`/users/${encodeURIComponent(username)}/picture`);
  }

  /**
   * Every listed download by `username\npath`, for quick lookups: where it
   * comes from, and where it was wanted from at first.
   */
  #byFile = $derived(
    new Map(
      [...this.downloads.values()].flatMap((d) => [
        [`${d.username}\n${d.path}`, d] as const,
        ...(d.origin ? [[`${d.origin.username}\n${d.origin.path}`, d] as const] : []),
      ]),
    ),
  );

  /** The download of a remote file, if it's in the list. */
  downloadOf(username: string, path: string): Download | undefined {
    return this.#byFile.get(`${username}\n${path}`);
  }

  /** Whether a remote file is already in the download list. */
  isQueued(username: string, path: string): boolean {
    return this.#byFile.has(`${username}\n${path}`);
  }
}

function shorten(text: string): string {
  return text.length > 80 ? `${text.slice(0, 79)}…` : text;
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
