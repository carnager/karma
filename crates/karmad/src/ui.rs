//! The web UI, built from `web/` and embedded in the binary.
//!
//! `npm run build` in `web/` writes `web/dist`, which release builds embed.
//! Debug builds read it from disk on every request, so a rebuilt UI shows up
//! without recompiling the daemon. Without a build, `/` explains how to make
//! one.

use axum::Router;
use axum::http::{StatusCode, Uri, header};
use axum::response::{Html, IntoResponse, Response};
use rust_embed::Embed;

#[derive(Embed)]
#[folder = "../../web/dist"]
#[allow_missing = true]
struct Assets;

pub fn router() -> Router {
    Router::new().fallback(serve)
}

async fn serve(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    if let Some(response) = file(path) {
        return response;
    }
    // Client-side routes all render the app; real files with extensions
    // that don't exist are 404s.
    let extension = std::path::Path::new(path).extension();
    if extension.is_some_and(|e| !e.eq_ignore_ascii_case("html")) {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    }
    file("index.html").unwrap_or_else(not_built)
}

fn file(path: &str) -> Option<Response> {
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
            ],
            asset.data,
        )
            .into_response(),
    )
}

fn not_built() -> Response {
    (
        StatusCode::NOT_FOUND,
        Html(
            "<!doctype html><title>karmad</title><p>The web UI isn't built. Run \
             <code>npm install &amp;&amp; npm run build</code> in <code>web/</code>, \
             then rebuild karmad. The API is at <code>/api/v1</code>.</p>",
        ),
    )
        .into_response()
}
