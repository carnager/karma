//! Serving shared files to peers.
//!
//! A peer queues a file (`QueueUpload`). When a slot is free we offer it
//! (`TransferRequest`), and once they accept we open a file connection to
//! them, send the transfer token, read how much they already have, and send
//! the rest. The downloader closes the connection when it has everything.

use std::collections::BTreeMap;
use std::io::SeekFrom;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use karma_proto::peer::{PeerMessage, TransferDirection, UserInfo};
use karma_proto::server::ServerRequest;
use karma_proto::types::ConnectionType;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::task::AbortHandle;
use tracing::debug;

use super::limiter::Limiter;
use super::{Actor, ClientEvent, Internal, NOT_SHARED};
use crate::Session;

/// How long a peer gets to accept our offer to upload.
pub const OFFER_TIMEOUT: Duration = Duration::from_secs(60);

/// How long a peer gets to tell us where to resume.
const OFFSET_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a write may stall, and how long we wait for the downloader to
/// close the connection after the last byte.
const STALL_TIMEOUT: Duration = Duration::from_secs(60);

const PROGRESS_INTERVAL: Duration = Duration::from_millis(500);

const CHUNK: usize = 64 * 1024;

/// Maximum unfinished uploads held in memory across all peers combined.
const MAX_GLOBAL_QUEUED_UPLOADS: usize = 5_000;

/// Maximum finished upload entries kept in memory before older ones are evicted.
const MAX_FINISHED_UPLOADS: usize = 200;

/// Maximum byte length kept from a peer-supplied error/denial reason.
pub(super) const MAX_REASON_BYTES: usize = 256;

pub type UploadId = u64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UploadState {
    /// Waiting for a free upload slot.
    Queued,
    /// Offered to the peer; waiting for them to accept and connect.
    Starting {
        size: u64,
    },
    Transferring {
        bytes: u64,
        size: u64,
    },
    Completed {
        size: u64,
    },
    Failed {
        reason: String,
    },
    Cancelled,
}

impl UploadState {
    #[must_use]
    pub fn is_finished(&self) -> bool {
        matches!(
            self,
            Self::Completed { .. } | Self::Failed { .. } | Self::Cancelled
        )
    }

    /// Whether the upload holds a slot.
    #[must_use]
    pub fn is_active(&self) -> bool {
        matches!(self, Self::Starting { .. } | Self::Transferring { .. })
    }
}

#[derive(Debug, Clone)]
pub struct UploadUpdate {
    pub id: UploadId,
    pub username: String,
    /// Virtual path, as the peer asked for it.
    pub path: String,
    pub state: UploadState,
}

pub(super) struct Upload {
    username: String,
    path: String,
    local: PathBuf,
    state: UploadState,
    /// Our token for the current offer.
    token: Option<u32>,
    task: Option<AbortHandle>,
}

/// Uploads in the order they were queued (ids only grow).
#[derive(Default)]
pub(super) struct Uploads {
    list: BTreeMap<UploadId, Upload>,
    next_id: UploadId,
    /// An upload was queued or freed a slot, so another may start.
    pub(super) changed: bool,
    /// Our average upload speed in bytes per second, as the server has it.
    pub(super) speed: u32,
}

impl Uploads {
    /// Whether we offered `username` a file and wait for the answer.
    pub(super) fn awaits_reply(&self, username: &str) -> bool {
        self.list
            .values()
            .any(|u| u.username == username && matches!(u.state, UploadState::Starting { .. }))
    }
}

impl Actor {
    /// A peer wants one of our files.
    pub(super) async fn on_queue_upload(&mut self, username: &str, path: String) {
        if let Err(reason) = self.enqueue_upload(username, &path).await {
            self.send_to(username, PeerMessage::UploadDenied { path, reason });
        }
    }

