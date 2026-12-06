//! Core types to API types.

use karma_api as api;
use karma_core::{DownloadState, UploadState};
use karma_proto::peer::{FileEntry, SearchResponse, SharedFileList, SharedFolder};
use karma_store::StoredDownload;

pub fn download(d: &StoredDownload) -> api::Download {
    api::Download {
        id: d.id,
        username: d.request.username.clone(),
        path: d.request.path.clone(),
        directory: d.request.directory.to_string_lossy().into_owned(),
        size: match d.state {
            DownloadState::Starting { size }
            | DownloadState::Transferring { size, .. }
            | DownloadState::Completed { size, .. } => Some(size),
            _ => d.expected_size,
        },
        state: download_state(&d.state),
        sources: d.sources,
        origin: d
            .origin
            .clone()
            .map(|(username, path)| api::Origin { username, path }),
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

pub fn search_result(username: String, response: SearchResponse) -> api::SearchResult {
    api::SearchResult {
        username,
        slot_free: response.slot_free,
        upload_speed: response.upload_speed,
        queue_length: response.queue_length,
        // Private files can't be downloaded by us; leave them out.
        files: response.files.into_iter().map(file).collect(),
    }
}

pub fn file(f: FileEntry) -> api::File {
    let a = f.attributes;
    api::File {
        path: f.name,
        size: f.size,
        bitrate: a.bitrate,
        duration: a.duration,
        vbr: a.vbr,
        sample_rate: a.sample_rate,
        bit_depth: a.bit_depth,
    }
}

/// A share listing, with each file's full remote path so it can be passed
/// straight to a download. Takes the listing apart on the way, so the memory
/// of a huge one isn't needed twice.
pub fn shares(username: &str, list: SharedFileList) -> api::Shares {
    let folder = |folder: SharedFolder| {
        let path = folder.path;
        api::Folder {
            files: folder
                .files
                .into_iter()
                .map(|mut f| {
                    f.name = format!("{path}\\{}", f.name);
                    file(f)
                })
                .collect(),
            path,
        }
    };
    api::Shares {
        username: username.to_owned(),
        folders: list.folders.into_iter().map(folder).collect(),
    }
}

pub fn upload_state(state: &UploadState) -> api::UploadState {
    match state.clone() {
        UploadState::Queued => api::UploadState::Queued,
        UploadState::Starting { size } => api::UploadState::Starting { size },
        UploadState::Transferring { bytes, size } => api::UploadState::Transferring { bytes, size },
        UploadState::Completed { size } => api::UploadState::Completed { size },
        UploadState::Failed { reason } => api::UploadState::Failed { reason },
        UploadState::Cancelled => api::UploadState::Cancelled,
    }
}
