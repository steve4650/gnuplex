use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use axum::Router;
use axum::body::{Body, HttpBody};
use axum::extract::rejection::QueryRejection;
use axum::extract::{FromRequest, Query, Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tower_http::services::ServeDir;
use tracing::{Level, debug, enabled, error, info};

use crate::consts;
use crate::error::{Error, Result as AppResult};
use crate::gnuplex::Gnuplex;
use crate::models::{
    CastBody, FileExtension, FilterBody, GoNumber, MediaDir, MediaItem, MediaItemsRes,
    PlayMediaBody, PosBody, Screenshot, SkipBody, SubBody, Track, VersionInfo, VolBody,
};
use crate::mpv::Mpv;
use crate::upgrade::upgrade_gnuplex;
use crate::url::escape_relative_segment;

/// Go's Gin writes JSON with an explicit charset, and reports every body
/// parsing failure as `bad body format`. Keep that behaviour here instead of
/// using axum's default `Json` extractor.
#[derive(Debug, Clone, Copy)]
pub struct Json<T>(pub T);

impl<T, S> FromRequest<S> for Json<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = Error;

    async fn from_request(request: Request, _state: &S) -> Result<Self, Self::Rejection> {
        let bytes = axum::body::to_bytes(request.into_body(), usize::MAX)
            .await
            .map_err(|_| Error::BadRequest("bad body format".to_string()))?;
        let value = serde_json::from_slice(&bytes)
            .map_err(|_| Error::BadRequest("bad body format".to_string()))?;
        Ok(Self(value))
    }
}

impl<T: Serialize> IntoResponse for Json<T> {
    fn into_response(self) -> Response {
        match serde_json::to_vec(&self.0) {
            Ok(bytes) => response(
                StatusCode::OK,
                Some("application/json; charset=utf-8"),
                bytes,
            ),
            Err(error) => Error::Json(error).into_response(),
        }
    }
}

pub struct AppState {
    pub gnuplex: Arc<Gnuplex>,
    pub shutdown: watch::Sender<bool>,
}