    /// The legacy way to ask for a file (slskd, Seeker): a download request.
    /// As the protocol advises, we queue it and say so instead of accepting
    /// on the spot.
    pub(super) async fn on_download_request(&mut self, username: &str, token: u32, path: String) {
        let reason = match self.enqueue_upload(username, &path).await {
            Ok(()) => "Queued".to_owned(),
            Err(reason) => reason,
        };
        let reply = PeerMessage::TransferResponse {
            token,
            allowed: false,
            size: None,
            reason: Some(reason),
        };
        self.send_to(username, reply);
    }

    async fn enqueue_upload(&mut self, username: &str, path: &str) -> Result<(), String> {
        if self.people.blocked.contains(username) {
            return Err(NOT_SHARED.to_owned());
        }
        let Some(file) = self.shares.resolve(path) else {
            return Err(NOT_SHARED.to_owned());
        };
        let local = file.local.clone();
        let mut user_queued = 0;
        let mut total_queued = 0;
        for upload in self.uploads.list.values() {
            if upload.state.is_finished() {
                continue;
            }
            total_queued += 1;
            if upload.username != username {
                continue;
            }
            if upload.path == path {
                return Ok(()); // already queued or running
            }
            user_queued += 1;
        }
        if user_queued >= self.config.max_queued_uploads_per_user
            || total_queued >= MAX_GLOBAL_QUEUED_UPLOADS
        {
            return Err("Too many files".to_owned());
        }
        let id = self.uploads.next_id;
        self.uploads.next_id += 1;
        self.uploads.list.insert(
            id,
            Upload {
                username: username.to_owned(),
                path: path.to_owned(),
                local,
                state: UploadState::Queued,
                token: None,
                task: None,
            },
        );
        self.uploads.changed = true;
        self.emit_upload(id).await;
        Ok(())
    }

    pub(super) fn on_place_in_queue_request(&mut self, username: &str, path: String) {
        if self.people.blocked.contains(username) {
            return;
        }
        let place = self
            .upload_queue()
            .position(|(_, u)| u.username == username && u.path == path);
        if let Some(place) = place {
            let place = u32::try_from(place + 1).unwrap_or(u32::MAX);
            self.send_to(username, PeerMessage::PlaceInQueueResponse { path, place });
        }
    }

    /// Waiting uploads in the order they get their turn: preferred users'
    /// first, then the oldest.
    fn upload_queue(&self) -> impl Iterator<Item = (UploadId, &Upload)> {
        let part = |preferred: bool| {
            self.uploads
                .list
                .iter()
                .map(|(id, u)| (*id, u))
                .filter(move |(_, u)| {
                    u.state == UploadState::Queued
                        && self.people.preferred.contains(&u.username) == preferred
                })
        };
        part(true).chain(part(false))
    }

    /// Cancels what blocked users get from us.
    pub(super) async fn cancel_blocked_uploads(&mut self) {
        let blocked: Vec<UploadId> = self
            .uploads
            .list
            .iter()
            .filter(|(_, u)| !u.state.is_finished() && self.people.blocked.contains(&u.username))
            .map(|(id, _)| *id)
            .collect();
        for id in blocked {
            self.cancel_upload(id).await;
        }
    }

    /// Cancels queued or running uploads whose files are no longer shared.
    pub(super) async fn cancel_unshared_uploads(&mut self) {
        let unshared: Vec<UploadId> = self
            .uploads
            .list
            .iter()
            .filter(|(_, u)| {
                !u.state.is_finished()
                    && self
                        .shares
                        .resolve(&u.path)
                        .is_none_or(|file| file.local != u.local)
            })
            .map(|(id, _)| *id)
            .collect();
        for id in unshared {
            self.cancel_upload_with_reason(id, NOT_SHARED).await;
        }
    }

    /// Our user info, with real slot numbers.
    pub(super) fn user_info(&self) -> UserInfo {
        let (slot_free, queue_length) = self.availability();
        UserInfo {
            description: self.profile.description.clone(),
            picture: self.profile.picture.as_deref().cloned(),
            upload_slots: u32::try_from(self.config.upload_slots).unwrap_or(u32::MAX),
            queue_length,
            slot_free,
            // Nobody may upload files to us.
            upload_permission: Some(0),
        }
    }

