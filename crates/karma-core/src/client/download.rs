//! Receiving a file over an `F` connection.

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use karma_proto::server::md5_hex;
use tokio::fs::{self, File};
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufWriter};
use tokio::net::TcpStream;

use super::limiter::Limiter;

/// Maximum UTF-8 byte length for a sanitized filename before duplicate numbering
/// or `.part` suffixes are appended.
const MAX_BASE_NAME: usize = 220;

/// Maximum duplicate numbering attempts (`name (1).ext`, …).
const MAX_DUPLICATES: u32 = 10_000;

/// How long the uploader may go without sending data.
pub const STALL_TIMEOUT: Duration = Duration::from_secs(60);

/// How long the uploader gets to send the transfer token on a new `F`
/// connection.
pub const TOKEN_TIMEOUT: Duration = Duration::from_secs(30);

/// How often progress is reported while data flows.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(500);

const CHUNK: usize = 64 * 1024;

/// Reads the transfer token the uploader sends first on an `F` connection,
/// whichever side opened it.
pub async fn read_transfer_token(stream: &mut TcpStream) -> io::Result<u32> {
    tokio::time::timeout(TOKEN_TIMEOUT, stream.read_u32_le())
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "no transfer token"))?
}

/// Where a remote file lands: `dir` plus the remote basename, made safe.
#[must_use]
pub fn destination(dir: &Path, remote_path: &str) -> PathBuf {
    dir.join(safe_file_name(remote_path))
}

/// The last component of a backslash-separated remote path, stripped of
/// anything that could escape the target directory, create hidden dotfiles,
/// or collide with `.part` staging files.
#[must_use]
pub fn safe_file_name(remote_path: &str) -> String {
    let raw = remote_path.rsplit(['\\', '/']).next().unwrap_or_default();
    let Some(mut base) = sanitize_component(raw, false) else {
        return "unnamed".to_owned();
    };
    if Path::new(&base)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("part"))
    {
        base.push_str(".file");
    }
    truncate_utf8(&base, MAX_BASE_NAME).to_owned()
}

/// The last folder of a backslash-separated remote path, made safe; `None`
/// for files in a share root.
#[must_use]
pub fn safe_folder_name(remote_path: &str) -> Option<String> {
    let mut parts = remote_path.rsplit(['\\', '/']);
    parts.next()?;
    let folder = parts.next()?;
    sanitize_component(folder, true)
}

/// Where a remote file's folder is put below the download directory: under
/// its own name, or with everything above it up to and including `root`, if
/// it's in there.
#[must_use]
pub fn local_folder(remote_path: &str, root: Option<&str>) -> PathBuf {
    let folder = remote_path
        .rfind(['\\', '/'])
        .map_or("", |end| &remote_path[..end]);
    let inside = root.filter(|root| {
        folder
            .strip_prefix(*root)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(['\\', '/']))
    });
    let parts: Vec<String> = folder
        .split(['\\', '/'])
        .map(|part| part.replace('\0', ""))
        .collect();
    let mut keep = match inside {
        Some(root) => parts.len() + 1 - root.split(['\\', '/']).count(),
        None => 1,
    };
    // "CD1" says little on its own, and every album has one.
    if keep == 1 && parts.len() > 1 && parts.last().is_some_and(|last| is_disc(last)) {
        keep = 2;
    }
    parts[parts.len() - keep.min(parts.len())..]
        .iter()
        .filter_map(|part| sanitize_component(part, true))
        .collect()
}

