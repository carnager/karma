//! Other sources for downloads: who else has the very same file, and getting
//! it from them when a source keeps us waiting.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use karma_api as api;
use karma_core::{DownloadState, DownloadUpdate, download};
use karma_shares::fold;
use karma_store::{StoredDownload, StoredSource};
use tracing::{info, warn};

use super::{Daemon, DaemonError, convert, lock, unix_now};

/// How long a source may keep us waiting.
#[derive(Debug, Clone, Copy)]
pub struct Patience {
    /// With a user who is offline or can't be reached.
    pub gone: Duration,
    /// In a queue that doesn't move.
    pub queued: Duration,
    /// Before a source we gave up on gets another chance.
    pub again: Duration,
    /// How often we look.
    pub tick: Duration,
}

impl Default for Patience {
    fn default() -> Self {
        Self {
            gone: Duration::from_mins(5),
            queued: Duration::from_mins(30),
            again: Duration::from_hours(1),
            tick: Duration::from_secs(30),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Why {
    /// Offline or unreachable.
    Gone,
    /// Waiting in their queue.
    Queued { place: Option<u32> },
    /// The source doesn't give us the file.
    Failed,
}

/// A download that waits for its source.
struct Waiting {
    username: String,
    why: Why,
    since: Instant,
}

pub(super) struct Sources {
    enabled: AtomicBool,
    waiting: Mutex<HashMap<u64, Waiting>>,
    /// When a user last sent us something. While they do, their other files
    /// only wait for their turn.
    sent: Mutex<HashMap<String, Instant>>,
}

impl Sources {
    pub(super) fn new(enabled: bool) -> Self {
        Self {
            enabled: AtomicBool::new(enabled),
            waiting: Mutex::default(),
            sent: Mutex::default(),
        }
    }

    pub(super) fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub(super) fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
    }

    pub(super) fn waiting_count(&self) -> usize {
        lock(&self.waiting).len()
    }

    /// Nothing is known anymore about who we wait for.
    pub(super) fn reset(&self) {
        lock(&self.waiting).clear();
        lock(&self.sent).clear();
    }

    /// Keeps track of how long downloads wait.
    fn observe(&self, update: &DownloadUpdate, now: Instant) {
        let mut waiting = lock(&self.waiting);
        // What's known about another source doesn't matter anymore.
        if waiting
            .get(&update.id)
            .is_some_and(|w| w.username != update.username)
        {
            waiting.remove(&update.id);
        }
        let why = match &update.state {
            DownloadState::Offline | DownloadState::Unreachable { .. } => Why::Gone,
            DownloadState::Queued { place } => Why::Queued { place: *place },
            // Between two attempts to reach them.
            DownloadState::Waiting | DownloadState::Connecting => return,
            DownloadState::Starting { .. } | DownloadState::Transferring { .. } => {
                lock(&self.sent).insert(update.username.clone(), now);
                waiting.remove(&update.id);
                return;
            }
            DownloadState::Completed { .. }
            | DownloadState::Failed { .. }
            | DownloadState::Cancelled => {
                waiting.remove(&update.id);
                return;
            }
        };
        let known = waiting.get(&update.id);
        let since = match known.map(|w| (w.why, w.since)) {
            Some((Why::Gone, since)) if why == Why::Gone => since,
            Some((Why::Queued { place: before }, since)) => match why {
                // Moving up is progress.
                Why::Queued {
                    place: Some(now_at),
                } if before.is_some_and(|b| now_at < b) => now,
                Why::Queued { .. } => since,
                _ => now,
            },
            _ => now,
        };
        // A place we were told stays until we hear another.
        let why = match (why, known.map(|w| w.why)) {
            (Why::Queued { place: None }, Some(Why::Queued { place })) => Why::Queued { place },
            (why, _) => why,
        };
        waiting.insert(
            update.id,
            Waiting {
                username: update.username.clone(),
                why,
                since,
            },
        );
    }

    /// Downloads that waited too long. They're looked at again only after
    /// waiting as long once more.
    fn overdue(&self, patience: &Patience, now: Instant) -> Vec<(u64, Why)> {
        let sent = lock(&self.sent);
        let mut overdue = Vec::new();
        for (id, w) in lock(&self.waiting).iter_mut() {
            let limit = match w.why {
                Why::Gone => patience.gone,
                Why::Queued { .. } => patience.queued,
                Why::Failed => continue,
            };
            let busy = matches!(w.why, Why::Queued { .. })
                && sent
                    .get(&w.username)
                    .is_some_and(|sent| now.duration_since(*sent) < limit);
            if !busy && now.duration_since(w.since) >= limit {
                w.since = now;
                overdue.push((*id, w.why));
            }
        }
        overdue.sort_unstable_by_key(|(id, _)| *id);
        overdue
    }
}

/// Whether it makes sense to go for `source` instead of waiting.
fn is_better(source: &StoredSource, why: Why, again: Duration, now: u64) -> bool {
    let rested = |tried: i64| {
        let tried = u64::try_from(tried).unwrap_or(0);
        now.saturating_sub(tried) >= again.as_secs()
    };
    match why {
        Why::Gone | Why::Failed => source.tried_at.is_none_or(rested),
        // We'd lose our place: only for a shorter wait.
        Why::Queued { place } => {
            source.tried_at.is_none()
                && (source.slot_free || place.is_none_or(|place| source.queue_length < place))
        }
    }
}

fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('\\').unwrap_or(("", path))
}

fn extension(name: &str) -> String {
    name.rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default()
}

fn is_audio(path: &str) -> bool {
    const AUDIO: [&str; 18] = [
        "flac", "wav", "ape", "wv", "aiff", "aif", "alac", "dsf", "dff", "mp3", "m4a", "aac",
        "ogg", "opus", "wma", "mpc", "oga", "mp2",
    ];
    AUDIO.contains(&extension(path).as_str())
}

/// Sizes of the audio files in a folder; what makes two folders the same.
fn audio_sizes(result: &api::SearchResult, folder: &str) -> Vec<u64> {
    let mut sizes: Vec<u64> = result
        .files
        .iter()
        .filter(|f| split(&f.path).0 == folder && is_audio(&f.path))
        .map(|f| f.size)
        .collect();
    sizes.sort_unstable();
    sizes
}

/// Files in `results` that are the same as `username`'s file at `path`: of
/// the exact same size and kind, and either by the same name or in a folder
/// whose audio files all have the same sizes.
pub(super) fn same_files<'a>(
    results: &(impl Iterator<Item = &'a api::SearchResult> + Clone),
    username: &str,
    path: &str,
    size: u64,
) -> Vec<StoredSource> {
    if size == 0 {
        return Vec::new();
    }
    let (folder, name) = split(path);
    let (folded, kind) = (fold(name), extension(name));
    // Only worked out if needed.
    let mut own: Option<Vec<u64>> = None;
    let mut found: Vec<StoredSource> = Vec::new();
    for result in results.clone() {
        for file in &result.files {
            if file.size != size || (result.username == username && file.path == path) {
                continue;
            }
            let (other_folder, other_name) = split(&file.path);
            if extension(other_name) != kind {
                continue;
            }
            let same = fold(other_name) == folded || {
                let own = own.get_or_insert_with(|| {
                    results
                        .clone()
                        .filter(|r| r.username == username)
                        .map(|r| audio_sizes(r, folder))
                        .max_by_key(Vec::len)
                        .unwrap_or_default()
                });
                own.len() > 1
                    // It has to be clear which file is which.
                    && own.iter().filter(|s| **s == size).count() == 1
                    && audio_sizes(result, other_folder) == *own
            };
            if same
                && !found
                    .iter()
                    .any(|f| f.username == result.username && f.path == file.path)
            {
                found.push(StoredSource {
                    username: result.username.clone(),
                    path: file.path.clone(),
                    slot_free: result.slot_free,
                    upload_speed: result.upload_speed,
                    queue_length: result.queue_length,
                    tried_at: None,
                });
            }
        }
    }
    found
}

impl Daemon {
    /// Remembers who else has the file of a download, going by the search
    /// results we have.
    pub(super) fn look_for_sources(&self, d: &StoredDownload) -> Result<bool, DaemonError> {
        let Some(size) = d.expected_size else {
            return Ok(false);
        };
        let mut found = {
            let searches = lock(&self.searches);
            let results = searches.values().flat_map(|s| s.results.iter());
            same_files(&results, &d.request.username, &d.request.path, size)
        };
        found.retain(|s| s.username != self.config.session.username && !self.is_blocked(&s.username));
        if found.is_empty() {
            return Ok(false);
        }
        Ok(lock(&self.store).add_sources(d.id, &found)?)
    }