pub type SharedState = Arc<AppState>;

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct MediaItemsQuery {
    search: String,
    offset: i64,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ScreenshotsQuery {
    limit: Option<i64>,
}

pub fn router(state: SharedState) -> Router {
    let static_files = Router::<SharedState>::new()
        .fallback_service(
            ServeDir::new(state.gnuplex.static_files()).append_index_html_on_directories(true),
        )
        .layer(middleware::from_fn(static_content_type));
    let screenshots = Router::<SharedState>::new()
        .route("/", get(screenshots_index))
        .fallback_service(ServeDir::new(state.gnuplex.screenshots_dir()))
        .layer(middleware::from_fn(static_content_type));
    let api = Router::<SharedState>::new()
        .route("/version", get(api_version))
        .route("/play", post(api_play))
        .route("/pause", post(api_pause))
        .route("/playpause", post(api_playpause))
        .route("/skip", post(api_skip))
        .route("/nowplaying", get(api_now_playing))
        .route("/playmedia", post(api_play_media))
        .route("/cast", post(api_cast))
        .route("/paused", get(api_paused))
        .route("/vol", get(api_get_vol).post(api_set_vol))
        .route(
            "/mediadirs",
            get(api_get_media_dirs).post(api_set_media_dirs),
        )
        .route("/file_exts", get(api_get_file_exts).post(api_set_file_exts))
        .route("/pos", get(api_get_pos).post(api_set_pos))
        .route("/timeremaining", get(api_time_remaining))
        .route("/last25", get(api_last_25))
        .route("/mediaitems", get(api_media_items))
        .route("/scanlib", post(api_scan_lib))
        .route("/sub", get(api_get_subs).post(api_set_subs))
        .route("/sub_delay", get(api_get_sub_delay).post(api_set_sub_delay))
        .route("/sub_seek", post(api_sub_seek))
        .route("/sub_save", post(api_sub_save))
        .route("/upgrade", post(api_upgrade))
        .route("/filter", post(api_filter))
        .route("/queue_entry", delete(api_delete_queue_entry))
        .route(
            "/screenshots",
            get(api_get_screenshots).post(api_take_screenshot),
        )
        .fallback(not_found)
        .method_not_allowed_fallback(not_found);

    Router::new()
        .route("/gnuplex/", get(gnuplex_index))
        .nest("/gnuplex", static_files)
        .route("/gnuplex/screenshots/", get(screenshots_index))
        .nest("/gnuplex/screenshots", screenshots)
        .nest("/gnuplex/api", api)
        .fallback(not_found)
        .method_not_allowed_fallback(not_found)
        .layer(middleware::from_fn(redirect_api_trailing_slash))
        .layer(middleware::from_fn(log_request))
        .with_state(state)
}

/// Log every request at INFO with its method, path, query string, status and
/// duration. At DEBUG, also include request headers and the response size.
async fn log_request(request: Request, next: Next) -> Response {
    let method = request.method().clone();
    let uri = request.uri().clone();
    let version = request.version();
    let headers = if enabled!(Level::DEBUG) {
        Some(request.headers().clone())
    } else {
        None
    };
    let start = Instant::now();
    let response = next.run(request).await;
    let elapsed = start.elapsed();
    let status = response.status();

    info!(
        method = %method,
        path = %uri.path(),
        query = uri.query().unwrap_or_default(),
        status = status.as_u16(),
        duration = ?elapsed,
        "request"
    );

    if let Some(headers) = headers {
        debug!(
            method = %method,
            path = %uri.path(),
            query = uri.query().unwrap_or_default(),
            http_version = ?version,
            user_agent = header_value(&headers, header::USER_AGENT),
            referer = header_value(&headers, header::REFERER),
            content_type = header_value(&headers, header::CONTENT_TYPE),
            content_length = header_value(&headers, header::CONTENT_LENGTH),
            response_size = response.body().size_hint().exact().unwrap_or_default(),
            "request details"
        );
    }

    response
}

fn header_value(headers: &HeaderMap, name: HeaderName) -> &str {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
}

/// Gin redirects `/gnuplex/api/foo/` to `/gnuplex/api/foo`; static paths keep their slash.
async fn redirect_api_trailing_slash(request: Request, next: Next) -> Response {
    let path = request.uri().path();
    if path.starts_with("/gnuplex/api/")
        && path.len() > "/gnuplex/api/".len()
        && path.ends_with('/')
    {
        let trimmed = path.trim_end_matches('/');
        let location = match request.uri().query() {
            Some(query) => format!("{trimmed}?{query}"),
            None => trimmed.to_string(),
        };
        return redirect(&location);
    }
    next.run(request).await
}

/// `mime.TypeByExtension` adds a charset to text types, while tower-http does
/// not. Serve static assets with the same content type as the Go backend.
async fn static_content_type(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let needs_charset = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("text/") && !value.contains("charset="));
    if needs_charset
        && let Some(value) = response.headers_mut().get_mut(header::CONTENT_TYPE)
        && let Ok(mut content_type) = value.to_str().map(str::to_owned)
    {
        content_type.push_str("; charset=utf-8");
        if let Ok(updated) = HeaderValue::from_str(&content_type) {
            *value = updated;
        }
    }
    response
}

fn text_response(status: StatusCode, text: &str) -> Response {
    response(
        status,
        Some("text/plain; charset=utf-8"),
        text.as_bytes().to_vec(),
    )
}

fn html_response(status: StatusCode, html: String) -> Response {
    response(status, Some("text/html; charset=utf-8"), html.into_bytes())
}

fn response(status: StatusCode, content_type: Option<&'static str>, body: Vec<u8>) -> Response {
    let mut response = Response::new(Body::from(body));
    *response.status_mut() = status;
    if let Some(content_type) = content_type {
        response
            .headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    }
    response
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let status = match self {
            Self::BadRequest(_) => StatusCode::BAD_REQUEST,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        if status == StatusCode::INTERNAL_SERVER_ERROR {
            error!(error = %self, "7b41dc45-5d59-42b0-9e9e-8ae89549669b: request failed");
            return text_response(status, "some problem doing that");
        }
        text_response(status, &self.to_string())
    }
}

/// Run blocking work (SQLite, the mpv IPC socket, git) on the blocking pool so
/// it cannot stall the async runtime.
async fn run_blocking<F, T>(work: F) -> AppResult<T>
where
    F: FnOnce() -> AppResult<T> + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|err| Error::Task(err.to_string()))?
}

async fn with_gnuplex<T, F>(state: &SharedState, work: F) -> AppResult<T>
where
    F: FnOnce(&Gnuplex) -> AppResult<T> + Send + 'static,
    T: Send + 'static,
{
    let gnuplex = Arc::clone(&state.gnuplex);
    run_blocking(move || work(&gnuplex)).await
}

