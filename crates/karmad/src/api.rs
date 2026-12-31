//! The HTTP and WebSocket API.

use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use karma_api::{
    ApiError, Connection, Conversation, DirListing, Download, DownloadState, Event, File, Folder,
    Message as PrivateMessage, NetworkInterfaces, NewDownloads, NewMessage, NewSearch, NewVpn,
    NewWish, PortFailure, PortMapping, PortMethod, Presence, Removed, Room, RoomDetails, RoomInfo,
    RoomMessage, ScheduledWish, Search, SearchResult, SearchResults, Settings, SettingsUpdate,
    ShareStatus, Shares, Source, Status, SwitchDownloads, Timer, Timers, Upload, UploadState, User,
    UserInfo, UserUpdate, VpnSetup, Wish, WishResult, WishResults, WishUpdate,
};
use serde::Deserialize;
use tokio::sync::broadcast::error::RecvError;
use utoipa::openapi::security::{HttpAuthScheme, HttpBuilder, SecurityScheme};
use utoipa::{Modify, OpenApi};

use crate::daemon::{Daemon, DaemonError};
use crate::token;

#[derive(Clone)]
struct AppState {
    daemon: Arc<Daemon>,
    token: Arc<str>,
}

/// The API's routes. Everything but the `OpenAPI` document needs the token,
/// as `Authorization: Bearer <token>` or, for the WebSocket, `?token=`.
pub fn router(daemon: Arc<Daemon>, token: &str) -> Router {
    let state = AppState {
        daemon,
        token: token.into(),
    };
    let protected = Router::new()
        .route("/status", get(status))
        .route("/connect", post(connect))
        .route("/disconnect", post(disconnect))
        .route("/searches", get(list_searches).post(start_search))
        .route("/searches/{id}", get(search_results).delete(remove_search))
        .route(
            "/downloads",
            get(list_downloads)
                .post(add_downloads)
                .delete(clear_downloads),
        )
        .route("/downloads/{id}", axum::routing::delete(remove_download))
        .route("/downloads/{id}/retry", post(retry_download))
        .route("/downloads/{id}/sources", get(download_sources))
        .route("/downloads/switch", post(switch_downloads))
        .route("/uploads", get(list_uploads).delete(clear_uploads))
        .route("/uploads/{id}", axum::routing::delete(remove_upload))
        .route("/users", get(known_users))
        .route("/users/{username}", axum::routing::put(update_user))
        .route(
            "/profile/picture",
            get(profile_picture)
                .put(set_profile_picture)
                .delete(remove_profile_picture),
        )
        .route("/rooms", get(rooms))
        .route("/rooms/public", get(public_rooms))
        .route(
            "/rooms/joined/{name}",
            get(room).put(join_room).post(say).delete(leave_room),
        )
        .route("/rooms/joined/{name}/read", post(room_read))
        .route("/users/{username}/info", get(user_info))
        .route("/users/{username}/picture", get(user_picture))
        .route("/users/{username}/shares", get(user_shares))
        .route("/settings", get(get_settings).put(update_settings))
        .route("/directories", get(list_directories))
        .route("/network-interfaces", get(network_interfaces))
        .route("/vpn", post(set_up_vpn))
        .route("/vpn/{name}", axum::routing::delete(remove_vpn))
        .route("/vpn/{name}/start", post(start_vpn))
        .route("/shares", get(share_status))
        .route("/shares/rescan", post(rescan_shares))
        .route("/conversations", get(list_conversations))
        .route(
            "/conversations/{username}",
            get(list_messages)
                .post(send_message)
                .delete(remove_conversation),
        )
        .route("/conversations/{username}/read", post(mark_read))
        .route("/wishes", get(list_wishes).post(add_wish))
        .route(
            "/wishes/{id}",
            get(wish_results).put(update_wish).delete(remove_wish),
        )
        .route("/wishes/{id}/seen", post(wish_seen))
        .route("/timers", get(timers))
        .route("/events", get(events))
        .route_layer(middleware::from_fn_with_state(state.clone(), require_token));
    let api = Router::new()
        .route("/openapi.json", get(openapi))
        .merge(protected)
        .fallback(not_found)
        .with_state(state);
    Router::new().nest(karma_api::PREFIX, api)
}