    /// The size of a file in our search results.
    pub(super) fn size_from_searches(&self, username: &str, path: &str) -> Option<u64> {
        lock(&self.searches)
            .values()
            .flat_map(|s| s.results.iter())
            .filter(|r| r.username == username)
            .flat_map(|r| r.files.iter())
            .find(|f| f.path == path)
            .map(|f| f.size)
    }

    /// A download changed: gives up on a source that failed us, and notes
    /// how long others take.
    pub(super) fn watch_source(&self, update: &DownloadUpdate) {
        self.sources.observe(update, Instant::now());
        if let DownloadState::Failed { reason } = &update.state
            && !download::is_local_failure(reason)
        {
            self.try_elsewhere(update.id, Why::Failed);
        }
    }

    /// Gives up on sources that keep us waiting.
    pub(super) async fn watch_sources(self: Arc<Self>) {
        let patience = self.config.patience;
        loop {
            self.timers
                .set_source_check(Some(unix_now().saturating_add(patience.tick.as_secs())));
            tokio::time::sleep(patience.tick).await;
            for (id, why) in self.sources.overdue(&patience, Instant::now()) {
                self.try_elsewhere(id, why);
            }
        }
    }

    fn try_elsewhere(&self, id: u64, why: Why) {
        if !self.sources.is_enabled() {
            return;
        }
        let switched = self.better_source(id, why).and_then(|source| match source {
            Some(source) => self.switch(id, &source),
            None => Ok(None),
        });
        match switched {
            Ok(Some(download)) => info!(
                id,
                ?why,
                from = download.username,
                "getting a download from someone else"
            ),
            Ok(None) => {}
            Err(error) => warn!(id, %error, "could not switch to another source"),
        }
    }

