import type { Download, DownloadState, File } from "./types";

export function bytes(n: number): string {
  if (n < 1024) return `${n} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let value = n / 1024;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit++;
  }
  return `${value.toFixed(value < 10 ? 1 : 0)} ${units[unit]}`;
}

export function speed(bytesPerSecond: number): string {
  return `${bytes(Math.round(bytesPerSecond))}/s`;
}

export function duration(seconds: number | null | undefined): string {
  if (seconds == null) return "";
  const h = Math.floor(seconds / 3600);
  const m = Math.floor((seconds % 3600) / 60);
  const s = Math.floor(seconds % 60);
  const mm = h ? String(m).padStart(2, "0") : String(m);
  return `${h ? `${h}:` : ""}${mm}:${String(s).padStart(2, "0")}`;
}

/** Text for comparing: lowercase, and "Björk" equals "bjork". */
export function fold(text: string): string {
  return text
    .toLowerCase()
    .normalize("NFD")
    .replace(/([\u0000-\u03ff])[\u0300-\u036f]+/g, "$1")
    .normalize("NFC")
    .replace(/[ßæœøłđðı]/g, (c) => LETTERS[c] ?? c);
}

const LETTERS: Record<string, string> = {
  ß: "ss",
  æ: "ae",
  œ: "oe",
  ø: "o",
  ł: "l",
  đ: "d",
  ð: "d",
  ı: "i",
};

/** A color of a name's own. */
export function nameHue(name: string): number {
  return [...name].reduce((h, c) => (h * 31 + (c.codePointAt(0) ?? 0)) % 360, 7);
}

/** Seconds left, roughly: "12 s", "3 min", "1 h 20 min". */
export function eta(seconds: number): string {
  if (seconds < 60) return `${Math.max(1, Math.round(seconds))} s`;
  const minutes = Math.round(seconds / 60);
  if (minutes < 60) return `${minutes} min`;
  return `${Math.floor(minutes / 60)} h ${minutes % 60} min`;
}

/** How long ago a unix time was: "just now", "5 min ago". */
export function ago(unixSeconds: number, now: number): string {
  const s = Math.max(0, now / 1000 - unixSeconds);
  if (s < 60) return "just now";
  if (s < 3600) return `${Math.floor(s / 60)} min ago`;
  if (s < 86400) return `${Math.floor(s / 3600)} h ago`;
  const days = Math.floor(s / 86400);
  return days === 1 ? "yesterday" : `${days} days ago`;
}

export function plural(n: number, one: string, many = `${one}s`): string {
  return `${n.toLocaleString()} ${n === 1 ? one : many}`;
}

/** The last part of a backslash-separated remote path. */
export function basename(path: string): string {
  const i = path.lastIndexOf("\\");
  return i < 0 ? path : path.slice(i + 1);
}

/** The name a download is saved under: that of the file wanted at first. */
export function savedName(d: Download): string {
  return basename(d.origin?.path ?? d.path);
}

/** Everything before the last backslash. */
export function dirname(path: string): string {
  const i = path.lastIndexOf("\\");
  return i < 0 ? "" : path.slice(0, i);
}

/** A remote path for display: share-root prefixes like `@@abcde` mean nothing to people. */
export function displayPath(path: string): string {
  return path.replace(/^@@[^\\]*\\?/, "");
}

/** Disc folders like "CD1", "Disc 2" or "02" say little on their own. */
const DISC = /^(cd|dis[ck]|disque)?[\s._-]*\d{1,2}$/i;

/**
 * A name for a local or remote directory: its last component, with the
 * album folder in front when the last one is just a disc number.
 */
export function folderName(path: string): string {
  const parts = path.split(/[\\/]/).filter((p) => p && !p.startsWith("@@"));
  const last = parts.at(-1) ?? path;
  const parent = parts.at(-2);
  return parent && DISC.test(last.trim()) ? `${parent} · ${last}` : last;
}

export function extension(path: string): string {
  const name = basename(path);
  const dot = name.lastIndexOf(".");
  return dot < 0 ? "" : name.slice(dot + 1).toLowerCase();
}

const LOSSLESS = new Set(["flac", "wav", "ape", "wv", "aiff", "aif", "alac", "dsf", "dff"]);
const LOSSY = new Set(["mp3", "m4a", "aac", "ogg", "opus", "wma", "mpc"]);

export function isAudio(path: string): boolean {
  const ext = extension(path);
  return LOSSLESS.has(ext) || LOSSY.has(ext);
}

export function isLossless(path: string): boolean {
  return LOSSLESS.has(extension(path));
}

export interface Quality {
  label: string;
  lossless: boolean;
  /** Lowest bitrate among lossy files, for filtering. */
  bitrate: number | null;
  /** Sample rate (Hz) of the lossless files, if they all report the same. */
  sampleRate: number | null;
  /** Bit depth of the lossless files, if they all report the same. */
  bitDepth: number | null;
}

/** The value all files report, or null if none do or they differ. */
function uniform(values: (number | null | undefined)[]): number | null {
  const known = new Set(values.filter((v): v is number => v != null && v > 0));
  return known.size === 1 ? [...known][0]! : null;
}

/** "44.1 kHz", "96 kHz". */
export function sampleRateLabel(hz: number): string {
  return `${trimRate(hz)} kHz`;
}

/** A short quality label for a set of files, e.g. "FLAC 24/96" or "MP3 320". */
export function quality(files: File[]): Quality | null {
  const audio = files.filter((f) => isAudio(f.path));
  if (audio.length === 0) return null;
  const counts = new Map<string, number>();
  for (const f of audio) counts.set(extension(f.path), (counts.get(extension(f.path)) ?? 0) + 1);
  const ext = [...counts.entries()].sort((a, b) => b[1] - a[1])[0]![0];
  const ofFormat = audio.filter((f) => extension(f.path) === ext);
  const format = ext.toUpperCase();
  if (LOSSLESS.has(ext)) {
    const depth = Math.max(...ofFormat.map((f) => f.bit_depth ?? 0));
    const rate = Math.max(...ofFormat.map((f) => f.sample_rate ?? 0));
    const detail = depth && rate ? ` ${depth}/${trimRate(rate)}` : "";
    return {
      label: format + detail,
      lossless: true,
      bitrate: null,
      sampleRate: uniform(ofFormat.map((f) => f.sample_rate)),
      bitDepth: uniform(ofFormat.map((f) => f.bit_depth)),
    };
  }
  const rates = ofFormat.map((f) => f.bitrate).filter((b): b is number => b != null && b > 0);
  const lossy = { lossless: false, sampleRate: null, bitDepth: null };
  if (rates.length === 0) return { label: format, bitrate: null, ...lossy };
  const min = Math.min(...rates);
  const vbr = ofFormat.some((f) => f.vbr) || new Set(rates).size > 1;
  const shown = vbr ? Math.round(rates.reduce((a, b) => a + b, 0) / rates.length) : min;
  return { label: `${format} ${vbr ? "~" : ""}${shown}`, bitrate: min, ...lossy };
}

function trimRate(hz: number): string {
  const k = hz / 1000;
  return Number.isInteger(k) ? String(k) : k.toFixed(1);
}

/** A short human description of a download's state. */
export function stateLabel(state: DownloadState): string {
  switch (state.state) {
    case "waiting":
      return "Waiting";
    case "offline":
      return "User offline";
    case "unreachable":
      return "Unreachable, retrying";
    case "connecting":
      return "Connecting";
    case "queued":
      return state.place != null ? `Queued #${state.place}` : "Queued";
    case "starting":
      return "Starting";
    case "transferring":
      return "Downloading";
    case "completed":
      return "Done";
    case "failed":
      return "Failed";
    case "cancelled":
      return "Cancelled";
  }
}

export function isFinished(state: DownloadState): boolean {
  return state.state === "completed" || state.state === "failed" || state.state === "cancelled";
}

export function isActive(state: DownloadState): boolean {
  return !isFinished(state);
}