#[derive(OpenApi)]
#[openapi(
    info(
        title = "karmad",
        description = "Karma's Soulseek daemon. Every route but this document needs the token \
                       printed by `karmad token`: `Authorization: Bearer <token>`, or \
                       `?token=<token>` for the WebSocket."
    ),
    paths(
        status,
        connect,
        disconnect,
        list_searches,
        start_search,
        search_results,
        remove_search,
        list_downloads,
        add_downloads,
        remove_download,
        clear_downloads,
        retry_download,
        download_sources,
        switch_downloads,
        list_uploads,
        clear_uploads,
        remove_upload,
        user_info,
        user_picture,
        user_shares,
        get_settings,
        update_settings,
        list_directories,
        network_interfaces,
        set_up_vpn,
        start_vpn,
        remove_vpn,
        share_status,
        rescan_shares,
        list_conversations,
        list_messages,
        send_message,
        mark_read,
        remove_conversation,
        list_wishes,
        add_wish,
        wish_results,
        update_wish,
        wish_seen,
        remove_wish,
        timers,
        known_users,
        update_user,
        profile_picture,
        set_profile_picture,
        remove_profile_picture,
        rooms,
        public_rooms,
        room,
        join_room,
        say,
        leave_room,
        room_read,
        events
    ),
    components(schemas(
        Status,
        Connection,
        NewSearch,
        Search,
        SearchResults,
        SearchResult,
        File,
        NewDownloads,
        Download,
        DownloadState,
        Event,
        Upload,
        UploadState,
        UserInfo,
        Shares,
        Folder,
        Removed,
        Settings,
        SettingsUpdate,
        DirListing,
        NetworkInterfaces,
        NewVpn,
        VpnSetup,
        ShareStatus,
        PortMapping,
        PortMethod,
        PortFailure,
        Source,
        SwitchDownloads,
        User,
        UserUpdate,
        Presence,
        Room,
        RoomInfo,
        RoomMessage,
        RoomDetails,
        PrivateMessage,
        Conversation,
        NewMessage,
        Wish,
        NewWish,
        WishUpdate,
        WishResult,
        WishResults,
        Timer,
        ScheduledWish,
        Timers,
        ApiError
    )),
    modifiers(&BearerAuth),
    security(("token" = []))
)]
pub struct ApiDoc;

struct BearerAuth;

impl Modify for BearerAuth {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        let components = openapi.components.get_or_insert_with(Default::default);
        components.add_security_scheme(
            "token",
            SecurityScheme::Http(HttpBuilder::new().scheme(HttpAuthScheme::Bearer).build()),
        );
    }
}

async fn openapi() -> Json<utoipa::openapi::OpenApi> {
    Json(ApiDoc::openapi())
}

#[derive(Deserialize)]
struct TokenQuery {
    token: Option<String>,
}

async fn require_token(
    State(state): State<AppState>,
    Query(query): Query<TokenQuery>,
    request: Request,
    next: Next,
) -> Response {
    let header = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    let given = header.or(query.token.as_deref());
    match given {
        Some(given) if token::matches(&state.token, given) => next.run(request).await,
        _ => error(StatusCode::UNAUTHORIZED, "missing or wrong token"),
    }
}

fn error(status: StatusCode, message: impl Into<String>) -> Response {
    let body = ApiError {
        error: message.into(),
    };
    (status, Json(body)).into_response()
}

impl IntoResponse for DaemonError {
    fn into_response(self) -> Response {
        let status = match &self {
            Self::NotConnected => StatusCode::SERVICE_UNAVAILABLE,
            Self::NotFound(_) => StatusCode::NOT_FOUND,
            Self::BadRequest(_) => StatusCode::BAD_REQUEST,
            Self::Store(_) => StatusCode::INTERNAL_SERVER_ERROR,
            Self::Peer(_) => StatusCode::BAD_GATEWAY,
            Self::Timeout(_) => StatusCode::GATEWAY_TIMEOUT,
            Self::Conflict(_) => StatusCode::CONFLICT,
        };
        error(status, self.to_string())
    }
}

async fn not_found() -> Response {
    error(StatusCode::NOT_FOUND, "no such route")
}