    /// Whether a slot is free, and how many uploads are waiting.
    pub(super) fn availability(&self) -> (bool, u32) {
        let queued = self.upload_queue().count();
        (
            self.active_uploads() < self.config.upload_slots,
            u32::try_from(queued).unwrap_or(u32::MAX),
        )
    }

    fn active_uploads(&self) -> usize {
        self.uploads
            .list
            .values()
            .filter(|u| u.state.is_active())
            .count()
    }

    /// Offers queued files while slots are free, one upload per user at a
    /// time, so nobody takes every slot.
    pub(super) async fn start_uploads(&mut self) {
        let mut free = self
            .config
            .upload_slots
            .saturating_sub(self.active_uploads());
        while free > 0 {
            let busy: Vec<&str> = self
                .uploads
                .list
                .values()
                .filter(|u| u.state.is_active())
                .map(|u| u.username.as_str())
                .collect();
            let next = self
                .upload_queue()
                .find(|(_, u)| !busy.contains(&u.username.as_str()))
                .map(|(id, _)| id);
            let Some(id) = next else {
                return;
            };
            self.offer_upload(id).await;
            free -= 1;
        }
    }

    async fn offer_upload(&mut self, id: UploadId) {
        let token = self.session.next_token();
        let Some((username, path, local)) = self
            .uploads
            .list
            .get(&id)
            .map(|u| (u.username.clone(), u.path.clone(), u.local.clone()))
        else {
            return;
        };
        if self.people.blocked.contains(&username)
            || self
                .shares
                .resolve(&path)
                .is_none_or(|file| file.local != local)
        {
            self.cancel_upload_with_reason(id, NOT_SHARED).await;
            return;
        }
        // The file may have changed (or been replaced by a symlink) since the scan.
        let size = match tokio::fs::symlink_metadata(&local).await {
            Ok(meta) if meta.file_type().is_file() => meta.len(),
            _ => {
                let reason = "File read error.".to_owned();
                self.send_to(
                    &username,
                    PeerMessage::UploadDenied {
                        path,
                        reason: reason.clone(),
                    },
                );
                return self
                    .set_upload_state(id, UploadState::Failed { reason })
                    .await;
            }
        };
        if let Some(upload) = self.uploads.list.get_mut(&id) {
            upload.token = Some(token);
        }
        let offer = PeerMessage::TransferRequest {
            direction: TransferDirection::Upload,
            token,
            path,
            size: Some(size),
        };
        self.send_to(&username, offer);
        self.set_upload_state(id, UploadState::Starting { size })
            .await;
        let internal = self.internal_tx.clone();
        self.session.spawn(async move {
            tokio::time::sleep(OFFER_TIMEOUT).await;
            let _ = internal.send(Internal::UploadOfferTimeout { id, token });
        });
    }

