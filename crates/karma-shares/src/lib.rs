//! The share index: what we offer other users.
//!
//! Scanning the shared folders produces a read-only [`ShareIndex`]. Peers see
//! *virtual paths*: the shared folder's own name followed by the
//! backslash-separated path below it (`Music\Artist\Album\01.flac`). Only
//! exact virtual paths resolve to local files, so a request can never reach
//! outside the shares.

pub mod audio;
mod search;

pub use search::fold;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use karma_proto::peer::{FileAttributes, FileEntry, SharedFileList, SharedFolder};
use tracing::{debug, warn};

/// Remembers audio attributes between scans, keyed by path, size and
/// modification time, so unchanged files aren't read again.
pub trait MetadataCache {
    fn get(&self, path: &Path, size: u64, mtime: i64) -> Option<FileAttributes>;
    /// Stores attributes read during a scan, all at once.
    fn put(&mut self, entries: &[CacheEntry]);
}

#[derive(Debug, Clone)]
pub struct CacheEntry {
    pub path: PathBuf,
    pub size: u64,
    pub mtime: i64,
    pub attributes: FileAttributes,
}

/// A cache that remembers nothing.
pub struct NoCache;

impl MetadataCache for NoCache {
    fn get(&self, _: &Path, _: u64, _: i64) -> Option<FileAttributes> {
        None
    }
    fn put(&mut self, _: &[CacheEntry]) {}
}

/// One shared file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedFile {
    /// Name within its folder.
    pub name: String,
    pub size: u64,
    pub attributes: FileAttributes,
    /// Where it lives on disk.
    pub local: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedFolder {
    /// Backslash-separated virtual path.
    pub path: String,
    pub files: Vec<IndexedFile>,
}

/// A snapshot of everything shared.
#[derive(Debug, Clone, Default)]
pub struct ShareIndex {
    /// Folders with files, sorted by virtual path.
    folders: Vec<IndexedFolder>,
    /// Virtual file path → (folder, file) position.
    by_path: HashMap<String, (usize, usize)>,
    size: u64,
    words: search::WordIndex,
}

impl ShareIndex {
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    /// Scans `roots` recursively. Hidden files, `.part` files, and symlinks
    /// inside shared folders are skipped; each real folder is visited once.
    /// `progress` gets the number of files found so far now and then.
    pub fn scan(
        roots: &[PathBuf],
        cache: &mut dyn MetadataCache,
        mut progress: impl FnMut(usize),
    ) -> Self {
        let mut scan = Scan {
            cache,
            folders: BTreeMap::new(),
            fresh: Vec::new(),
            visited: HashSet::new(),
            files: 0,
            progress: &mut progress,
        };
        let mut names = HashSet::new();
        for root in roots {
            let base = root
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|n| !n.is_empty())
                .unwrap_or("Share")
                .to_owned();
            // Two shared folders with the same name stay apart.
            let mut name = base.clone();
            let mut n = 2;
            while !names.insert(name.clone()) {
                name = format!("{base} ({n})");
                n += 1;
            }
            scan.walk(root, &name);
        }
        let Scan { folders, fresh, .. } = scan;
        if !fresh.is_empty() {
            cache.put(&fresh);
        }
        Self::from_folders(
            folders
                .into_iter()
                .map(|(path, files)| IndexedFolder { path, files }),
        )
    }

    fn from_folders(folders: impl Iterator<Item = IndexedFolder>) -> Self {
        let mut folders: Vec<IndexedFolder> = folders.filter(|f| !f.files.is_empty()).collect();
        folders.sort_by(|a, b| a.path.cmp(&b.path));
        let mut by_path = HashMap::new();
        let mut size = 0;
        for (fi, folder) in folders.iter_mut().enumerate() {
            folder.files.sort_by(|a, b| a.name.cmp(&b.name));
            for (i, file) in folder.files.iter().enumerate() {
                size += file.size;
                by_path.insert(format!("{}\\{}", folder.path, file.name), (fi, i));
            }
        }
        let mut index = Self {
            folders,
            by_path,
            size,
            words: search::WordIndex::default(),
        };
        index.words = search::WordIndex::build(&index);
        index
    }

    /// Folders that contain files.
    #[must_use]
    pub fn folder_count(&self) -> u32 {
        u32::try_from(self.folders.len()).unwrap_or(u32::MAX)
    }

    #[must_use]
    pub fn file_count(&self) -> u32 {
        u32::try_from(self.by_path.len()).unwrap_or(u32::MAX)
    }

    /// Total bytes shared.
    #[must_use]
    pub fn size(&self) -> u64 {
        self.size
    }

    #[must_use]
    pub fn folders(&self) -> &[IndexedFolder] {
        &self.folders
    }

    /// The local file behind an exact virtual path.
    #[must_use]
    pub fn resolve(&self, virtual_path: &str) -> Option<&IndexedFile> {
        let &(folder, file) = self.by_path.get(virtual_path)?;
        Some(&self.folders[folder].files[file])
    }

    /// The whole share as peers see it when browsing.
    #[must_use]
    pub fn listing(&self) -> SharedFileList {
        SharedFileList {
            folders: self.folders.iter().map(wire_folder).collect(),
            private_folders: Vec::new(),
        }
    }

    /// A folder and everything below it, for a folder contents request.
    #[must_use]
    pub fn folder_tree(&self, virtual_path: &str) -> Vec<SharedFolder> {
        let prefix = format!("{virtual_path}\\");
        self.folders
            .iter()
            .filter(|f| f.path == virtual_path || f.path.starts_with(&prefix))
            .map(wire_folder)
            .collect()
    }
}