/// The daemon and its connection.
#[utoipa::path(get, path = "/api/v1/status", responses((status = 200, body = Status)))]
async fn status(State(state): State<AppState>) -> Json<Status> {
    Json(state.daemon.status())
}

/// Go offline until explicitly connected or the daemon restarts.
#[utoipa::path(post, path = "/api/v1/disconnect", responses((status = 202)))]
async fn disconnect(State(state): State<AppState>) -> StatusCode {
    state.daemon.disconnect();
    StatusCode::ACCEPTED
}

/// Go online, skip the wait before the next retry, or take the account
/// back after it was used elsewhere.
#[utoipa::path(post, path = "/api/v1/connect", responses((status = 202)))]
async fn connect(State(state): State<AppState>) -> StatusCode {
    state.daemon.connect_now();
    StatusCode::ACCEPTED
}

/// Searches of this daemon run, oldest first.
#[utoipa::path(get, path = "/api/v1/searches", responses((status = 200, body = [Search])))]
async fn list_searches(State(state): State<AppState>) -> Json<Vec<Search>> {
    Json(state.daemon.searches())
}

/// Start a search. Results arrive as `search_result` events and collect
/// under `/searches/{id}`.
#[utoipa::path(
    post,
    path = "/api/v1/searches",
    request_body = NewSearch,
    responses(
        (status = 201, body = Search),
        (status = 400, body = ApiError),
        (status = 503, description = "not connected", body = ApiError)
    )
)]
async fn start_search(
    State(state): State<AppState>,
    Json(new): Json<NewSearch>,
) -> Result<(StatusCode, Json<Search>), DaemonError> {
    let search = state.daemon.start_search(&new.query)?;
    Ok((StatusCode::CREATED, Json(search)))
}

/// A search and its results so far.
#[utoipa::path(
    get,
    path = "/api/v1/searches/{id}",
    params(("id" = u32, Path)),
    responses((status = 200, body = SearchResults), (status = 404, body = ApiError))
)]
async fn search_results(
    State(state): State<AppState>,
    Path(id): Path<u32>,
) -> Result<Json<SearchResults>, DaemonError> {
    state.daemon.search_results(id).map(Json)
}

/// Forget a search and its results.
#[utoipa::path(
    delete,
    path = "/api/v1/searches/{id}",
    params(("id" = u32, Path)),
    responses((status = 204), (status = 404, body = ApiError))
)]
async fn remove_search(
    State(state): State<AppState>,
    Path(id): Path<u32>,
) -> Result<StatusCode, DaemonError> {
    state.daemon.remove_search(id)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Every download the daemon remembers, oldest first.
#[utoipa::path(get, path = "/api/v1/downloads", responses((status = 200, body = [Download])))]
async fn list_downloads(State(state): State<AppState>) -> Result<Json<Vec<Download>>, DaemonError> {
    state.daemon.downloads().map(Json)
}

/// Queue files from one user. Works while disconnected too: the files are
/// remembered and requested once connected.
#[utoipa::path(
    post,
    path = "/api/v1/downloads",
    request_body = NewDownloads,
    responses((status = 201, body = [Download]), (status = 400, body = ApiError))
)]
async fn add_downloads(
    State(state): State<AppState>,
    Json(new): Json<NewDownloads>,
) -> Result<(StatusCode, Json<Vec<Download>>), DaemonError> {
    let added = state.daemon.add_downloads(new)?;
    Ok((StatusCode::CREATED, Json(added)))
}

/// Cancel a download if it's running, and forget it. A partial file stays
/// on disk, so queueing the same file again resumes it.
#[utoipa::path(
    delete,
    path = "/api/v1/downloads/{id}",
    params(("id" = u64, Path)),
    responses((status = 204), (status = 404, body = ApiError))
)]
async fn remove_download(
    State(state): State<AppState>,
    Path(id): Path<u64>,
) -> Result<StatusCode, DaemonError> {
    state.daemon.remove_download(id)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, utoipa::IntoParams)]
struct ClearQuery {
    /// `finished` (completed, failed and cancelled), `completed`, `failed`
    /// or `cancelled`.
    state: Option<String>,
}

