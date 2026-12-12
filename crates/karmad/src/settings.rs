//! Checking directories given over the API, and listing folders so clients
//! can pick them remotely.

use std::fs;
use std::path::{Path, PathBuf};

use karma_api as api;
use karma_config::expand_home;

use crate::DaemonError;

fn bad(message: impl Into<String>) -> DaemonError {
    DaemonError::BadRequest(message.into())
}

/// Expands `~/` and insists on an absolute path.
pub fn absolute(input: &str) -> Result<PathBuf, DaemonError> {
    let input = input.trim();
    if input.is_empty() {
        return Err(bad("the path is empty"));
    }
    let path = expand_home(Path::new(input)).map_err(|e| bad(e.to_string()))?;
    if !path.is_absolute() {
        return Err(bad(format!("{input} is not an absolute path")));
    }
    Ok(path)
}

/// A usable download directory: created if missing, and writable.
pub fn download_dir(input: &str) -> Result<PathBuf, DaemonError> {
    let dir = absolute(input)?;
    fs::create_dir_all(&dir).map_err(|e| bad(format!("cannot create {}: {e}", dir.display())))?;
    if !dir.is_dir() {
        return Err(bad(format!("{} is not a folder", dir.display())));
    }
    // Find out now, not when the first download finishes. Use a randomized
    // exclusive-create probe so a pre-existing symlink cannot be truncated.
    let probe = create_write_probe(&dir)
        .map_err(|e| bad(format!("cannot write to {}: {e}", dir.display())))?;
    let _ = fs::remove_file(&probe);
    Ok(dir)
}

fn create_write_probe(dir: &Path) -> std::io::Result<PathBuf> {
    for _ in 0..16 {
        let mut raw = [0u8; 8];
        getrandom::fill(&mut raw).map_err(std::io::Error::other)?;
        let mut suffix = String::with_capacity(16);
        for b in raw {
            use std::fmt::Write;
            let _ = write!(suffix, "{b:02x}");
        }
        let probe = dir.join(format!(".karma-write-test-{suffix}"));
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&probe) {
            Ok(_) => return Ok(probe),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "could not create write probe",
    ))
}

/// Existing, readable folders, without duplicates, and not enclosing any
/// protected Karma configuration or state paths. A folder inside another
/// shared folder is dropped: it's shared through the outer one already.
pub fn share_dirs(inputs: &[String], protected: &[PathBuf]) -> Result<Vec<PathBuf>, DaemonError> {
    let protected: Vec<PathBuf> = protected.iter().map(|p| normalize_path(p)).collect();
    let mut dirs: Vec<PathBuf> = Vec::with_capacity(inputs.len());
    for input in inputs {
        let dir = absolute(input)?;
        if !dir.is_dir() {
            return Err(bad(format!("{} is not an existing folder", dir.display())));
        }
        fs::read_dir(&dir).map_err(|e| bad(format!("cannot read {}: {e}", dir.display())))?;
        let canon = fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        if protected.iter().any(|p| p.starts_with(&canon)) {
            return Err(bad(format!(
                "{} contains Karma's own configuration or state and cannot be shared",
                dir.display()
            )));
        }
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    let outer: Vec<PathBuf> = dirs
        .iter()
        .filter(|d| !dirs.iter().any(|other| other != *d && d.starts_with(other)))
        .cloned()
        .collect();
    Ok(outer)
}

fn normalize_path(path: &Path) -> PathBuf {
    if let Ok(canon) = fs::canonicalize(path) {
        return canon;
    }
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name())
        && let Ok(canon_parent) = fs::canonicalize(parent)
    {
        return canon_parent.join(name);
    }
    path.to_owned()
}