    /// The peer answered our offer.
    pub(super) async fn on_upload_reply(
        &mut self,
        username: &str,
        token: u32,
        allowed: bool,
        reason: Option<String>,
    ) {
        let found = self.uploads.list.iter_mut().find(|(_, u)| {
            u.username == username
                && u.token == Some(token)
                && matches!(u.state, UploadState::Starting { .. })
        });
        let Some((&id, upload)) = found else {
            return;
        };
        if !allowed {
            let reason = truncate_reason(reason.as_deref().unwrap_or("Cancelled"));
            return self
                .set_upload_state(id, UploadState::Failed { reason })
                .await;
        }
        let UploadState::Starting { size } = upload.state else {
            unreachable!("matched above");
        };
        upload.state = UploadState::Transferring { bytes: 0, size };
        let session = self.session.clone();
        let internal = self.internal_tx.clone();
        let limiters = Arc::clone(&self.limiters);
        let (username, local) = (upload.username.clone(), upload.local.clone());
        let task = self.session.spawn(async move {
            let started = Instant::now();
            let progress = |bytes| {
                let _ = internal.send(Internal::UploadProgress { id, bytes });
            };
            let limiter = &limiters.up;
            let result =
                send_file(&session, &username, token, &local, size, limiter, progress).await;
            let result = result.map(|sent| {
                let secs = started.elapsed().as_secs_f64().max(0.001);
                #[allow(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    clippy::cast_precision_loss
                )]
                let speed = (sent as f64 / secs) as u32;
                speed
            });
            let _ = internal.send(Internal::UploadFinished { id, result });
        });
        upload.task = Some(task.abort_handle());
        self.emit_upload(id).await;
    }

    pub(super) async fn on_upload_progress(&mut self, id: UploadId, bytes: u64) {
        if let Some(UploadState::Transferring { size, .. }) =
            self.uploads.list.get(&id).map(|u| &u.state)
        {
            let size = *size;
            self.set_upload_state(id, UploadState::Transferring { bytes, size })
                .await;
        }
    }

    pub(super) async fn on_upload_finished(&mut self, id: UploadId, result: Result<u32, String>) {
        let Some(upload) = self.uploads.list.get_mut(&id) else {
            return;
        };
        upload.task = None;
        let UploadState::Transferring { size, .. } = upload.state else {
            return; // cancelled meanwhile
        };
        match result {
            Ok(speed) => {
                // Feeds the speed shown to others in search results.
                let _ = self.session.send(ServerRequest::SendUploadSpeed { speed });
                // The server averages; ask for the result.
                let _ = self.session.send(ServerRequest::GetUserStats {
                    username: self.session.username().to_owned(),
                });
                self.set_upload_state(id, UploadState::Completed { size })
                    .await;
            }
            Err(reason) => {
                // Lets the downloader queue it again.
                let (username, path) = (upload.username.clone(), upload.path.clone());
                self.send_to(&username, PeerMessage::UploadFailed { path });
                self.set_upload_state(id, UploadState::Failed { reason })
                    .await;
            }
        }
    }

    pub(super) async fn on_upload_offer_timeout(&mut self, id: UploadId, token: u32) {
        let waiting = self.uploads.list.get(&id).is_some_and(|u| {
            u.token == Some(token) && matches!(u.state, UploadState::Starting { .. })
        });
        if waiting {
            let reason = "the peer didn't accept the upload".to_owned();
            self.set_upload_state(id, UploadState::Failed { reason })
                .await;
        }
    }

    /// Stops an upload, telling the peer.
    pub(super) async fn cancel_upload(&mut self, id: UploadId) {
        self.cancel_upload_with_reason(id, "Cancelled").await;
    }

    async fn cancel_upload_with_reason(&mut self, id: UploadId, reason: &str) {
        let Some(upload) = self.uploads.list.get_mut(&id) else {
            return;
        };
        if upload.state.is_finished() {
            return;
        }
        if let Some(task) = upload.task.take() {
            task.abort();
        }
        let (username, path) = (upload.username.clone(), upload.path.clone());
        let reason = reason.to_owned();
        self.send_to(&username, PeerMessage::UploadDenied { path, reason });
        self.set_upload_state(id, UploadState::Cancelled).await;
    }

    /// Forgets finished uploads.
    pub(super) fn clear_uploads(&mut self) {
        self.uploads.list.retain(|_, u| !u.state.is_finished());
    }

    async fn set_upload_state(&mut self, id: UploadId, state: UploadState) {
        let Some(upload) = self.uploads.list.get_mut(&id) else {
            return;
        };
        if upload.state == state {
            return;
        }
        let finished = state.is_finished();
        if finished || state.is_active() != upload.state.is_active() {
            self.uploads.changed = true;
        }
        upload.state = state;
        self.emit_upload(id).await;
        if finished {
            self.prune_finished_uploads();
        }
    }

    fn prune_finished_uploads(&mut self) {
        let finished: Vec<UploadId> = self
            .uploads
            .list
            .iter()
            .filter(|(_, u)| u.state.is_finished())
            .map(|(id, _)| *id)
            .collect();
        let excess = finished.len().saturating_sub(MAX_FINISHED_UPLOADS);
        for id in finished.into_iter().take(excess) {
            self.uploads.list.remove(&id);
        }
    }

    async fn emit_upload(&self, id: UploadId) {
        if let Some(u) = self.uploads.list.get(&id) {
            let update = UploadUpdate {
                id,
                username: u.username.clone(),
                path: u.path.clone(),
                state: u.state.clone(),
            };
            self.emit(ClientEvent::Upload(update)).await;
        }
    }
}