/// Forget finished downloads in bulk. `state` is required so a bare DELETE
/// can't wipe the list.
#[utoipa::path(
    delete,
    path = "/api/v1/downloads",
    params(ClearQuery),
    responses((status = 200, body = Removed), (status = 400, body = ApiError))
)]
async fn clear_downloads(
    State(state): State<AppState>,
    Query(query): Query<ClearQuery>,
) -> Result<Json<Removed>, DaemonError> {
    let Some(which) = query.state else {
        return Err(DaemonError::BadRequest(
            "pass ?state=finished (or completed, failed, cancelled)".into(),
        ));
    };
    let ids = state.daemon.clear_downloads(&which)?;
    Ok(Json(Removed { ids }))
}

/// Others who have the very same file as a download, the most promising
/// first. They come from search results, so searching finds more.
#[utoipa::path(
    get,
    path = "/api/v1/downloads/{id}/sources",
    params(("id" = u64, Path)),
    responses((status = 200, body = [Source]), (status = 404, body = ApiError))
)]
async fn download_sources(
    State(state): State<AppState>,
    Path(id): Path<u64>,
) -> Result<Json<Vec<Source>>, DaemonError> {
    state.daemon.download_sources(id).map(Json)
}

/// Get downloads from someone else who has the very same files. Answers
/// with those that were switched; others have no other source, or are done.
#[utoipa::path(
    post,
    path = "/api/v1/downloads/switch",
    request_body = SwitchDownloads,
    responses((status = 200, body = [Download]))
)]
async fn switch_downloads(
    State(state): State<AppState>,
    Json(request): Json<SwitchDownloads>,
) -> Result<Json<Vec<Download>>, DaemonError> {
    state.daemon.switch_downloads(&request).map(Json)
}

/// Start a failed or cancelled download again. A partial file resumes.
#[utoipa::path(
    post,
    path = "/api/v1/downloads/{id}/retry",
    params(("id" = u64, Path)),
    responses(
        (status = 200, body = Download),
        (status = 404, body = ApiError),
        (status = 409, description = "not failed or cancelled", body = ApiError)
    )
)]
async fn retry_download(
    State(state): State<AppState>,
    Path(id): Path<u64>,
) -> Result<Json<Download>, DaemonError> {
    state.daemon.retry_download(id).map(Json)
}

/// Files others download from us, oldest first.
#[utoipa::path(get, path = "/api/v1/uploads", responses((status = 200, body = [Upload])))]
async fn list_uploads(State(state): State<AppState>) -> Json<Vec<Upload>> {
    Json(state.daemon.uploads())
}

/// Forget completed, failed and cancelled uploads.
#[utoipa::path(delete, path = "/api/v1/uploads", responses((status = 200, body = Removed)))]
async fn clear_uploads(State(state): State<AppState>) -> Json<Removed> {
    Json(Removed {
        ids: state.daemon.clear_uploads(),
    })
}

/// Cancel an upload if it's still going (the user is told), and forget it.
#[utoipa::path(
    delete,
    path = "/api/v1/uploads/{id}",
    params(("id" = u64, Path)),
    responses((status = 204), (status = 404, body = ApiError))
)]
async fn remove_upload(
    State(state): State<AppState>,
    Path(id): Path<u64>,
) -> Result<StatusCode, DaemonError> {
    state.daemon.remove_upload(id)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Ask a user about themselves.
#[utoipa::path(
    get,
    path = "/api/v1/users/{username}/info",
    params(("username" = String, Path)),
    responses(
        (status = 200, body = UserInfo),
        (status = 502, description = "user offline or unreachable", body = ApiError),
        (status = 503, description = "not connected", body = ApiError),
        (status = 504, description = "no answer in time", body = ApiError)
    )
)]
async fn user_info(
    State(state): State<AppState>,
    Path(username): Path<String>,
) -> Result<Json<UserInfo>, DaemonError> {
    state.daemon.user_info(&username).await.map(Json)
}

