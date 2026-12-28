//! The web client, served from the binary.
//!
//! Every file of the client is compiled into the server with
//! `include_bytes!`, so a running server reads nothing from disk to serve
//! it and can be installed as one file. `/` is the page; everything else is
//! under `/assets/`.

use axum::Router;
use axum::extract::Path;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;

/// One file of the web client.
pub struct Asset {
    /// The path it is served at, under `/assets/`.
    pub path: &'static str,
    pub content_type: &'static str,
    pub bytes: &'static [u8],
}

macro_rules! asset {
    ($path:literal, $content_type:literal) => {
        Asset {
            path: $path,
            content_type: $content_type,
            bytes: include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/web/", $path)),
        }
    };
}

/// The files of the web client. `index.html` is also served at `/`.
pub const ASSETS: &[Asset] = &[
    asset!("index.html", "text/html; charset=utf-8"),
    asset!("app.css", "text/css; charset=utf-8"),
    asset!("app.js", "text/javascript; charset=utf-8"),
    asset!("editor.js", "text/javascript; charset=utf-8"),
    asset!("model.js", "text/javascript; charset=utf-8"),
    asset!("net.js", "text/javascript; charset=utf-8"),
    asset!("vendor/loro/LICENSE", "text/plain; charset=utf-8"),
    asset!("vendor/loro/index.js", "text/javascript; charset=utf-8"),
    asset!("vendor/loro/loro_wasm.js", "text/javascript; charset=utf-8"),
    asset!("vendor/loro/loro_wasm_bg.wasm", "application/wasm"),
    asset!(
        "vendor/loro/snippets/loro-wasm-49e3006aa8296eb1/inline0.js",
        "text/javascript; charset=utf-8"
    ),
    asset!(
        "vendor/loro/snippets/loro-wasm-49e3006aa8296eb1/inline1.js",
        "text/javascript; charset=utf-8"
    ),
    asset!(
        "vendor/loro/snippets/loro-wasm-49e3006aa8296eb1/inline2.js",
        "text/javascript; charset=utf-8"
    ),
    asset!(
        "vendor/loro/snippets/loro-wasm-49e3006aa8296eb1/inline3.js",
        "text/javascript; charset=utf-8"
    ),
    asset!(
        "vendor/loro/snippets/loro-wasm-49e3006aa8296eb1/inline4.js",
        "text/javascript; charset=utf-8"
    ),
    asset!(
        "vendor/loro/snippets/loro-wasm-49e3006aa8296eb1/inline5.js",
        "text/javascript; charset=utf-8"
    ),
];

/// What the page may load and connect to: its own files and its own
/// server, and nothing else. `wasm-unsafe-eval` lets it compile the
/// document engine, which is WebAssembly.
const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; \
     style-src 'self'; connect-src 'self' ws: wss:; img-src 'self' data:; \
     object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'";

/// The routes that serve the web client.
pub fn routes<S: Clone + Send + Sync + 'static>() -> Router<S> {
    Router::new()
        .route("/", get(|| async { serve("index.html") }))
        .route(
            "/assets/{*path}",
            get(|Path(path): Path<String>| async move { serve(&path) }),
        )
}

/// The asset served at `path` under `/assets/`, if there is one.
pub fn asset(path: &str) -> Option<&'static Asset> {
    ASSETS.iter().find(|asset| asset.path == path)
}

fn serve(path: &str) -> Response {
    let Some(asset) = asset(path) else {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    };
    let mut response = asset.bytes.into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(asset.content_type),
    );
    // The files change only with the binary, and the binary gives them no
    // versioned names, so a browser must ask each time.
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CONTENT_SECURITY_POLICY),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
}