/// The visible subfolders of `path` (the home directory by default).
pub fn list(path: Option<&str>) -> Result<api::DirListing, DaemonError> {
    let dir = match path {
        Some(p) if !p.trim().is_empty() => absolute(p)?,
        _ => expand_home(Path::new("~")).map_err(|e| bad(e.to_string()))?,
    };
    let entries =
        fs::read_dir(&dir).map_err(|e| bad(format!("cannot read {}: {e}", dir.display())))?;
    let mut directories: Vec<String> = entries
        .filter_map(Result::ok)
        .filter(|entry| {
            // Follows symlinks, so linked music folders count.
            entry.path().is_dir()
        })
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| !name.starts_with('.'))
        .collect();
    directories.sort_by_key(|name| name.to_lowercase());
    Ok(api::DirListing {
        path: dir.display().to_string(),
        parent: dir.parent().map(|p| p.display().to_string()),
        directories,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_paths_are_rejected() {
        assert!(absolute("Music").is_err());
        assert!(absolute("  ").is_err());
        assert!(absolute("/srv").is_ok());
        assert!(absolute("~/Music").unwrap().is_absolute());
    }

    #[test]
    fn download_dir_is_created() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("new/downloads");
        assert_eq!(download_dir(dir.to_str().unwrap()).unwrap(), dir);
        assert!(dir.is_dir());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0, "probe removed");
    }

    #[test]
    fn share_dirs_must_exist_and_are_deduplicated() {
        let tmp = tempfile::tempdir().unwrap();
        let music = tmp.path().join("Music");
        fs::create_dir(&music).unwrap();
        let m = music.to_str().unwrap().to_owned();
        assert_eq!(
            share_dirs(&[m.clone(), m], &[]).unwrap(),
            std::slice::from_ref(&music)
        );
        let missing = tmp.path().join("nope").to_str().unwrap().to_owned();
        let m = music.to_str().unwrap().to_owned();
        assert!(share_dirs(&[m, missing], &[]).is_err());
    }

    #[test]
    fn nested_share_dirs_collapse_into_the_outer_one() {
        let tmp = tempfile::tempdir().unwrap();
        let music = tmp.path().join("Music");
        let album = music.join("Album");
        let other = tmp.path().join("Other");
        for dir in [&album, &other] {
            fs::create_dir_all(dir).unwrap();
        }
        let s = |p: &Path| p.to_str().unwrap().to_owned();
        assert_eq!(
            share_dirs(&[s(&album), s(&music), s(&other)], &[]).unwrap(),
            [music.clone(), other.clone()]
        );
        // "Music2" is not inside "Music".
        let music2 = tmp.path().join("Music2");
        fs::create_dir(&music2).unwrap();
        assert_eq!(
            share_dirs(&[s(&music), s(&music2)], &[]).unwrap(),
            [music, music2]
        );
    }

    #[test]
    fn rejects_share_dir_enclosing_protected_files() {
        let tmp = tempfile::tempdir().unwrap();
        let state = tmp.path().join("state");
        let music = tmp.path().join("Music");
        fs::create_dir_all(&state).unwrap();
        fs::create_dir_all(&music).unwrap();
        let protected = [state.join("karma.db")];
        assert!(share_dirs(&[tmp.path().to_str().unwrap().to_owned()], &protected).is_err());
        assert!(share_dirs(&[state.to_str().unwrap().to_owned()], &protected).is_err());
        assert!(share_dirs(&[music.to_str().unwrap().to_owned()], &protected).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn download_dir_probe_does_not_truncate_symlink() {
        let tmp = tempfile::tempdir().unwrap();
        let victim = tmp.path().join("victim.txt");
        fs::write(&victim, b"keep-me").unwrap();
        let dl = tmp.path().join("dl");
        fs::create_dir(&dl).unwrap();
        std::os::unix::fs::symlink(&victim, dl.join(".karma-write-test")).unwrap();
        download_dir(dl.to_str().unwrap()).unwrap();
        assert_eq!(fs::read(&victim).unwrap(), b"keep-me");
    }

    #[test]
    fn lists_visible_subfolders_sorted() {
        let tmp = tempfile::tempdir().unwrap();
        for name in ["b", "A", ".hidden"] {
            fs::create_dir(tmp.path().join(name)).unwrap();
        }
        fs::write(tmp.path().join("file.txt"), b"x").unwrap();
        let listing = list(Some(tmp.path().to_str().unwrap())).unwrap();
        assert_eq!(listing.directories, ["A", "b"]);
        assert_eq!(
            listing.parent.as_deref(),
            tmp.path().parent().and_then(|p| p.to_str())
        );
        let root = list(Some("/")).unwrap();
        assert_eq!(root.parent, None);
    }
}
