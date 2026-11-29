// Soulseek is organised by folders (usually albums), so the UI is too.

import { basename, dirname, folderName, isActive, quality, type Quality } from "./format";
import type { Download, File, SearchResult } from "./types";

export interface ResultFolder {
  key: string;
  username: string;
  /** Remote folder path. */
  path: string;
  name: string;
  files: File[];
  size: number;
  quality: Quality | null;
  slotFree: boolean;
  uploadSpeed: number;
  queueLength: number;
}

/** Search answers, one entry per user and folder. */
export function resultFolders(results: SearchResult[]): ResultFolder[] {
  const folders = new Map<string, ResultFolder>();
  for (const result of results) {
    for (const file of result.files) {
      const path = dirname(file.path);
      const key = `${result.username}\n${path}`;
      let folder = folders.get(key);
      if (!folder) {
        folder = {
          key,
          username: result.username,
          path,
          name: path ? folderName(path) : basename(file.path),
          files: [],
          size: 0,
          quality: null,
          slotFree: result.slot_free,
          uploadSpeed: result.upload_speed,
          queueLength: result.queue_length,
        };
        folders.set(key, folder);
      }
      folder.files.push(file);
      folder.size += file.size;
    }
  }
  for (const folder of folders.values()) {
    folder.files.sort((a, b) => a.path.localeCompare(b.path, undefined, { numeric: true }));
    folder.quality = quality(folder.files);
  }
  return [...folders.values()];
}

export type Sort = "best" | "quality" | "speed" | "size" | "name";

/** Higher is better: lossless above lossy, then by bitrate. */
function qualityRank(f: ResultFolder): number {
  if (!f.quality) return 0;
  if (f.quality.lossless) return 10_000;
  return f.quality.bitrate ?? 1;
}

export function sortFolders(folders: ResultFolder[], sort: Sort): ResultFolder[] {
  const by: Record<Sort, (a: ResultFolder, b: ResultFolder) => number> = {
    // Free slot first, then short queues, then fast uploaders.
    best: (a, b) =>
      Number(b.slotFree) - Number(a.slotFree) ||
      a.queueLength - b.queueLength ||
      b.uploadSpeed - a.uploadSpeed,
    quality: (a, b) =>
      qualityRank(b) - qualityRank(a) || Number(b.slotFree) - Number(a.slotFree) || b.uploadSpeed - a.uploadSpeed,
    speed: (a, b) => b.uploadSpeed - a.uploadSpeed,
    size: (a, b) => b.size - a.size,
    name: (a, b) => a.name.localeCompare(b.name, undefined, { numeric: true }),
  };
  return [...folders].sort(by[sort]);
}

export interface TransferGroup {
  key: string;
  username: string;
  /** Local directory. */
  directory: string;
  name: string;
  downloads: Download[];
  /** Bytes on disk and total, as far as known. */
  done: number;
  total: number;
  active: number;
  completed: number;
  failed: number;
  /** Most recent id, for ordering newest first. */
  newest: number;
}

/** Downloads, one group per user and destination folder. */
export function transferGroups(downloads: Iterable<Download>): TransferGroup[] {
  const groups = new Map<string, TransferGroup>();
  for (const d of downloads) {
    const key = `${d.username}\n${d.directory}`;
    let group = groups.get(key);
    if (!group) {
      group = {
        key,
        username: d.username,
        directory: d.directory,
        name: folderName(d.directory),
        downloads: [],
        done: 0,
        total: 0,
        active: 0,
        completed: 0,
        failed: 0,
        newest: 0,
      };
      groups.set(key, group);
    }
    group.downloads.push(d);
    group.newest = Math.max(group.newest, d.id);
    const s = d.state;
    if (s.state === "transferring") {
      group.done += s.bytes;
      group.total += s.size;
    } else if (s.state === "starting") {
      group.total += s.size;
    } else if (s.state === "completed") {
      group.done += s.size;
      group.total += s.size;
    }
    if (s.state === "completed") group.completed++;
    else if (s.state === "failed" || s.state === "cancelled") group.failed++;
    if (isActive(s)) group.active++;
  }
  for (const group of groups.values()) {
    group.downloads.sort((a, b) => a.path.localeCompare(b.path, undefined, { numeric: true }));
  }
  return [...groups.values()].sort((a, b) => b.newest - a.newest);
}