fn wire_folder(folder: &IndexedFolder) -> SharedFolder {
    SharedFolder {
        path: folder.path.clone(),
        files: folder
            .files
            .iter()
            .map(|f| FileEntry {
                name: f.name.clone(),
                size: f.size,
                attributes: f.attributes,
            })
            .collect(),
    }
}

/// Whether a file or folder by this name may be shared: not if it's hidden,
/// and not while it's being downloaded.
#[must_use]
pub fn is_shareable(name: &str) -> bool {
    !name.starts_with('.') && Path::new(name).extension().is_none_or(|ext| ext != "part")
}

/// How often a scan reports progress.
const PROGRESS_EVERY: usize = 500;

struct Scan<'a> {
    cache: &'a dyn MetadataCache,
    folders: BTreeMap<String, Vec<IndexedFile>>,
    /// Attributes read in this scan, for the cache.
    fresh: Vec<CacheEntry>,
    /// Real paths of folders already walked, against symlink loops.
    visited: HashSet<PathBuf>,
    files: usize,
    progress: &'a mut dyn FnMut(usize),
}

impl Scan<'_> {
    fn walk(&mut self, dir: &Path, virtual_path: &str) {
        let Ok(real) = fs::canonicalize(dir) else {
            warn!(dir = %dir.display(), "cannot resolve shared folder");
            return;
        };
        if !self.visited.insert(real) {
            debug!(dir = %dir.display(), "already scanned");
            return;
        }
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(error) => {
                warn!(dir = %dir.display(), %error, "cannot read shared folder");
                return;
            }
        };
        let mut subfolders = Vec::new();
        for entry in entries.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                debug!(path = %entry.path().display(), "skipping name that isn't UTF-8");
                continue;
            };
            if !is_shareable(&name) {
                continue;
            }
            let path = entry.path();
            // Do not follow symlinks inside shared directories: a symlink can
            // escape share roots or bypass hidden/`.part` exclusions.
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                debug!(path = %path.display(), "skipping symlink in shared folder");
                continue;
            }
            if meta.is_dir() {
                subfolders.push((path, name));
            } else if meta.is_file() {
                let file = self.file(path, name, &meta);
                self.folders
                    .entry(virtual_path.to_owned())
                    .or_default()
                    .push(file);
                self.files += 1;
                if self.files.is_multiple_of(PROGRESS_EVERY) {
                    (self.progress)(self.files);
                }
            }
        }
        for (path, name) in subfolders {
            self.walk(&path, &format!("{virtual_path}\\{name}"));
        }
    }

    fn file(&mut self, local: PathBuf, name: String, meta: &fs::Metadata) -> IndexedFile {
        let size = meta.len();
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .and_then(|d| i64::try_from(d.as_secs()).ok())
            .unwrap_or(0);
        let attributes = if audio::is_audio(&local) {
            self.cache.get(&local, size, mtime).unwrap_or_else(|| {
                let attributes = audio::attributes(&local);
                self.fresh.push(CacheEntry {
                    path: local.clone(),
                    size,
                    mtime,
                    attributes,
                });
                attributes
            })
        } else {
            FileAttributes::default()
        };
        IndexedFile {
            name,
            size,
            attributes,
            local,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, bytes: usize) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![0u8; bytes]).unwrap();
    }

    fn sample() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let music = tmp.path().join("Music");
        write(&music.join("Artist/Album/01 - Intro.mp3"), 10);
        write(&music.join("Artist/Album/02 - Song.mp3"), 20);
        write(&music.join("Artist/Album/cover.jpg"), 5);
        write(&music.join("Artist/Album/.DS_Store"), 1);
        write(&music.join("Artist/Album/03.mp3.0a1b2c3d.part"), 1);
        write(&music.join(".hidden/secret.mp3"), 1);
        write(&music.join("loose.flac"), 7);
        fs::create_dir_all(music.join("Empty")).unwrap();
        (tmp, music)
    }

    #[test]
    fn scans_into_virtual_paths() {
        let (_tmp, music) = sample();
        let index = ShareIndex::scan(std::slice::from_ref(&music), &mut NoCache, |_| {});
        let paths: Vec<&str> = index.folders().iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["Music", "Music\\Artist\\Album"]);
        assert_eq!(index.folder_count(), 2);
        assert_eq!(index.file_count(), 4);
        assert_eq!(index.size(), 10 + 20 + 5 + 7);

        let file = index
            .resolve("Music\\Artist\\Album\\02 - Song.mp3")
            .unwrap();
        assert_eq!(file.local, music.join("Artist/Album/02 - Song.mp3"));
        assert_eq!(file.size, 20);
        assert!(index.resolve("Music\\.hidden\\secret.mp3").is_none());
        assert!(
            index
                .resolve("Music\\Artist\\Album\\..\\..\\loose.flac")
                .is_none()
        );
    }

    #[test]
    fn same_named_roots_get_suffixes() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a/Music");
        let b = tmp.path().join("b/Music");
        write(&a.join("x.mp3"), 1);
        write(&b.join("y.mp3"), 1);
        let index = ShareIndex::scan(&[a, b], &mut NoCache, |_| {});
        assert!(index.resolve("Music\\x.mp3").is_some());
        assert!(index.resolve("Music (2)\\y.mp3").is_some());
    }

    #[cfg(unix)]
    #[test]
    fn symlink_loops_end() {
        let (_tmp, music) = sample();
        std::os::unix::fs::symlink(&music, music.join("Artist/loop")).unwrap();
        let index = ShareIndex::scan(&[music], &mut NoCache, |_| {});
        assert_eq!(index.file_count(), 4);
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_cannot_escape_share_root() {
        let (tmp, music) = sample();
        let outside = tmp.path().join("secret.txt");
        fs::write(&outside, b"private").unwrap();
        std::os::unix::fs::symlink(&outside, music.join("leaked.mp3")).unwrap();
        let outside_dir = tmp.path().join("outside");
        write(&outside_dir.join("hidden.mp3"), 5);
        std::os::unix::fs::symlink(&outside_dir, music.join("linked_dir")).unwrap();
        let index = ShareIndex::scan(&[music], &mut NoCache, |_| {});
        assert!(index.resolve("Music\\leaked.mp3").is_none());
        assert!(index.resolve("Music\\linked_dir\\hidden.mp3").is_none());
        assert_eq!(index.file_count(), 4);
    }

    #[test]
    fn listing_and_folder_tree() {
        let (_tmp, music) = sample();
        let index = ShareIndex::scan(&[music], &mut NoCache, |_| {});
        let listing = index.listing();
        assert_eq!(listing.folders.len(), 2);
        assert_eq!(listing.folders[1].files[0].name, "01 - Intro.mp3");
        let tree = index.folder_tree("Music\\Artist");
        assert_eq!(tree.len(), 1);
        assert_eq!(tree[0].path, "Music\\Artist\\Album");
        assert_eq!(index.folder_tree("Music\\Art"), Vec::new());
    }

    #[derive(Default)]
    struct Memory(HashMap<PathBuf, FileAttributes>, usize);

    impl MetadataCache for Memory {
        fn get(&self, path: &Path, _: u64, _: i64) -> Option<FileAttributes> {
            self.0.get(path).copied()
        }
        fn put(&mut self, entries: &[CacheEntry]) {
            self.1 += entries.len();
            for e in entries {
                self.0.insert(e.path.clone(), e.attributes);
            }
        }
    }

    #[test]
    fn cache_spares_rereading() {
        let (_tmp, music) = sample();
        let mut cache = Memory::default();
        ShareIndex::scan(std::slice::from_ref(&music), &mut cache, |_| {});
        assert_eq!(cache.1, 3, "three audio files read");
        ShareIndex::scan(&[music], &mut cache, |_| {});
        assert_eq!(cache.1, 3, "nothing read again");
    }
}