    fn better_source(&self, id: u64, why: Why) -> Result<Option<StoredSource>, DaemonError> {
        let Some(download) = lock(&self.store).download(id)? else {
            return Ok(None);
        };
        self.look_for_sources(&download)?;
        let again = self.config.patience.again;
        let now = unix_now();
        Ok(lock(&self.store)
            .sources(id)?
            .into_iter()
            .find(|s| !self.is_blocked(&s.username) && is_better(s, why, again, now)))
    }

    fn switch(&self, id: u64, to: &StoredSource) -> Result<Option<api::Download>, DaemonError> {
        let switched = lock(&self.store).switch_source(id, &to.username, &to.path)?;
        let Some(stored) = switched else {
            return Ok(None);
        };
        if let Some(client) = lock(&self.client).clone() {
            // If the session just ended, the next one restores it.
            let _ = client.replace_download(id, stored.request.clone());
        }
        let download = convert::download(&stored);
        self.publish(api::Event::Download(download.clone()));
        Ok(Some(download))
    }

    /// Who else has the file of a download, the most promising first.
    pub fn download_sources(&self, id: u64) -> Result<Vec<api::Source>, DaemonError> {
        let download = lock(&self.store)
            .download(id)?
            .ok_or(DaemonError::NotFound("download"))?;
        self.look_for_sources(&download)?;
        let sources = lock(&self.store).sources(id)?;
        Ok(sources
            .into_iter()
            .map(|s| api::Source {
                username: s.username,
                path: s.path,
                slot_free: s.slot_free,
                upload_speed: s.upload_speed,
                queue_length: s.queue_length,
                tried: s.tried_at.is_some(),
            })
            .collect())
    }

