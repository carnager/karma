//! The web UI, built from `web/` and embedded in the binary.
//!
//! `npm run build` in `web/` writes `web/dist`, which release builds embed.
//! Debug builds read it from disk on every request, so a rebuilt UI shows up
//! without recompiling the daemon. Without a build, `/` explains how to make
//! one.

use std::path::{Component, Path};

use axum::Router;
use axum::http::{StatusCode, Uri, header};
use axum::response::{Html, IntoResponse, Response};
use rust_embed::Embed;

const CSP_FRAME_ANCESTORS: &str = "frame-ancestors 'none'";

#[derive(Embed)]
#[folder = "../../web/dist"]
#[allow_missing = true]
struct Assets;

pub fn router() -> Router {
    Router::new().fallback(serve)
}

fn is_safe_asset_path(path: &str) -> bool {
    if path.is_empty() {
        return true;
    }
    if path.contains('\\') || path.contains('\0') {
        return false;
    }
    Path::new(path)
        .components()
        .all(|c| matches!(c, Component::Normal(_)))
}

async fn serve(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    if !is_safe_asset_path(path) {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    }
    if let Some(response) = file(path) {
        return response;
    }
    // Client-side routes all render the app; real files with extensions
    // that don't exist are 404s.
    let extension = Path::new(path).extension();
    if extension.is_some_and(|e| !e.eq_ignore_ascii_case("html")) {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    }
    file("index.html").unwrap_or_else(not_built)
}

fn file(path: &str) -> Option<Response> {
    if !is_safe_asset_path(path) {
        return None;
    }
    let path = if path.is_empty() { "index.html" } else { path };
    let asset = Assets::get(path)?;
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    // Vite puts a content hash in asset names, so they never change.
    let cache = if path.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    Some(
        (
            [
                (header::CONTENT_TYPE, mime.as_ref().to_owned()),
                (header::CACHE_CONTROL, cache.to_owned()),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
                (header::X_FRAME_OPTIONS, "DENY".to_owned()),
                (
                    header::CONTENT_SECURITY_POLICY,
                    CSP_FRAME_ANCESTORS.to_owned(),
                ),
                (header::REFERRER_POLICY, "no-referrer".to_owned()),
            ],
            asset.data,
        )
            .into_response(),
    )
}

fn not_built() -> Response {
    (
        StatusCode::NOT_FOUND,
        [
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::X_FRAME_OPTIONS, "DENY"),
            (header::CONTENT_SECURITY_POLICY, CSP_FRAME_ANCESTORS),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
        Html(
            "<!doctype html><title>karmad</title><p>The web UI isn't built. Run \
             <code>npm install &amp;&amp; npm run build</code> in <code>web/</code>, \
             then rebuild karmad. The API is at <code>/api/v1</code>.</p>",
        ),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_traversal_asset_paths() {
        assert!(is_safe_asset_path(""));
        assert!(is_safe_asset_path("index.html"));
        assert!(is_safe_asset_path("assets/app.js"));
        assert!(!is_safe_asset_path("../Cargo.toml"));
        assert!(!is_safe_asset_path("assets/../../etc/passwd"));
        assert!(!is_safe_asset_path("..\\Cargo.toml"));
        assert!(!is_safe_asset_path("/etc/passwd"));
        assert!(!is_safe_asset_path("./index.html"));
    }
}
