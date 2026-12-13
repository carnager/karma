//! Noticing changes in the shared folders, to scan them again.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use karma_shares::is_shareable;
use notify::event::{AccessKind, AccessMode, EventKind, ModifyKind};
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::Notify;
use tokio::time::Instant;
use tracing::{debug, warn};

use super::{Daemon, lock, unix_now};

/// When shared folders are scanned again by themselves.
#[derive(Debug, Clone, Copy)]
pub struct ShareWatch {
    /// Whether to notice changes as they happen.
    pub live: bool,
    /// How long nothing may change before a scan, so that files being copied
    /// are complete.
    pub quiet: Duration,
    /// How long to wait for that at most.
    pub longest: Duration,
    /// Scan this often in any case: not every file system tells.
    pub every: Option<Duration>,
}

impl Default for ShareWatch {
    fn default() -> Self {
        Self {
            live: true,
            quiet: Duration::from_secs(15),
            longest: Duration::from_mins(5),
            every: Some(Duration::from_hours(1)),
        }
    }
}

/// Whether something changed that others can see. Scanning opens folders and
/// files, which must not count.
fn matters(event: &Event, roots: &[PathBuf]) -> bool {
    let kind = match event.kind {
        EventKind::Access(AccessKind::Close(AccessMode::Write))
        | EventKind::Create(_)
        | EventKind::Remove(_)
        | EventKind::Any
        | EventKind::Other => true,
        EventKind::Access(_) => false,
        EventKind::Modify(modify) => !matches!(modify, ModifyKind::Metadata(_)),
    };
    // Hidden and unfinished files aren't shared.
    let visible = |path: &PathBuf| {
        let inside = roots
            .iter()
            .find_map(|root| path.strip_prefix(root).ok())
            .unwrap_or(path);
        inside
            .components()
            .all(|c| c.as_os_str().to_str().is_none_or(is_shareable))
    };
    kind && (event.need_rescan() || event.paths.is_empty() || event.paths.iter().any(visible))
}

/// Watches folders; changes wake `changed` up.
fn watch(roots: &[PathBuf], changed: &Arc<Notify>) -> Option<RecommendedWatcher> {
    let wake = Arc::clone(changed);
    let visible_in = roots.to_vec();
    let handler = move |event: notify::Result<Event>| {
        if event.is_ok_and(|event| matters(&event, &visible_in)) {
            wake.notify_one();
        }
    };
    let mut watcher = match notify::recommended_watcher(handler) {
        Ok(watcher) => watcher,
        Err(error) => {
            warn!(%error, "can't notice changes in shared folders");
            return None;
        }
    };
    for root in roots {
        if let Err(error) = watcher.watch(Path::new(root), RecursiveMode::Recursive) {
            warn!(folder = %root.display(), %error, "can't notice changes in a shared folder");
        }
    }
    Some(watcher)
}

impl Daemon {
    /// Scans the shared folders again when something changed in them.
    pub(super) async fn watch_shares(self: Arc<Self>) {
        let config = self.config.share_watch;
        let changed = Arc::new(Notify::new());
        let mut watched: Vec<PathBuf> = Vec::new();
        let mut watcher = None;
        loop {
            let roots = lock(&self.paths).shares.clone();
            let has_roots = !roots.is_empty();
            if config.live && roots != watched {
                drop(watcher.take());
                watched.clone_from(&roots);
                let wake = Arc::clone(&changed);
                // Going through big folders takes a while.
                watcher = tokio::task::spawn_blocking(move || watch(&roots, &wake))
                    .await
                    .unwrap_or_default();
            }
            let next_periodic = config
                .every
                .filter(|_| has_roots)
                .map(|every| unix_now().saturating_add(every.as_secs()));
            self.timers.set_share_rescan(next_periodic, false);
            let hourly = async {
                match config.every {
                    Some(every) => tokio::time::sleep(every).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                () = changed.notified() => {
                    self.settle(&changed, &config).await;
                    debug!("shared folders changed");
                }
                () = hourly => {}
                () = self.folders_changed.notified() => {
                    self.timers.set_share_rescan(None, false);
                    continue;
                }
            }
            self.timers.set_share_rescan(None, false);
            if !lock(&self.paths).shares.is_empty() {
                self.rescan.notify_one();
            }
        }
    }

    /// Waits until nothing changes anymore.
    async fn settle(&self, changed: &Notify, config: &ShareWatch) {
        let limit = Instant::now() + config.longest;
        while Instant::now() < limit {
            let until = limit.min(Instant::now() + config.quiet);
            let wait = until.saturating_duration_since(Instant::now());
            self.timers
                .set_share_rescan(Some(unix_now().saturating_add(wait.as_secs())), true);
            tokio::select! {
                () = changed.notified() => {}
                () = tokio::time::sleep_until(until) => {
                    self.timers.set_share_rescan(None, false);
                    return;
                }
            }
        }
        self.timers.set_share_rescan(None, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::{CreateKind, DataChange, MetadataKind};

    #[test]
    fn what_matters() {
        let roots = [PathBuf::from("/home/.me/Music")];
        let event = |kind, path: &str| Event::new(kind).add_path(PathBuf::from(path));
        let created = EventKind::Create(CreateKind::File);
        let song = "/home/.me/Music/a/b.flac";
        assert!(matters(&event(created, song), &roots));
        for path in [
            "/home/.me/Music/a/.b",
            "/home/.me/Music/.x/b",
            "/home/.me/Music/b.1a2b3c4d.part",
        ] {
            assert!(!matters(&event(created, path), &roots), "{path}");
        }
        for (kind, want) in [
            (EventKind::Modify(ModifyKind::Data(DataChange::Any)), true),
            (
                EventKind::Access(AccessKind::Close(AccessMode::Write)),
                true,
            ),
            (EventKind::Access(AccessKind::Open(AccessMode::Any)), false),
            (
                EventKind::Access(AccessKind::Close(AccessMode::Read)),
                false,
            ),
            (
                EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any)),
                false,
            ),
        ] {
            assert_eq!(matters(&event(kind, song), &roots), want, "{kind:?}");
        }
    }
}