async fn with_mpv<T, F>(state: &SharedState, work: F) -> AppResult<T>
where
    F: FnOnce(&crate::mpv::Mpv) -> AppResult<T> + Send + 'static,
    T: Send + 'static,
{
    let mpv = Arc::clone(state.gnuplex.mpv());
    run_blocking(move || work(&mpv)).await
}

fn json_error_zero(error: Error) -> Response {
    error!(error = %error, "7b41dc45-5d59-42b0-9e9e-8ae89549669b: request failed");
    response(
        StatusCode::INTERNAL_SERVER_ERROR,
        Some("application/json; charset=utf-8"),
        b"0".to_vec(),
    )
}

async fn not_found(State(_state): State<SharedState>) -> Response {
    response(
        StatusCode::NOT_FOUND,
        Some("text/plain"),
        b"404 page not found".to_vec(),
    )
}

fn redirect(location: &str) -> Response {
    let body = format!(
        "<a href=\"{}\">Moved Permanently</a>.\n\n",
        html_escape(location)
    );
    let mut response = html_response(StatusCode::MOVED_PERMANENTLY, body);
    let location =
        HeaderValue::from_str(location).unwrap_or_else(|_| HeaderValue::from_static("/gnuplex"));
    response.headers_mut().insert(header::LOCATION, location);
    response
}

async fn gnuplex_index(State(state): State<SharedState>) -> AppResult<Response> {
    let bytes = tokio::fs::read(state.gnuplex.static_files().join("index.html")).await?;
    Ok(response(
        StatusCode::OK,
        Some("text/html; charset=utf-8"),
        bytes,
    ))
}

async fn screenshots_index(State(state): State<SharedState>) -> AppResult<Response> {
    let body = directory_listing(state.gnuplex.screenshots_dir()).await?;
    Ok(html_response(StatusCode::OK, body))
}

async fn directory_listing(dir: &Path) -> AppResult<String> {
    let mut entries = Vec::new();
    let mut read_dir = tokio::fs::read_dir(dir).await?;
    while let Some(entry) = read_dir.next_entry().await? {
        entries.push(entry);
    }
    entries.sort_by_key(tokio::fs::DirEntry::file_name);

    let mut body = String::from(
        "<!doctype html>\n<meta name=\"viewport\" content=\"width=device-width\">\n<pre>\n",
    );
    for entry in entries {
        let name = entry.file_name().to_string_lossy().to_string();
        let is_dir = entry
            .file_type()
            .await
            .is_ok_and(|file_type| file_type.is_dir());
        let display = if is_dir {
            format!("{name}/")
        } else {
            name.clone()
        };
        let href = if is_dir {
            format!("{}/", escape_relative_segment(&name))
        } else {
            escape_relative_segment(&name)
        };
        let _ = writeln!(body, "<a href=\"{}\">{}</a>", href, html_escape(&display));
    }
    body.push_str("</pre>\n");
    Ok(body)
}

fn html_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&#34;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

async fn api_version() -> Json<VersionInfo> {
    Json(VersionInfo {
        version: consts::VERSION.to_string(),
        source_hash: consts::SOURCE_HASH.to_string(),
        platform: consts::PLATFORM.to_string(),
        compiler_version: consts::COMPILER_VERSION.to_string(),
    })
}

async fn api_play(State(state): State<SharedState>) -> AppResult<StatusCode> {
    with_mpv(&state, Mpv::play).await?;
    Ok(StatusCode::OK)
}

async fn api_pause(State(state): State<SharedState>) -> AppResult<StatusCode> {
    with_mpv(&state, Mpv::pause).await?;
    Ok(StatusCode::OK)
}

async fn api_playpause(State(state): State<SharedState>) -> AppResult<StatusCode> {
    with_mpv(&state, Mpv::play_pause).await?;
    Ok(StatusCode::OK)
}

async fn api_skip(State(state): State<SharedState>) -> AppResult<StatusCode> {
    with_mpv(&state, Mpv::skip).await?;
    Ok(StatusCode::OK)
}

async fn api_now_playing(
    State(state): State<SharedState>,
) -> AppResult<Json<Option<Vec<MediaItem>>>> {
    let media = with_gnuplex(&state, Gnuplex::get_now_playing).await?;
    Ok(Json(media))
}

