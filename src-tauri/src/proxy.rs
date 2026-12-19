use axum::{
    extract::{Query, State},
    http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode},
    response::IntoResponse,
    routing::get,
    Router,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use futures_util::StreamExt;
use rand_core::{OsRng, RngCore};
use reqwest::Client;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tower_http::cors::CorsLayer;

use crate::yt_bridge::validate_id;

const MAX_CACHE: usize = 128;
const MAX_ACTIVE: usize = 6;

#[derive(Clone, serde::Serialize)]
pub struct Session {
    port: u16,
    token: String,
}

#[derive(Clone)]
struct Proxy {
    token: String,
    client: Client,
    permits: Arc<Semaphore>,
}

fn origins() -> Vec<HeaderValue> {
    let mut allowed = vec![
        HeaderValue::from_static("http://tauri.localhost"),
        HeaderValue::from_static("tauri://localhost"),
    ];
    if cfg!(debug_assertions) {
        allowed.push(HeaderValue::from_static("http://localhost:1420"));
    }
    allowed
}

fn validate_upstream(raw: &str) -> Result<(), String> {
    if raw.len() > 16384 || raw.bytes().any(|b| b.is_ascii_control()) {
        return Err("Invalid stream URL".into());
    }
    let url = reqwest::Url::parse(raw).map_err(|_| "Invalid stream URL")?;
    let host = url.host_str().unwrap_or_default();
    if url.scheme() != "https" || url.port().is_some() || !url.username().is_empty()
        || url.password().is_some() || !host.ends_with(".googlevideo.com")
    {
        return Err("Unexpected stream origin".into());
    }
    Ok(())
}


// ── Stream URL cache ──────────────────────────────────────
// yt-dlp extracts a signed CDN URL that's valid for ~6 hours.
// We cache it for 1 hour to avoid redundant extractions, and
// invalidate on 403 to handle expiry.

struct CachedUrl {
    url: String,
    fetched_at: Instant,
}

static URL_CACHE: OnceLock<Mutex<HashMap<String, CachedUrl>>> = OnceLock::new();

fn url_cache() -> &'static Mutex<HashMap<String, CachedUrl>> {
    URL_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

async fn get_stream_url_cached(yt_id: &str) -> Result<String, String> {
    // Check cache first (1-hour TTL)
    {
        let cache = url_cache().lock().unwrap();
        if let Some(entry) = cache.get(yt_id) {
            if entry.fetched_at.elapsed() < Duration::from_secs(3600) {
                return Ok(entry.url.clone());
            }
        }
    }

    // Cache miss — extract fresh
    let url = tokio::time::timeout(Duration::from_secs(45), crate::yt_bridge::get_stream_url(yt_id))
        .await
        .map_err(|_| "Stream lookup timed out")??;
    validate_upstream(&url)?;

    cache_url(&mut url_cache().lock().unwrap(), yt_id, &url);
    Ok(url)
}

fn cache_url(cache: &mut HashMap<String, CachedUrl>, id: &str, url: &str) {
    cache.retain(|_, entry| entry.fetched_at.elapsed() < Duration::from_secs(3600));
    if cache.len() >= MAX_CACHE && !cache.contains_key(id) {
        if let Some(oldest) = cache.iter().min_by_key(|(_, v)| v.fetched_at).map(|(k, _)| k.clone()) {
            cache.remove(&oldest);
        }
    }
    cache.insert(id.to_owned(), CachedUrl {
        url: url.to_owned(),
        fetched_at: Instant::now(),
    });
}

fn invalidate_cached_url(yt_id: &str) {
    url_cache().lock().unwrap().remove(yt_id);
}

// ── Proxy server ─────────────────────────────────────────