/// Strips control characters, leading dots/whitespace, and share-root markers
/// from a single path component.
fn sanitize_component(raw: &str, skip_share_root: bool) -> Option<String> {
    let cleaned: String = raw.chars().filter(|c| !c.is_control()).collect();
    let trimmed = cleaned.trim();
    if skip_share_root && trimmed.starts_with("@@") {
        return None;
    }
    let stripped = trimmed.trim_start_matches(|c: char| c == '.' || c.is_whitespace());
    if stripped.is_empty() {
        return None;
    }
    Some(truncate_utf8(stripped, MAX_BASE_NAME).to_owned())
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    let mut end = s.len().min(max_bytes);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// "CD1", "Disc 2" or "02".
fn is_disc(folder: &str) -> bool {
    let folder = folder.trim().to_lowercase();
    let number = ["disque", "disc", "disk", "cd"]
        .iter()
        .find_map(|word| folder.strip_prefix(word))
        .unwrap_or(&folder)
        .trim_start_matches([' ', '.', '_', '-']);
    (1..=2).contains(&number.len()) && number.bytes().all(|b| b.is_ascii_digit())
}

/// The in-progress name for `final_path`. Every source has its own, so
/// nothing is ever put together from two users' files.
#[must_use]
pub fn part_path(final_path: &Path, username: &str, remote_path: &str) -> PathBuf {
    /// What file systems allow.
    const MAX_NAME: usize = 255;
    let source = md5_hex(format!("{username}\n{remote_path}").as_bytes());
    let suffix = format!(".{}.part", &source[..8]);
    let name = final_path.file_name().unwrap_or_default().to_string_lossy();
    let mut end = name.len().min(MAX_NAME - suffix.len());
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    final_path.with_file_name(format!("{}{suffix}", &name[..end]))
}

/// Why a file couldn't be received.
#[derive(Debug, thiserror::Error)]
pub enum ReceiveError {
    /// The peer or the network; trying again or elsewhere may help.
    #[error("{0}")]
    Remote(io::Error),
    /// Our disk; it won't.
    #[error("{LOCAL_ERROR}: {0}")]
    Local(io::Error),
}

/// How the reasons of failures on our side start.
pub const LOCAL_ERROR: &str = "could not save the file";

/// Whether a failure's reason is on our side, so that another source
/// wouldn't help.
#[must_use]
pub fn is_local_failure(reason: &str) -> bool {
    reason.starts_with(LOCAL_ERROR)
}

/// Receives `size` bytes into `part`, resuming whatever is already there,
/// then moves it to `final_path`.
///
/// `progress` is called with the total bytes on disk now and then. Returns
/// the path the file ended up at, which differs from `final_path` if that
/// name was already taken.
pub(super) async fn receive(
    mut stream: TcpStream,
    part: &Path,
    final_path: &Path,
    size: u64,
    limiter: &Limiter,
    mut progress: impl FnMut(u64),
) -> Result<PathBuf, ReceiveError> {
    use ReceiveError::{Local, Remote};
    if let Some(dir) = final_path.parent() {
        fs::create_dir_all(dir).await.map_err(Local)?;
    }
    let mut file = open_part_file(part).await.map_err(Local)?;
    let meta = file.metadata().await.map_err(Local)?;
    if !meta.is_file() {
        return Err(Local(io::Error::new(
            io::ErrorKind::InvalidInput,
            "partial download path is not a regular file",
        )));
    }
    let mut done = meta.len();
    if done > size {
        // Not the same file anymore; start over.
        file.set_len(0).await.map_err(Local)?;
        done = 0;
    }

    stream.write_u64_le(done).await.map_err(Remote)?;
    progress(done);

    let mut out = BufWriter::new(&mut file);
    let mut buf = vec![0; CHUNK];
    let mut last_report = Instant::now();
    while done < size {
        let piece = limiter.piece(CHUNK);
        let want = usize::try_from(size - done).map_or(piece, |left| left.min(piece));
        let n = tokio::time::timeout(STALL_TIMEOUT, stream.read(&mut buf[..want]))
            .await
            .unwrap_or_else(|_| Err(io::Error::new(io::ErrorKind::TimedOut, "transfer stalled")))
            .map_err(Remote)?;
        if n == 0 {
            out.flush().await.map_err(Local)?;
            return Err(Remote(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!("connection closed after {done} of {size} bytes"),
            )));
        }
        out.write_all(&buf[..n]).await.map_err(Local)?;
        done += n as u64;
        if last_report.elapsed() >= PROGRESS_INTERVAL {
            progress(done);
            last_report = Instant::now();
        }
        limiter.moved(n).await;
    }
    out.flush().await.map_err(Local)?;
    file.sync_all().await.map_err(Local)?;
    drop(file);
    // The downloader closes the connection to signal completion.
    drop(stream);
    progress(done);

    commit_part(part, final_path).await.map_err(Local)
}

/// Opens `part` without following symlinks and without blocking on FIFOs.
async fn open_part_file(part: &Path) -> io::Result<File> {
    #[cfg(unix)]
    {
        let part = part.to_owned();
        let std_file = tokio::task::spawn_blocking(move || open_part_unix(&part))
            .await
            .map_err(io::Error::other)??;
        Ok(File::from_std(std_file))
    }
    #[cfg(not(unix))]
    {
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(part)
            .await
    }
}