async fn api_play_media(
    State(state): State<SharedState>,
    Json(body): Json<PlayMediaBody>,
) -> AppResult<StatusCode> {
    with_gnuplex(&state, move |gnuplex| {
        gnuplex.play_by_id(body.id, body.play_next, body.play_last)
    })
    .await?;
    Ok(StatusCode::OK)
}

async fn api_cast(
    State(state): State<SharedState>,
    Json(body): Json<CastBody>,
) -> AppResult<StatusCode> {
    with_gnuplex(&state, move |gnuplex| {
        gnuplex.cast(&body.url, body.temp, body.play_next, body.play_last)
    })
    .await?;
    Ok(StatusCode::OK)
}

async fn api_paused(State(state): State<SharedState>) -> Response {
    match with_mpv(&state, Mpv::get_paused).await {
        Ok(paused) => Json(paused).into_response(),
        Err(error) => json_error_zero(error),
    }
}

async fn api_get_vol(State(state): State<SharedState>) -> Response {
    match with_mpv(&state, Mpv::get_vol).await {
        Ok(vol) => Json(vol).into_response(),
        Err(error) => json_error_zero(error),
    }
}

async fn api_set_vol(
    State(state): State<SharedState>,
    Json(body): Json<VolBody>,
) -> AppResult<Json<bool>> {
    with_mpv(&state, move |mpv| mpv.set_vol(body.vol)).await?;
    Ok(Json(true))
}

async fn api_get_media_dirs(State(state): State<SharedState>) -> AppResult<Json<Vec<MediaDir>>> {
    let dirs = with_gnuplex(&state, Gnuplex::media_dirs).await?;
    Ok(Json(dirs))
}

async fn api_set_media_dirs(
    State(state): State<SharedState>,
    Json(body): Json<Vec<String>>,
) -> AppResult<StatusCode> {
    with_gnuplex(&state, move |gnuplex| gnuplex.set_media_dirs(&body)).await?;
    Ok(StatusCode::OK)
}

async fn api_get_file_exts(
    State(state): State<SharedState>,
) -> AppResult<Json<Vec<FileExtension>>> {
    let extensions = with_gnuplex(&state, Gnuplex::file_exts).await?;
    Ok(Json(extensions))
}

async fn api_set_file_exts(
    State(state): State<SharedState>,
    Json(body): Json<Vec<String>>,
) -> AppResult<StatusCode> {
    with_gnuplex(&state, move |gnuplex| gnuplex.set_file_exts(&body)).await?;
    Ok(StatusCode::OK)
}

async fn api_get_pos(State(state): State<SharedState>) -> Response {
    match with_mpv(&state, Mpv::get_pos).await {
        Ok(position) => Json(position).into_response(),
        Err(error) => json_error_zero(error),
    }
}

async fn api_time_remaining(State(state): State<SharedState>) -> Response {
    match with_mpv(&state, Mpv::get_time_remaining).await {
        Ok(remaining) => Json(remaining).into_response(),
        Err(error) => json_error_zero(error),
    }
}

async fn api_set_pos(
    State(state): State<SharedState>,
    Json(body): Json<PosBody>,
) -> AppResult<StatusCode> {
    with_mpv(&state, move |mpv| mpv.set_pos(body.pos)).await?;
    Ok(StatusCode::OK)
}

async fn api_last_25(State(state): State<SharedState>) -> AppResult<Json<Vec<MediaItem>>> {
    let items = with_gnuplex(&state, Gnuplex::last_25_played).await?;
    Ok(Json(items))
}

async fn api_media_items(
    State(state): State<SharedState>,
    query: Result<Query<MediaItemsQuery>, QueryRejection>,
) -> AppResult<Response> {
    let query = match query {
        Ok(query) => query,
        // Go returns a bare 500 when `offset` cannot be parsed.
        Err(_) => {
            return Ok(response(
                StatusCode::INTERNAL_SERVER_ERROR,
                None,
                Vec::new(),
            ));
        }
    };
    let (items, count) = with_gnuplex(&state, move |gnuplex| {
        gnuplex.media_items(&query.search, query.offset)
    })
    .await?;
    Ok(Json(MediaItemsRes { res: items, count }).into_response())
}