    /// Gets downloads from someone else: from `username` if given, or from
    /// whoever is the most promising. Those without another source, and
    /// those that completed, stay as they are.
    pub fn switch_downloads(
        &self,
        request: &api::SwitchDownloads,
    ) -> Result<Vec<api::Download>, DaemonError> {
        let mut switched = Vec::new();
        for &id in &request.ids {
            let Some(download) = lock(&self.store).download(id)? else {
                continue;
            };
            self.look_for_sources(&download)?;
            let source = lock(&self.store)
                .sources(id)?
                .into_iter()
                .find(|s| request.username.as_ref().is_none_or(|u| *u == s.username));
            if let Some(source) = source {
                switched.extend(self.switch(id, &source)?);
            }
        }
        Ok(switched)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(username: &str, files: &[(&str, u64)]) -> api::SearchResult {
        api::SearchResult {
            username: username.into(),
            slot_free: true,
            upload_speed: 1,
            queue_length: 0,
            files: files
                .iter()
                .map(|(path, size)| api::File {
                    path: (*path).into(),
                    size: *size,
                    bitrate: None,
                    duration: None,
                    vbr: None,
                    sample_rate: None,
                    bit_depth: None,
                })
                .collect(),
        }
    }

    fn find(results: &[api::SearchResult], path: &str, size: u64) -> Vec<String> {
        same_files(&results.iter(), "alice", path, size)
            .into_iter()
            .map(|s| format!("{}:{}", s.username, s.path))
            .collect()
    }

    #[test]
    fn the_same_file_elsewhere() {
        let results = [
            result("alice", &[("A\\1 Söng.flac", 10), ("A\\2.flac", 20)]),
            // By name and size.
            result("bob", &[("B\\1 song.FLAC", 10)]),
            // Another rip, another file, another kind.
            result("carol", &[("C\\1 Söng.flac", 11), ("C\\x.flac", 10)]),
            result("dave", &[("D\\1 Söng.mp3", 10)]),
            // By the whole folder, whatever its files are called.
            result(
                "eve",
                &[("E\\a.flac", 20), ("E\\b.flac", 10), ("E\\c.jpg", 5)],
            ),
            // Not quite the whole folder.
            result("frank", &[("F\\b.flac", 10)]),
        ];
        assert_eq!(
            find(&results, "A\\1 Söng.flac", 10),
            ["bob:B\\1 song.FLAC", "eve:E\\b.flac"]
        );
        assert_eq!(find(&results, "A\\2.flac", 20), ["eve:E\\a.flac"]);
        assert_eq!(find(&results, "A\\1 Söng.flac", 0), [] as [&str; 0]);
    }

    #[test]
    fn files_of_one_size_are_not_mixed_up() {
        let results = [
            result("alice", &[("A\\1.flac", 10), ("A\\2.flac", 10)]),
            result("bob", &[("B\\x.flac", 10), ("B\\y.flac", 10)]),
        ];
        assert_eq!(find(&results, "A\\1.flac", 10), [] as [&str; 0]);
    }

    fn update(username: &str, state: DownloadState) -> DownloadUpdate {
        DownloadUpdate {
            id: 1,
            username: username.into(),
            path: "x".into(),
            state,
        }
    }

    const PATIENCE: Patience = Patience {
        gone: Duration::from_secs(5),
        queued: Duration::from_secs(30),
        again: Duration::from_secs(60),
        tick: Duration::from_secs(1),
    };

    /// Feeds states at the given seconds, then tells when it's overdue.
    fn overdue(states: &[(u64, &str, DownloadState)], at: u64) -> Vec<Why> {
        let start = Instant::now();
        let time = |secs| start + Duration::from_secs(secs);
        let sources = Sources::new(true);
        for (secs, username, state) in states {
            sources.observe(&update(username, state.clone()), time(*secs));
        }
        sources
            .overdue(&PATIENCE, time(at))
            .into_iter()
            .map(|(_, why)| why)
            .collect()
    }

    fn unreachable() -> DownloadState {
        DownloadState::Unreachable { reason: "x".into() }
    }

    fn queued(place: u32) -> DownloadState {
        DownloadState::Queued { place: Some(place) }
    }

    #[test]
    fn patience_with_users_who_are_gone() {
        let offline = DownloadState::Offline;
        assert_eq!(overdue(&[(0, "a", offline.clone())], 4), []);
        assert_eq!(overdue(&[(0, "a", offline.clone())], 5), [Why::Gone]);
        // Attempts in between don't count as news…
        let retried = [
            (0, "a", unreachable()),
            (3, "a", DownloadState::Waiting),
            (3, "a", DownloadState::Connecting),
            (4, "a", unreachable()),
        ];
        assert_eq!(overdue(&retried, 5), [Why::Gone]);
        // …but another source does, and one that answers.
        let other = [(0, "a", offline.clone()), (3, "b", DownloadState::Waiting)];
        assert_eq!(overdue(&other, 9), []);
        let back = [(0, "a", offline), (3, "a", queued(2))];
        assert_eq!(overdue(&back, 9), []);
    }

    #[test]
    fn patience_in_queues() {
        let stuck = [(0, "a", queued(5)), (20, "a", queued(5))];
        let why = Why::Queued { place: Some(5) };
        assert_eq!(overdue(&stuck, 29), []);
        assert_eq!(overdue(&stuck, 30), [why]);
        let unclear = [
            (0, "a", queued(5)),
            (20, "a", DownloadState::Queued { place: None }),
        ];
        assert_eq!(overdue(&unclear, 30), [why]);
        let moving = [(0, "a", queued(5)), (20, "a", queued(4))];
        assert_eq!(overdue(&moving, 49), []);
        assert_eq!(overdue(&moving, 50).len(), 1);
    }

    #[test]
    fn a_user_who_sends_something_is_not_stuck() {
        let start = Instant::now();
        let time = |secs| start + Duration::from_secs(secs);
        let sources = Sources::new(true);
        sources.observe(&update("a", queued(5)), start);
        let other = DownloadUpdate {
            id: 2,
            ..update("a", DownloadState::Transferring { bytes: 1, size: 2 })
        };
        sources.observe(&other, time(20));
        assert_eq!(sources.overdue(&PATIENCE, time(40)), []);
        assert_eq!(sources.overdue(&PATIENCE, time(50)).len(), 1);
        // Not again right away.
        assert_eq!(sources.overdue(&PATIENCE, time(51)), []);
        assert_eq!(sources.overdue(&PATIENCE, time(80)).len(), 1);
    }

    #[test]
    fn what_is_better_than_waiting() {
        let source = |tried_at, slot_free, queue_length| StoredSource {
            username: "b".into(),
            path: "x".into(),
            slot_free,
            upload_speed: 1,
            queue_length,
            tried_at,
        };
        let better = |s: &StoredSource, why| is_better(s, why, Duration::from_secs(60), 1000);
        let queue = Why::Queued { place: Some(5) };
        for (source, gone, queued) in [
            (source(None, true, 99), true, true),
            (source(None, false, 4), true, true),
            (source(None, false, 5), true, false),
            // Tried a moment, and long ago.
            (source(Some(990), true, 0), false, false),
            (source(Some(900), true, 0), true, false),
        ] {
            assert_eq!(better(&source, Why::Gone), gone, "{source:?}");
            assert_eq!(better(&source, Why::Failed), gone, "{source:?}");
            assert_eq!(better(&source, queue), queued, "{source:?}");
        }
        assert!(better(
            &source(None, false, 50),
            Why::Queued { place: None }
        ));
    }
}