/// Connects to `username` for a file transfer and sends `local` from where
/// they want to resume. Returns how many bytes were sent.
async fn send_file(
    session: &Session,
    username: &str,
    token: u32,
    local: &std::path::Path,
    size: u64,
    limiter: &Limiter,
    mut progress: impl FnMut(u64),
) -> Result<u64, String> {
    let mut stream = session
        .connect_peer(username, ConnectionType::File)
        .await
        .map_err(|e| e.to_string())?;
    let io = |e: std::io::Error| e.to_string();
    stream.write_u32_le(token).await.map_err(io)?;
    let offset = tokio::time::timeout(OFFSET_TIMEOUT, stream.read_u64_le())
        .await
        .map_err(|_| "the peer didn't say where to resume".to_owned())?
        .map_err(io)?;
    if offset > size {
        return Err(format!(
            "the peer asked to resume at {offset} of {size} bytes"
        ));
    }
    let mut file = open_upload_file(local).await.map_err(io)?;
    let meta = file.metadata().await.map_err(io)?;
    if !meta.is_file() {
        return Err("shared path is not a regular file".to_owned());
    }
    file.seek(SeekFrom::Start(offset)).await.map_err(io)?;

    let mut done = offset;
    progress(done);
    let mut buf = vec![0; CHUNK];
    let mut last_report = Instant::now();
    while done < size {
        let piece = limiter.piece(CHUNK);
        let want = usize::try_from(size - done).map_or(piece, |left| left.min(piece));
        let n = file.read(&mut buf[..want]).await.map_err(io)?;
        if n == 0 {
            return Err("the file got shorter while sending".to_owned());
        }
        tokio::time::timeout(STALL_TIMEOUT, stream.write_all(&buf[..n]))
            .await
            .map_err(|_| "the transfer stalled".to_owned())?
            .map_err(io)?;
        done += n as u64;
        if last_report.elapsed() >= PROGRESS_INTERVAL {
            progress(done);
            last_report = Instant::now();
        }
        limiter.moved(n).await;
    }
    stream.flush().await.map_err(io)?;
    progress(done);
    // The downloader closes once it has everything; don't cut it short.
    let mut rest = [0u8; 64];
    if tokio::time::timeout(STALL_TIMEOUT, stream.read(&mut rest))
        .await
        .is_err()
    {
        debug!(peer = username, "downloader kept the connection open");
    }
    Ok(done - offset)
}

pub(super) fn truncate_reason(reason: &str) -> String {
    let mut end = reason.len().min(MAX_REASON_BYTES);
    while !reason.is_char_boundary(end) {
        end -= 1;
    }
    reason[..end].to_owned()
}

/// Opens a shared file without following symlinks and without blocking on FIFOs.
async fn open_upload_file(path: &std::path::Path) -> std::io::Result<tokio::fs::File> {
    #[cfg(unix)]
    {
        let path = path.to_owned();
        let std_file = tokio::task::spawn_blocking(move || {
            use rustix::fs::{CWD, Mode, OFlags, openat};
            let fd = openat(
                CWD,
                &path,
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(std::io::Error::from)?;
            Ok::<_, std::io::Error>(std::fs::File::from(fd))
        })
        .await
        .map_err(std::io::Error::other)??;
        Ok(tokio::fs::File::from_std(std_file))
    }
    #[cfg(not(unix))]
    {
        tokio::fs::File::open(path).await
    }
}