/// A user's picture, as the image they set.
#[utoipa::path(
    get,
    path = "/api/v1/users/{username}/picture",
    params(("username" = String, Path)),
    responses(
        (status = 200, description = "the image", content_type = "image/*"),
        (status = 404, description = "no picture", body = ApiError),
        (status = 502, body = ApiError)
    )
)]
async fn user_picture(
    State(state): State<AppState>,
    Path(username): Path<String>,
) -> Result<Response, DaemonError> {
    let picture = state
        .daemon
        .user_picture(&username)
        .await?
        .ok_or(DaemonError::NotFound("picture"))?;
    let content_type = image_type(&picture);
    Ok((
        [
            (header::CONTENT_TYPE, content_type),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        picture,
    )
        .into_response())
}

/// The image format from its first bytes; clients don't say.
fn image_type(data: &[u8]) -> &'static str {
    match data {
        [0x89, b'P', b'N', b'G', ..] => "image/png",
        [0xFF, 0xD8, 0xFF, ..] => "image/jpeg",
        [b'G', b'I', b'F', b'8', ..] => "image/gif",
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => "image/webp",
        [b'B', b'M', ..] => "image/bmp",
        _ => "application/octet-stream",
    }
}

/// Browse a user's shares. Large collections take a while to arrive.
#[utoipa::path(
    get,
    path = "/api/v1/users/{username}/shares",
    params(("username" = String, Path)),
    responses(
        (status = 200, body = Shares),
        (status = 502, description = "user offline or unreachable", body = ApiError),
        (status = 503, description = "not connected", body = ApiError),
        (status = 504, description = "no answer in time", body = ApiError)
    )
)]
async fn user_shares(
    State(state): State<AppState>,
    Path(username): Path<String>,
) -> Result<Json<Shares>, DaemonError> {
    state.daemon.shares(&username).await.map(Json)
}

/// The users we have private messages with, latest first.
#[utoipa::path(get, path = "/api/v1/conversations", responses((status = 200, body = [Conversation])))]
async fn list_conversations(
    State(state): State<AppState>,
) -> Result<Json<Vec<Conversation>>, DaemonError> {
    state.daemon.conversations().map(Json)
}

#[derive(Deserialize, utoipa::IntoParams)]
struct MessagesQuery {
    /// Only messages older than the one with this id.
    before: Option<i64>,
}

/// The latest messages with a user, oldest first, up to 200.
#[utoipa::path(
    get,
    path = "/api/v1/conversations/{username}",
    params(("username" = String, Path), MessagesQuery),
    responses((status = 200, body = [PrivateMessage]))
)]
async fn list_messages(
    State(state): State<AppState>,
    Path(username): Path<String>,
    Query(query): Query<MessagesQuery>,
) -> Result<Json<Vec<PrivateMessage>>, DaemonError> {
    state.daemon.messages(&username, query.before).map(Json)
}

/// Send a private message. The server delivers it later if the user is
/// offline; there's no confirmation either way.
#[utoipa::path(
    post,
    path = "/api/v1/conversations/{username}",
    params(("username" = String, Path)),
    request_body = NewMessage,
    responses(
        (status = 201, body = PrivateMessage),
        (status = 400, body = ApiError),
        (status = 503, description = "not connected", body = ApiError)
    )
)]
async fn send_message(
    State(state): State<AppState>,
    Path(username): Path<String>,
    Json(new): Json<NewMessage>,
) -> Result<(StatusCode, Json<PrivateMessage>), DaemonError> {
    let sent = state.daemon.send_message(&username, &new.text)?;
    Ok((StatusCode::CREATED, Json(sent)))
}

/// Mark a user's messages as read.
#[utoipa::path(
    post,
    path = "/api/v1/conversations/{username}/read",
    params(("username" = String, Path)),
    responses((status = 204))
)]
async fn mark_read(
    State(state): State<AppState>,
    Path(username): Path<String>,
) -> Result<StatusCode, DaemonError> {
    state.daemon.mark_read(&username)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Forget all messages with a user.
#[utoipa::path(
    delete,
    path = "/api/v1/conversations/{username}",
    params(("username" = String, Path)),
    responses((status = 204), (status = 404, body = ApiError))
)]
async fn remove_conversation(
    State(state): State<AppState>,
    Path(username): Path<String>,
) -> Result<StatusCode, DaemonError> {
    state.daemon.remove_conversation(&username)?;
    Ok(StatusCode::NO_CONTENT)
}

/// The wishlist, oldest first.
#[utoipa::path(get, path = "/api/v1/wishes", responses((status = 200, body = [Wish])))]
async fn list_wishes(State(state): State<AppState>) -> Result<Json<Vec<Wish>>, DaemonError> {
    state.daemon.wishes().map(Json)
}