pub async fn start_proxy() -> Result<Session, String> {
    let mut random = [0u8; 32];
    OsRng.try_fill_bytes(&mut random).map_err(|e| e.to_string())?;
    let token = URL_SAFE_NO_PAD.encode(random);
    let mut headers = HeaderMap::new();
    headers.insert(header::ACCEPT, HeaderValue::from_static("*/*"));
    headers.insert(header::ACCEPT_LANGUAGE, HeaderValue::from_static("en-US,en;q=0.9"));
    let client = Client::builder()
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36")
        .default_headers(headers)
        .redirect(reqwest::redirect::Policy::none())
        .read_timeout(Duration::from_secs(30))
        .connect_timeout(Duration::from_secs(10))
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .build()
        .map_err(|e| e.to_string())?;
    let cors = CorsLayer::new()
        .allow_origin(origins())
        .allow_methods([Method::GET, Method::HEAD])
        .allow_headers([header::RANGE])
        .expose_headers([header::ACCEPT_RANGES, header::CONTENT_RANGE]);

    let app = Router::new()
        .route("/stream", get(stream_handler))
        .with_state(Proxy {
            token: token.clone(),
            client,
            permits: Arc::new(Semaphore::new(MAX_ACTIVE)),
        })
        .layer(cors);

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();

    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    Ok(Session { port, token })
}

async fn stream_handler(
    State(proxy): State<Proxy>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    if params.get("token") != Some(&proxy.token)
        || headers.get_all(header::ORIGIN).iter().any(|v| !origins().contains(v))
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let yt_id = match params.get("yt_id") {
        Some(id) if validate_id(id).is_ok() => id.clone(),
        _ => return StatusCode::BAD_REQUEST.into_response(),
    };
    let Ok(permit) = proxy.permits.try_acquire_owned() else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };

    // Browser sends Range headers for byte-range requests (seeking, buffering)
    let range = headers
        .get(axum::http::header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());

    let client = &proxy.client;

    // ── First attempt ──
    let url = match get_stream_url_cached(&yt_id).await {
        Ok(u) => u,
        Err(_) => {
            return (StatusCode::INTERNAL_SERVER_ERROR, "Failed to get stream url").into_response();
        }
    };

    let mut req = client.get(&url);
    if let Some(ref r) = range {
        req = req.header(reqwest::header::RANGE, r);
    }

    let resp = match req.send().await {
        Ok(r) => r,
        Err(_) => {
            return (StatusCode::BAD_GATEWAY, "Upstream error").into_response();
        }
    };

    // ── Retry once on 403 with a fresh URL ──
    let resp = if resp.status() == StatusCode::FORBIDDEN {
        eprintln!("[proxy] 403 from CDN, refreshing URL and retrying");
        invalidate_cached_url(&yt_id);

        let fresh_url = match get_stream_url_cached(&yt_id).await {
            Ok(u) => u,
            Err(_) => {
                return (StatusCode::BAD_GATEWAY, "Failed to refresh stream url").into_response();
            }
        };

        let mut retry = client.get(&fresh_url);
        if let Some(ref r) = range {
            retry = retry.header(reqwest::header::RANGE, r);
        }

        match retry.send().await {
            Ok(r) => r,
            Err(_) => return (StatusCode::BAD_GATEWAY, "Retry failed").into_response(),
        }
    } else {
        resp
    };

    if resp.status().is_redirection() {
        return StatusCode::BAD_GATEWAY.into_response();
    }

    // ── Build the response ──
    let mut response_builder = axum::http::Response::builder()
        .status(resp.status().as_u16())
        .header(header::CACHE_CONTROL, "no-store")
        .header("referrer-policy", "no-referrer")
        .header("x-content-type-options", "nosniff");

    let headers_to_copy = [
        "content-type",
        "content-length",
        "content-range",
        "accept-ranges",
    ];
    for (name, value) in resp.headers() {
        if headers_to_copy.contains(&name.as_str()) {
            if let Ok(hname) = HeaderName::from_bytes(name.as_ref()) {
                response_builder = response_builder.header(hname, value.as_bytes());
            }
        }
    }

    let body = axum::body::Body::from_stream(resp.bytes_stream().map(move |chunk| {
        let _keep_alive = &permit;
        chunk
    }));
    response_builder
        .body(body)
        .unwrap_or_else(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Body error").into_response())
}
