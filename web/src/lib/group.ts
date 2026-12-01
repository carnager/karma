// Soulseek is organised by folders (usually albums), so the UI is too.

import { basename, dirname, folderName, isActive, isAudio, quality, savedName, type Quality } from "./format";
import type { Download, File, Folder, SearchResult } from "./types";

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

/** The same files offered by one or more users. */
export interface Release {
  key: string;
  /** Best source first. */
  sources: ResultFolder[];
}

/**
 * What makes two folders copies of each other: audio files of the exact same
 * sizes. Tags and encodings change sizes, so different rips don't match. One
 * file's size alone isn't telling enough; its name has to agree too.
 */
function fingerprint(folder: ResultFolder): string {
  const audio = folder.files.filter((f) => isAudio(f.path));
  if (audio.length === 0) return folder.key;
  const sizes = audio.map((f) => f.size).sort((a, b) => a - b);
  if (audio.length > 1) return sizes.join(",");
  return `${sizes[0]} ${basename(audio[0]!.path).toLowerCase()}`;
}

/** Merges identical copies, keeping the order; the first one is the best source. */
export function releases(sorted: ResultFolder[], merge: boolean): Release[] {
  if (!merge) return sorted.map((f) => ({ key: f.key, sources: [f] }));
  const found = new Map<string, Release>();
  for (const folder of sorted) {
    const key = fingerprint(folder);
    const release = found.get(key);
    if (release) release.sources.push(folder);
    else found.set(key, { key, sources: [folder] });
  }
  return [...found.values()];
}

/** A folder in a user's share tree. */
export interface TreeNode {
  path: string;
  /** Last part of the path; several parts where a folder holds only one other. */
  name: string;
  children: TreeNode[];
  folder: Folder | null;
  /** Files here and below. */
  files: number;
}

/** Turns a flat listing of folders into a tree. */
export function shareTree(folders: Folder[]): TreeNode[] {
  const root: TreeNode = { path: "", name: "", children: [], folder: null, files: 0 };
  const nodes = new Map<string, TreeNode>([["", root]]);
  const node = (path: string): TreeNode => {
    const known = nodes.get(path);
    if (known) return known;
    const created: TreeNode = { path, name: basename(path) || path, children: [], folder: null, files: 0 };
    nodes.set(path, created);
    node(dirname(path)).children.push(created);
    return created;
  };
  for (const folder of folders) node(folder.path).folder = folder;

  const finish = (n: TreeNode): TreeNode => {
    n.children = n.children
      .map(finish)
      .sort((a, b) => a.name.localeCompare(b.name, undefined, { numeric: true }));
    n.files = (n.folder?.files.length ?? 0) + n.children.reduce((sum, c) => sum + c.files, 0);
    const only = n.children[0];
    if (n !== root && !n.folder && n.children.length === 1 && only) {
      // Share roots like "@@abcde" mean nothing to people.
      return { ...only, name: n.name.startsWith("@@") ? only.name : `${n.name} / ${only.name}` };
    }
    return n;
  };
  const tree = finish(root);
  // Files shared without any folder around them.
  const loose = root.folder ? [{ ...root, name: "\\", children: [] }] : [];
  return [...loose, ...tree.children];
}

export interface TransferGroup {
  key: string;
  /** Who its files come from. */
  usernames: string[];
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

/** Downloads, one group per destination folder; its sources may differ. */
export function transferGroups(downloads: Iterable<Download>): TransferGroup[] {
  const groups = new Map<string, TransferGroup>();
  for (const d of downloads) {
    const key = d.directory;
    let group = groups.get(key);
    if (!group) {
      group = {
        key,
        usernames: [],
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
    if (!group.usernames.includes(d.username)) group.usernames.push(d.username);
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
    group.downloads.sort((a, b) => savedName(a).localeCompare(savedName(b), undefined, { numeric: true }));
  }
  return [...groups.values()].sort((a, b) => b.newest - a.newest);
}