/// Add a wish. It's searched for now if connected, and then in turn with
/// the others, at the pace the server sets.
#[utoipa::path(
    post,
    path = "/api/v1/wishes",
    request_body = NewWish,
    responses(
        (status = 201, body = Wish),
        (status = 400, body = ApiError),
        (status = 409, description = "on the list already", body = ApiError)
    )
)]
async fn add_wish(
    State(state): State<AppState>,
    Json(new): Json<NewWish>,
) -> Result<(StatusCode, Json<Wish>), DaemonError> {
    Ok((StatusCode::CREATED, Json(state.daemon.add_wish(&new)?)))
}

/// A wish and everything found for it.
#[utoipa::path(
    get,
    path = "/api/v1/wishes/{id}",
    params(("id" = i64, Path)),
    responses((status = 200, body = WishResults), (status = 404, body = ApiError))
)]
async fn wish_results(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<WishResults>, DaemonError> {
    state.daemon.wish_results(id).map(Json)
}

/// Pause or resume background searching for a wish.
#[utoipa::path(
    put,
    path = "/api/v1/wishes/{id}",
    params(("id" = i64, Path)),
    request_body = WishUpdate,
    responses((status = 200, body = Wish), (status = 404, body = ApiError))
)]
async fn update_wish(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(update): Json<WishUpdate>,
) -> Result<Json<Wish>, DaemonError> {
    state.daemon.update_wish(id, &update).map(Json)
}

/// Mark a wish's results as looked at.
#[utoipa::path(
    post,
    path = "/api/v1/wishes/{id}/seen",
    params(("id" = i64, Path)),
    responses((status = 204))
)]
async fn wish_seen(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<StatusCode, DaemonError> {
    state.daemon.wish_seen(id)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Forget a wish and its results.
#[utoipa::path(
    delete,
    path = "/api/v1/wishes/{id}",
    params(("id" = i64, Path)),
    responses((status = 204), (status = 404, body = ApiError))
)]
async fn remove_wish(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<StatusCode, DaemonError> {
    state.daemon.remove_wish(id)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Scheduled background timers and upcoming wishlist rotation.
#[utoipa::path(get, path = "/api/v1/timers", responses((status = 200, body = Timers)))]
async fn timers(State(state): State<AppState>) -> Result<Json<Timers>, DaemonError> {
    state.daemon.timers().map(Json)
}

/// Buddies, and others we keep something about.
#[utoipa::path(
    get,
    path = "/api/v1/users",
    responses((status = 200, body = [User]))
)]
async fn known_users(State(state): State<AppState>) -> Json<Vec<User>> {
    Json(state.daemon.known_users())
}

/// Change what we keep about a user: buddy, blocked, preferred, a note.
#[utoipa::path(
    put,
    path = "/api/v1/users/{username}",
    params(("username" = String, Path)),
    request_body = UserUpdate,
    responses((status = 200, body = User), (status = 400, body = ApiError))
)]
async fn update_user(
    State(state): State<AppState>,
    Path(username): Path<String>,
    Json(update): Json<UserUpdate>,
) -> Result<Json<User>, DaemonError> {
    state.daemon.update_user(&username, &update).map(Json)
}

/// Our own picture.
#[utoipa::path(
    get,
    path = "/api/v1/profile/picture",
    responses((status = 200, description = "the image", content_type = "image/*"), (status = 404, body = ApiError))
)]
async fn profile_picture(State(state): State<AppState>) -> Result<Response, DaemonError> {
    let picture = state
        .daemon
        .profile_picture()
        .ok_or(DaemonError::NotFound("picture"))?;
    let kind = crate::image_type(&picture).unwrap_or("application/octet-stream");
    Ok((
        [
            (header::CONTENT_TYPE, kind),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        picture.as_ref().clone(),
    )
        .into_response())
}

/// Set our picture: a JPEG, PNG, GIF or WebP image of up to 512 KB.
#[utoipa::path(
    put,
    path = "/api/v1/profile/picture",
    request_body(content = Vec<u8>, content_type = "application/octet-stream"),
    responses((status = 204), (status = 400, body = ApiError))
)]
async fn set_profile_picture(
    State(state): State<AppState>,
    picture: axum::body::Bytes,
) -> Result<StatusCode, DaemonError> {
    state.daemon.set_profile_picture(Some(picture.to_vec()))?;
    Ok(StatusCode::NO_CONTENT)
}

