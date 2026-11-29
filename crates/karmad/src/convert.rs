//! Core types to API types.

use karma_api as api;
use karma_core::DownloadState;
use karma_proto::peer::{FileEntry, SearchResponse};
use karma_store::StoredDownload;

pub fn download(d: &StoredDownload) -> api::Download {
    api::Download {
        id: d.id,
        username: d.request.username.clone(),
        path: d.request.path.clone(),
        directory: d.request.directory.to_string_lossy().into_owned(),
        state: download_state(&d.state),
    }
}

pub fn download_state(state: &DownloadState) -> api::DownloadState {
    match state.clone() {
        DownloadState::Waiting => api::DownloadState::Waiting,
        DownloadState::Offline => api::DownloadState::Offline,
        DownloadState::Unreachable { reason } => api::DownloadState::Unreachable { reason },
        DownloadState::Connecting => api::DownloadState::Connecting,
        DownloadState::Queued { place } => api::DownloadState::Queued { place },
        DownloadState::Starting { size } => api::DownloadState::Starting { size },
        DownloadState::Transferring { bytes, size } => {
            api::DownloadState::Transferring { bytes, size }
        }
        DownloadState::Completed { path, size } => api::DownloadState::Completed {
            path: path.to_string_lossy().into_owned(),
            size,
        },
        DownloadState::Failed { reason } => api::DownloadState::Failed { reason },
        DownloadState::Cancelled => api::DownloadState::Cancelled,
    }
}

pub fn search_result(username: String, response: &SearchResponse) -> api::SearchResult {
    api::SearchResult {
        username,
        slot_free: response.slot_free,
        upload_speed: response.upload_speed,
        queue_length: response.queue_length,
        // Private files can't be downloaded by us; leave them out.
        files: response.files.iter().map(file).collect(),
    }
}

pub fn file(f: &FileEntry) -> api::File {
    let a = &f.attributes;
    api::File {
        path: f.name.clone(),
        size: f.size,
        bitrate: a.bitrate,
        duration: a.duration,
        vbr: a.vbr,
        sample_rate: a.sample_rate,
        bit_depth: a.bit_depth,
    }
}