#[cfg(unix)]
fn open_part_unix(part: &Path) -> io::Result<std::fs::File> {
    use rustix::fs::{CWD, Mode, OFlags, openat};
    let dir = part.parent().unwrap_or_else(|| Path::new("."));
    let name = part
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing part filename"))?;
    let dir_fd = openat(
        CWD,
        dir,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(io::Error::from)?;
    let fd = openat(
        &dir_fd,
        name,
        OFlags::WRONLY
            | OFlags::CREATE
            | OFlags::APPEND
            | OFlags::NOFOLLOW
            | OFlags::NONBLOCK
            | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    )
    .map_err(io::Error::from)?;
    Ok(std::fs::File::from(fd))
}

/// Atomically moves `part` to `final_path` (or a numbered duplicate) without
/// clobbering existing files or following symlinks.
async fn commit_part(part: &Path, final_path: &Path) -> io::Result<PathBuf> {
    #[cfg(unix)]
    {
        let part = part.to_owned();
        let final_path = final_path.to_owned();
        tokio::task::spawn_blocking(move || commit_part_unix(&part, &final_path))
            .await
            .map_err(io::Error::other)?
    }
    #[cfg(not(unix))]
    {
        let target = free_path(final_path).await?;
        fs::rename(part, &target).await?;
        Ok(target)
    }
}

#[cfg(unix)]
fn commit_part_unix(part: &Path, final_path: &Path) -> io::Result<PathBuf> {
    use rustix::fs::{AtFlags, CWD, Mode, OFlags, linkat, openat, renameat, statat, unlinkat};
    let dir = final_path.parent().unwrap_or_else(|| Path::new("."));
    let part_name = part
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing part filename"))?;
    let dir_fd = openat(
        CWD,
        dir,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(io::Error::from)?;
    for i in 0..=MAX_DUPLICATES {
        let candidate = numbered_path(final_path, i);
        let name = candidate
            .file_name()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing target name"))?;
        match linkat(&dir_fd, part_name, &dir_fd, name, AtFlags::empty()) {
            Ok(()) => {
                let _ = unlinkat(&dir_fd, part_name, AtFlags::empty());
                return Ok(candidate);
            }
            Err(err) if err == rustix::io::Errno::EXIST => {}
            Err(
                rustix::io::Errno::PERM
                | rustix::io::Errno::OPNOTSUPP
                | rustix::io::Errno::NOSYS
                | rustix::io::Errno::XDEV,
            ) => {
                // Filesystem without hard-link support: check with lstat (never
                // follows symlinks or opens FIFOs) and rename.
                if statat(&dir_fd, name, AtFlags::SYMLINK_NOFOLLOW).is_ok() {
                    continue;
                }
                renameat(&dir_fd, part_name, &dir_fd, name).map_err(io::Error::from)?;
                return Ok(candidate);
            }
            Err(err) => return Err(io::Error::from(err)),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "too many duplicate filenames",
    ))
}

/// `path` for `index == 0`, or `name (index).ext` clamped to 255 bytes.
fn numbered_path(path: &Path, index: u32) -> PathBuf {
    const MAX_NAME: usize = 255;
    if index == 0 {
        return path.to_owned();
    }
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    let suffix = format!(" ({index}){ext}");
    let max_stem = MAX_NAME.saturating_sub(suffix.len());
    let stem = truncate_utf8(&stem, max_stem);
    path.with_file_name(format!("{stem}{suffix}"))
}

/// `path`, or `name (1).ext`, `name (2).ext`, … if it exists.
#[cfg(any(not(unix), test))]
async fn free_path(path: &Path) -> io::Result<PathBuf> {
    for i in 0..=MAX_DUPLICATES {
        let candidate = numbered_path(path, i);
        if fs::symlink_metadata(&candidate).await.is_err() {
            return Ok(candidate);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "too many duplicate filenames",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names() {
        assert_eq!(
            safe_file_name("Music\\Artist\\01 - Song.flac"),
            "01 - Song.flac"
        );
        assert_eq!(safe_file_name("song.mp3"), "song.mp3");
        assert_eq!(safe_file_name("a\\..\\"), "unnamed");
        assert_eq!(safe_file_name("a\\b/../evil"), "evil");
        assert_eq!(safe_file_name("a\\.."), "unnamed");
    }

    #[test]
    fn folder_names() {
        assert_eq!(
            safe_folder_name("Music\\Artist\\Album\\01.flac").as_deref(),
            Some("Album")
        );
        assert_eq!(safe_folder_name("@@abcde\\01.flac"), None);
        assert_eq!(safe_folder_name("01.flac"), None);
        assert_eq!(safe_folder_name("x\\..\\01.flac"), None);
    }

    #[test]
    fn local_folders() {
        for (path, root, folder) in [
            ("@@x\\Music\\Artist\\Album\\1.flac", None, "Album"),
            ("@@x\\1.flac", None, ""),
            ("1.flac", None, ""),
            ("M\\Album\\CD1\\1.flac", None, "Album/CD1"),
            ("M\\Album\\Disc 02\\1.flac", None, "Album/Disc 02"),
            ("@@x\\CD1\\1.flac", None, "CD1"),
            ("M\\1989\\1.flac", None, "1989"),
            // With everything from a root on.
            (
                "M\\Artist\\Album\\CD1\\1.flac",
                Some("M\\Artist"),
                "Artist/Album/CD1",
            ),
            ("M\\Artist\\1.flac", Some("M\\Artist"), "Artist"),
            ("M\\Artist\\1.flac", Some("M\\Art"), "Artist"),
            ("@@x\\A\\1.flac", Some("@@x"), "A"),
            // Nothing escapes.
            ("M\\..\\1.flac", Some("M"), "M"),
            ("M\\..\\..\\1.flac", None, ""),
            ("M/../x/1.flac", Some("M"), "M/x"),
        ] {
            assert_eq!(
                local_folder(path, root),
                Path::new(folder),
                "{path} {root:?}"
            );
        }
    }

    #[test]
    fn part_names() {
        let part = |path: &str, user: &str| part_path(Path::new(path), user, "Music\\a.flac");
        let alice = part("/dl/a.flac", "alice");
        let name = alice.file_name().unwrap().to_str().unwrap();
        assert!(name.starts_with("a.flac."), "{name}");
        assert_eq!(alice.extension().unwrap(), "part");
        assert_eq!(alice, part("/dl/a.flac", "alice"));
        assert_ne!(alice, part("/dl/a.flac", "bob"));
        // As long as names can be, cut at a character.
        let long = part(&format!("/dl/{}", "ä".repeat(127)), "alice");
        assert!(long.file_name().unwrap().len() <= 255);
        assert_eq!(long, part(&format!("/dl/{}", "ä".repeat(127)), "alice"));
    }

    #[tokio::test]
    async fn free_path_numbers_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.flac");
        assert_eq!(free_path(&path).await.unwrap(), path);
        fs::write(&path, b"x").await.unwrap();
        assert_eq!(
            free_path(&path).await.unwrap(),
            dir.path().join("a (1).flac")
        );
    }

    #[test]
    fn strips_dotfiles_and_part_extension() {
        assert_eq!(safe_file_name("M\\.bashrc"), "bashrc");
        assert_eq!(safe_file_name("M\\ .bashrc"), "bashrc");
        assert_eq!(safe_file_name("M\\..."), "unnamed");
        assert_eq!(safe_file_name("M\\a.flac.deadbeef.part"), "a.flac.deadbeef.part.file");
        assert_eq!(safe_folder_name("M\\.ssh\\a.flac").as_deref(), Some("ssh"));
        assert_eq!(local_folder("M\\.config\\ .ssh\\a.flac", Some("M")), Path::new("M/config/ssh"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn refuses_symlink_part_and_never_clobbers_symlink_target() {
        let dir = tempfile::tempdir().unwrap();
        let victim = dir.path().join("victim.txt");
        fs::write(&victim, b"secret").await.unwrap();

        let symlink_part = dir.path().join("a.flac.12345678.part");
        std::os::unix::fs::symlink(&victim, &symlink_part).unwrap();
        assert!(open_part_file(&symlink_part).await.is_err());

        // A dangling or live symlink at final_path must not be overwritten.
        let part = dir.path().join("real.12345678.part");
        fs::write(&part, b"payload").await.unwrap();
        let target = dir.path().join("song.flac");
        std::os::unix::fs::symlink(&victim, &target).unwrap();
        let landed = commit_part(&part, &target).await.unwrap();
        assert_eq!(landed, dir.path().join("song (1).flac"));
        assert_eq!(fs::read(&victim).await.unwrap(), b"secret");
    }
}