/// Remove our picture.
#[utoipa::path(
    delete,
    path = "/api/v1/profile/picture",
    responses((status = 204))
)]
async fn remove_profile_picture(State(state): State<AppState>) -> Result<StatusCode, DaemonError> {
    state.daemon.set_profile_picture(None)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Chat rooms we are in.
#[utoipa::path(
    get,
    path = "/api/v1/rooms",
    responses((status = 200, body = [Room]))
)]
async fn rooms(State(state): State<AppState>) -> Json<Vec<Room>> {
    Json(state.daemon.rooms())
}

/// All public rooms, biggest first. If the list is old, a newer one is
/// asked for, and a `rooms_listed` event tells when it is there.
#[utoipa::path(
    get,
    path = "/api/v1/rooms/public",
    responses((status = 200, body = [RoomInfo]))
)]
async fn public_rooms(State(state): State<AppState>) -> Json<Vec<RoomInfo>> {
    Json(state.daemon.list_rooms())
}

/// A room of ours, with its users and messages.
#[utoipa::path(
    get,
    path = "/api/v1/rooms/joined/{name}",
    params(("name" = String, Path)),
    responses((status = 200, body = RoomDetails), (status = 404, body = ApiError))
)]
async fn room(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<RoomDetails>, DaemonError> {
    state.daemon.room(&name).map(Json)
}

/// Enter a room, now and after every reconnect. It is made if it does not
/// exist.
#[utoipa::path(
    put,
    path = "/api/v1/rooms/joined/{name}",
    params(("name" = String, Path)),
    responses((status = 200, body = Room), (status = 400, body = ApiError), (status = 503, description = "not connected", body = ApiError))
)]
async fn join_room(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Room>, DaemonError> {
    state.daemon.join_room(&name).map(Json)
}

/// Say something in a room. It shows up as an event once the server passes
/// it on.
#[utoipa::path(
    post,
    path = "/api/v1/rooms/joined/{name}",
    params(("name" = String, Path)),
    request_body = NewMessage,
    responses((status = 202), (status = 400, body = ApiError), (status = 404, body = ApiError), (status = 409, description = "not in the room yet", body = ApiError), (status = 503, description = "not connected", body = ApiError))
)]
async fn say(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Json(new): Json<NewMessage>,
) -> Result<StatusCode, DaemonError> {
    state.daemon.say(&name, &new.text)?;
    Ok(StatusCode::ACCEPTED)
}

/// Leave a room.
#[utoipa::path(
    delete,
    path = "/api/v1/rooms/joined/{name}",
    params(("name" = String, Path)),
    responses((status = 204), (status = 404, body = ApiError))
)]
async fn leave_room(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> Result<StatusCode, DaemonError> {
    state.daemon.leave_room(&name)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Mark the messages of a room as read.
#[utoipa::path(
    post,
    path = "/api/v1/rooms/joined/{name}/read",
    params(("name" = String, Path)),
    responses((status = 204), (status = 404, body = ApiError))
)]
async fn room_read(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> Result<StatusCode, DaemonError> {
    state.daemon.room_read(&name)?;
    Ok(StatusCode::NO_CONTENT)
}

/// The directories for downloads and shares.
#[utoipa::path(get, path = "/api/v1/settings", responses((status = 200, body = Settings)))]
async fn get_settings(State(state): State<AppState>) -> Json<Settings> {
    Json(state.daemon.settings())
}

/// Change settings. They are checked (download folders are created, shared
/// folders must exist), saved to the config file and applied at once.
#[utoipa::path(
    put,
    path = "/api/v1/settings",
    request_body = SettingsUpdate,
    responses((status = 200, body = Settings), (status = 400, body = ApiError))
)]
async fn update_settings(
    State(state): State<AppState>,
    Json(update): Json<SettingsUpdate>,
) -> Result<Json<Settings>, DaemonError> {
    state.daemon.update_settings(&update).map(Json)
}

/// What we share, and how a running scan is getting on.
#[utoipa::path(get, path = "/api/v1/shares", responses((status = 200, body = ShareStatus)))]
async fn share_status(State(state): State<AppState>) -> Json<ShareStatus> {
    Json(state.daemon.share_status())
}