async fn api_scan_lib(State(state): State<SharedState>) -> AppResult<StatusCode> {
    with_gnuplex(&state, Gnuplex::scan_lib).await?;
    Ok(StatusCode::OK)
}

async fn api_get_subs(State(state): State<SharedState>) -> AppResult<Json<Option<Vec<Track>>>> {
    let subs = with_gnuplex(&state, Gnuplex::get_subs).await?;
    Ok(Json(subs))
}

async fn api_set_subs(
    State(state): State<SharedState>,
    Json(body): Json<SubBody>,
) -> AppResult<StatusCode> {
    with_gnuplex(&state, move |gnuplex| {
        if body.id == -1 {
            gnuplex.set_sub_visibility(body.visible)
        } else {
            gnuplex.set_sub_track(body.id)?;
            gnuplex.set_sub_visibility(true)
        }
    })
    .await?;
    Ok(StatusCode::OK)
}

async fn api_get_sub_delay(State(state): State<SharedState>) -> Response {
    match with_mpv(&state, Mpv::get_sub_delay).await {
        Ok(delay) => Json(GoNumber(delay)).into_response(),
        Err(error) => json_error_zero(error),
    }
}

async fn api_set_sub_delay(
    State(state): State<SharedState>,
    Json(body): Json<SubBody>,
) -> AppResult<StatusCode> {
    with_mpv(&state, move |mpv| mpv.set_sub_delay(body.delay)).await?;
    Ok(StatusCode::OK)
}

async fn api_sub_seek(
    State(state): State<SharedState>,
    Json(body): Json<SkipBody>,
) -> AppResult<StatusCode> {
    with_mpv(&state, move |mpv| mpv.sub_seek(body.skip)).await?;
    Ok(StatusCode::OK)
}

async fn api_sub_save(State(state): State<SharedState>) -> AppResult<StatusCode> {
    with_gnuplex(&state, Gnuplex::save_sub_delay).await?;
    Ok(StatusCode::OK)
}

async fn api_upgrade(State(state): State<SharedState>) -> AppResult<StatusCode> {
    let exe = state.gnuplex.exe().to_path_buf();
    if run_blocking(move || upgrade_gnuplex(&exe, false)).await? {
        info!("Upgraded and going into shutdown");
        let _ = state.shutdown.send(true);
    } else {
        info!("Already up to date");
    }
    Ok(StatusCode::OK)
}

async fn api_filter(
    State(state): State<SharedState>,
    Json(body): Json<FilterBody>,
) -> AppResult<StatusCode> {
    with_mpv(&state, move |mpv| mpv.set_filter(&body.filter)).await?;
    Ok(StatusCode::OK)
}

async fn api_delete_queue_entry(
    State(state): State<SharedState>,
    Json(queue_index): Json<i64>,
) -> AppResult<StatusCode> {
    if queue_index < 0 {
        return Err(Error::BadRequest("negative index passed".to_string()));
    }
    with_mpv(&state, move |mpv| mpv.delete_queue_entry(queue_index)).await?;
    Ok(StatusCode::OK)
}

async fn api_get_screenshots(
    State(state): State<SharedState>,
    query: Result<Query<ScreenshotsQuery>, QueryRejection>,
) -> AppResult<Response> {
    let query = query.map_err(|_| Error::BadRequest("bad limit".to_string()))?;
    let limit = query.limit.unwrap_or(10);
    let screenshots = with_gnuplex(&state, move |gnuplex| {
        gnuplex.list_recent_screenshots(limit)
    })
    .await?;
    Ok(Json(screenshots).into_response())
}

