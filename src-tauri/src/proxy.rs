use axum::{
    extract::{Query, State},
    http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode},
    response::IntoResponse,
    routing::get,
    Router,
};
use reqwest::Client;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use tower_http::cors::CorsLayer;
use futures_util::StreamExt;
use rand_core::{OsRng, RngCore};
use std::sync::Arc;
use tokio::sync::Semaphore;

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
    #[cfg(not(test))]
    let url = tokio::time::timeout(Duration::from_secs(45), crate::yt_bridge::get_stream_url(yt_id))
        .await.map_err(|_| "Stream lookup timed out")??;
    // Unit tests must never spawn the helper, even on unexpected cache misses.
    #[cfg(test)]
    let url = String::new();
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

fn router(proxy: Proxy) -> Router {
    let cors = CorsLayer::new()
        .allow_origin(origins())
        .allow_methods([Method::GET, Method::HEAD])
        .allow_headers([header::RANGE])
        .expose_headers([header::ACCEPT_RANGES, header::CONTENT_RANGE]);

    Router::new()
        .route("/stream", get(stream_handler))
        .with_state(proxy)
        .layer(cors)
}

pub async fn start_proxy() -> Result<Session, String> {
    let mut random = [0u8; 32];
    OsRng.try_fill_bytes(&mut random).map_err(|e| e.to_string())?;
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    let token = URL_SAFE_NO_PAD.encode(random);
    let app = router(Proxy {
        token: token.clone(),
        permits: Arc::new(Semaphore::new(MAX_ACTIVE)),
    });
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
    // Some media requests omit Origin. Always require the session token.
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

    // Shared client with a real User-Agent
    // (YouTube's CDN 403s requests with default UA)
    let builder = Client::builder();
    #[cfg(test)]
    let builder = builder.no_proxy();
    let client = match builder
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36")
        .redirect(reqwest::redirect::Policy::none())
        .read_timeout(Duration::from_secs(30))
        .connect_timeout(Duration::from_secs(10))
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .default_headers({
            let mut h = reqwest::header::HeaderMap::new();
            h.insert(
                reqwest::header::ACCEPT,
                reqwest::header::HeaderValue::from_static("*/*"),
            );
            h.insert(
                reqwest::header::ACCEPT_LANGUAGE,
                reqwest::header::HeaderValue::from_static("en-US,en;q=0.9"),
            );
            h
        })
        .build()
    {
        Ok(c) => c,
        Err(_) => {
            return (StatusCode::INTERNAL_SERVER_ERROR, "Client build failed").into_response()
        }
    };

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
        // Release capacity when the body finishes or the player disconnects.
        let _keep_alive = &permit;
        chunk
    }));
    response_builder
        .body(body)
        .unwrap_or_else(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Body error").into_response())
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_ids_and_media_origins() {
        assert!(validate_id("ABcd_0123-4").is_ok());
        for id in ["", "short", "01234567890x", "0123456789?"] {
            assert!(validate_id(id).is_err());
        }
        assert!(validate_upstream("https://example.googlevideo.com/audio").is_ok());
        for url in [
            "http://example.googlevideo.com/audio",
            "https://example.googlevideo.com.invalid/audio",
            "https://example.googlevideo.com:444/audio",
            "https://name@example.googlevideo.com/audio",
            "https://127.0.0.1/audio",
        ] {
            assert!(validate_upstream(url).is_err());
        }
    }

    #[test]
    fn caps_cached_urls() {
        let mut cache = HashMap::new();
        for i in 0..MAX_CACHE + 10 {
            cache_url(&mut cache, &i.to_string(), "fixture");
        }
        assert_eq!(cache.len(), MAX_CACHE);
    }

    async fn serve(app: Router) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn mock_stream_requires_session_and_limits_requests() {
        let mock = Router::new()
            .route("/audio", get(|headers: HeaderMap| async move {
                assert_eq!(headers[header::RANGE], "bytes=0-0");
                (StatusCode::PARTIAL_CONTENT, [(header::CONTENT_RANGE, "bytes 0-0/1")], "a")
            }))
            .route("/redirect", get(|| async { axum::response::Redirect::temporary("/audio") }));
        let upstream = serve(mock).await;
        // Insert only loopback fixtures after the production origin check.
        for (id, route) in [("01234567890", "audio"), ("01234567891", "redirect")] {
            url_cache().lock().unwrap().insert(id.into(), CachedUrl {
                url: format!("{upstream}/{route}"),
                fetched_at: Instant::now(),
            });
        }
        let permits = Arc::new(Semaphore::new(1));
        let base = serve(router(Proxy { token: "test".into(), permits: permits.clone() })).await;
        let client = Client::builder().no_proxy().build().unwrap();
        let request = |query: &str| client.get(format!("{base}/stream?{query}"));
        let valid = "yt_id=01234567890&token=test";
        for query in ["yt_id=01234567890", "token=wrong&yt_id=01234567890"] {
            assert_eq!(request(query).send().await.unwrap().status(), StatusCode::FORBIDDEN);
        }
        let rejected = request(valid).header(header::ORIGIN, "https://example.invalid")
            .send().await.unwrap();
        assert_eq!(rejected.status(), StatusCode::FORBIDDEN);
        assert!(!rejected.headers().contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN));
        let invalid = request("yt_id=short&token=test").send().await.unwrap();
        assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
        let guard = permits.acquire().await.unwrap();
        assert_eq!(request(valid).send().await.unwrap().status(), StatusCode::TOO_MANY_REQUESTS);
        drop(guard);
        let response = request(valid)
            .header(header::ORIGIN, "http://tauri.localhost")
            .header(header::RANGE, "bytes=0-0").send().await.unwrap();
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN], "http://tauri.localhost");
        assert_eq!(response.headers()[header::CONTENT_RANGE], "bytes 0-0/1");
        assert_eq!(response.text().await.unwrap(), "a");
        let redirect = request("yt_id=01234567891&token=test").send().await.unwrap();
        assert_eq!(redirect.status(), StatusCode::BAD_GATEWAY);
    }
}