/// Scan the shared folders again, e.g. after adding music. Progress arrives
/// as `shares` events.
#[utoipa::path(post, path = "/api/v1/shares/rescan", responses((status = 202)))]
async fn rescan_shares(State(state): State<AppState>) -> StatusCode {
    state.daemon.rescan_shares();
    StatusCode::ACCEPTED
}

#[derive(Deserialize, utoipa::IntoParams)]
struct DirectoriesQuery {
    /// Absolute path or `~/…`; the home directory if left out.
    path: Option<String>,
}

/// Subfolders of a folder on the daemon's machine, to pick directories
/// from a client on another machine.
#[utoipa::path(
    get,
    path = "/api/v1/directories",
    params(DirectoriesQuery),
    responses((status = 200, body = DirListing), (status = 400, body = ApiError))
)]
async fn list_directories(
    State(state): State<AppState>,
    Query(query): Query<DirectoriesQuery>,
) -> Result<Json<DirListing>, DaemonError> {
    state
        .daemon
        .list_directories(query.path.as_deref())
        .map(Json)
}

/// Network interfaces of the daemon's machine, to pick a VPN's.
#[utoipa::path(
    get,
    path = "/api/v1/network-interfaces",
    responses((status = 200, body = NetworkInterfaces))
)]
async fn network_interfaces(State(state): State<AppState>) -> Json<NetworkInterfaces> {
    Json(state.daemon.network_interfaces().await)
}

/// Start a VPN Karma made.
#[utoipa::path(
    post,
    path = "/api/v1/vpn/{name}/start",
    params(("name" = String, Path)),
    responses((status = 204), (status = 400, body = ApiError))
)]
async fn start_vpn(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> Result<StatusCode, DaemonError> {
    state.daemon.start_vpn(&name).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Remove a VPN Karma made. It must not be in use.
#[utoipa::path(
    delete,
    path = "/api/v1/vpn/{name}",
    params(("name" = String, Path)),
    responses((status = 204), (status = 400, body = ApiError), (status = 409, body = ApiError))
)]
async fn remove_vpn(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> Result<StatusCode, DaemonError> {
    state.daemon.remove_vpn(&name).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Have Karma use a VPN, and only it, from the provider's `WireGuard` config.
/// `NetworkManager` starts it where it lets us. Elsewhere the answer says how to,
/// which needs root, and Karma stays offline until then.
#[utoipa::path(
    post,
    path = "/api/v1/vpn",
    request_body = NewVpn,
    responses((status = 200, body = VpnSetup), (status = 400, body = ApiError))
)]
async fn set_up_vpn(
    State(state): State<AppState>,
    Json(new): Json<NewVpn>,
) -> Result<Json<VpnSetup>, DaemonError> {
    state.daemon.set_up_vpn(&new).await.map(Json)
}

/// WebSocket of `Event`s as JSON text messages, starting with the current
/// status.
#[utoipa::path(
    get,
    path = "/api/v1/events",
    params(("token" = Option<String>, Query, description = "the API token, for clients that can't set headers")),
    responses((status = 101, description = "WebSocket of Event messages", body = Event))
)]
async fn events(State(state): State<AppState>, ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(move |socket| stream_events(socket, state.daemon))
}

async fn stream_events(mut socket: WebSocket, daemon: Arc<Daemon>) {
    let mut events = daemon.subscribe();
    if send(&mut socket, &Event::Status(daemon.status()))
        .await
        .is_err()
    {
        return;
    }
    loop {
        let event = tokio::select! {
            event = events.recv() => match event {
                Ok(event) => event,
                Err(RecvError::Lagged(missed)) => Event::Lagged { missed },
                Err(RecvError::Closed) => return,
            },
            incoming = socket.recv() => match incoming {
                // We don't expect messages; just notice when the client leaves.
                Some(Ok(Message::Close(_)) | Err(_)) | None => return,
                Some(Ok(_)) => continue,
            },
        };
        if send(&mut socket, &event).await.is_err() {
            return;
        }
    }
}

async fn send(socket: &mut WebSocket, event: &Event) -> Result<(), axum::Error> {
    let json = serde_json::to_string(event).expect("events always serialize");
    socket.send(Message::Text(json.into())).await
}