async fn api_take_screenshot(State(state): State<SharedState>) -> AppResult<Json<Screenshot>> {
    let screenshot = with_gnuplex(&state, Gnuplex::take_screenshot).await?;
    Ok(Json(screenshot))
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Db;
    use tempfile::TempDir;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    struct TestServer {
        _temp: TempDir,
        addr: std::net::SocketAddr,
        shutdown: watch::Sender<bool>,
    }

    impl Drop for TestServer {
        fn drop(&mut self) {
            let _ = self.shutdown.send(true);
        }
    }

    async fn spawn_test_server() -> TestServer {
        let temp = TempDir::new().unwrap();
        let static_dir = temp.path().join("static");
        let screenshots_dir = static_dir.join("screenshots");
        std::fs::create_dir_all(&screenshots_dir).unwrap();
        std::fs::write(static_dir.join("index.html"), "<html>gnuplex</html>").unwrap();
        std::fs::write(static_dir.join("app.txt"), "hello").unwrap();
        std::fs::write(screenshots_dir.join("shot.png"), b"pngdata").unwrap();

        let db = Db::init(temp.path().join("db.sqlite3")).unwrap();
        let gnuplex = Arc::new(Gnuplex::new(
            db,
            Mpv::disconnected(),
            screenshots_dir,
            static_dir,
            std::path::PathBuf::from("gnuplex"),
        ));
        let (shutdown, mut shutdown_rx) = watch::channel(false);
        let state = Arc::new(AppState {
            gnuplex,
            shutdown: shutdown.clone(),
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        tokio::spawn(async move {
            let _ = axum::serve(listener, router(state))
                .with_graceful_shutdown(async move {
                    while !*shutdown_rx.borrow() {
                        if shutdown_rx.changed().await.is_err() {
                            break;
                        }
                    }
                })
                .await;
        });

        TestServer {
            _temp: temp,
            addr,
            shutdown,
        }
    }

    async fn get_path(addr: std::net::SocketAddr, path: &str) -> (u16, String, String) {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let req = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
        stream.write_all(req.as_bytes()).await.unwrap();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await.unwrap();
        let text = String::from_utf8_lossy(&raw).into_owned();
        let (head, body) = text.split_once("\r\n\r\n").unwrap();
        let status = head
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse::<u16>()
            .unwrap();
        (status, head.to_lowercase(), body.to_string())
    }

    #[test]
    fn nested_static_services_do_not_conflict() {
        let _router: Router = Router::new()
            .nest(
                "/gnuplex",
                Router::new().fallback_service(
                    ServeDir::new("static").append_index_html_on_directories(true),
                ),
            )
            .nest(
                "/gnuplex/screenshots",
                Router::new()
                    .route("/", get(|| async { "" }))
                    .fallback_service(ServeDir::new("static")),
            )
            .nest(
                "/gnuplex/api",
                Router::new().route("/version", get(|| async { "" })),
            );
    }

    #[tokio::test]
    async fn routes_require_gnuplex_prefix_and_drop_home_redirect() {
        let server = spawn_test_server().await;

        for unprefixed in ["/", "/home", "/home/", "/api/version", "/screenshots/"] {
            let (status, _, body) = get_path(server.addr, unprefixed).await;
            assert_eq!(status, 404, "expected 404 for {unprefixed}");
            assert_eq!(
                body, "404 page not found",
                "unexpected body for {unprefixed}"
            );
        }

        for index_path in ["/gnuplex", "/gnuplex/"] {
            let (status, headers, body) = get_path(server.addr, index_path).await;
            assert_eq!(status, 200, "expected 200 for {index_path}");
            assert!(headers.contains("content-type: text/html; charset=utf-8"));
            assert_eq!(body, "<html>gnuplex</html>");
        }

        let (status, headers, body) = get_path(server.addr, "/gnuplex/app.txt").await;
        assert_eq!(status, 200);
        assert!(headers.contains("content-type: text/plain; charset=utf-8"));
        assert_eq!(body, "hello");

        for shots_path in ["/gnuplex/screenshots", "/gnuplex/screenshots/"] {
            let (status, _, body) = get_path(server.addr, shots_path).await;
            assert_eq!(status, 200, "expected 200 for {shots_path}");
            assert!(body.contains("shot.png"));
        }

        let (status, _, body) = get_path(server.addr, "/gnuplex/screenshots/shot.png").await;
        assert_eq!(status, 200);
        assert_eq!(body, "pngdata");

        let (status, _, body) = get_path(server.addr, "/gnuplex/api/version").await;
        assert_eq!(status, 200);
        assert!(body.contains("version"));

        let (status, headers, _) = get_path(server.addr, "/gnuplex/api/version/?foo=1").await;
        assert_eq!(status, 301);
        assert!(headers.contains("location: /gnuplex/api/version?foo=1"));

        let (status, _, body) = get_path(server.addr, "/gnuplex/api/screenshots").await;
        assert_eq!(status, 200);
        assert!(body.contains("/gnuplex/screenshots/shot.png"));

        let (status, _, body) = get_path(server.addr, "/gnuplex/api/unknown").await;
        assert_eq!(status, 404);
        assert_eq!(body, "404 page not found");
    }
}
