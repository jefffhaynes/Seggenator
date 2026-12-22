//! The app's static files: embedded at build time, or read from a directory.

use std::path::{Component, Path, PathBuf};

use axum::body::Body;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};

include!(concat!(env!("OUT_DIR"), "/assets.rs"));

/// Whether this build carries the app's front end.
pub fn has_embedded_app() -> bool {
    ASSETS.iter().any(|(path, _)| *path == "index.html")
}

#[derive(Debug)]
pub(crate) struct Assets {
    dir: Option<PathBuf>,
}

impl Assets {
    pub(crate) fn new(dir: Option<PathBuf>) -> Self {
        Assets { dir }
    }

    async fn load(&self, path: &str) -> Option<Vec<u8>> {
        match &self.dir {
            Some(dir) => {
                let rel = safe_relative(path)?;
                tokio::fs::read(dir.join(rel)).await.ok()
            }
            None => ASSETS
                .iter()
                .find(|(p, _)| *p == path)
                .map(|(_, bytes)| bytes.to_vec()),
        }
    }

    /// Answers a GET for `path`. Paths without a file extension are the app's own routes
    /// and get `index.html`.
    pub(crate) async fn respond(&self, path: &str, host: &str) -> Response {
        let path = path.trim_start_matches('/');
        let path = if path.is_empty() { "index.html" } else { path };
        let (path, bytes) = match self.load(path).await {
            Some(bytes) => (path, bytes),
            None if !has_extension(path) => match self.load("index.html").await {
                Some(bytes) => ("index.html", bytes),
                None => return not_built(),
            },
            None if path == "index.html" => return not_built(),
            None => return (StatusCode::NOT_FOUND, "not found").into_response(),
        };
        let mut response = Response::new(Body::from(bytes));
        let headers = response.headers_mut();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static(content_type(path)));
        // Vite puts a content hash in every file name under assets/.
        let cache = if path.starts_with("assets/") {
            "public, max-age=31536000, immutable"
        } else {
            "no-cache"
        };
        headers.insert(CACHE_CONTROL, HeaderValue::from_static(cache));
        security_headers(headers, host);
        response
    }
}

fn security_headers(headers: &mut axum::http::HeaderMap, host: &str) {
    let csp = format!(
        "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
         img-src 'self' data: blob:; font-src 'self' data:; connect-src 'self' ws://{host}; \
         object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'"
    );
    if let Ok(v) = HeaderValue::from_str(&csp) {
        headers.insert("content-security-policy", v);
    }
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    headers.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
}

fn not_built() -> Response {
    let page = "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>dseg app</title>\
        <meta name=\"color-scheme\" content=\"light dark\"></head>\
        <body style=\"font-family: system-ui, sans-serif; max-width: 40rem; margin: 4rem auto; line-height: 1.5\">\
        <h1>The app's front end is not in this build</h1>\
        <p>Build it, then rebuild the program so it is embedded:</p>\
        <pre>cd app\nnpm ci\nnpm run build\ncargo build -p dseg-cli</pre>\
        <p>The API is running, so the CLI and MCP clients work meanwhile.</p></body></html>";
    let mut response = (StatusCode::SERVICE_UNAVAILABLE, page).into_response();
    response.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    response
}

fn has_extension(path: &str) -> bool {
    path.rsplit('/')
        .next()
        .is_some_and(|name| name.contains('.'))
}

/// `path` as a relative path with no `..`, root or prefix components.
fn safe_relative(path: &str) -> Option<PathBuf> {
    let p = Path::new(path);
    p.components()
        .all(|c| matches!(c, Component::Normal(_)))
        .then(|| p.to_path_buf())
}

fn content_type(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "txt" => "text/plain; charset=utf-8",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_cannot_escape_the_directory() {
        assert!(safe_relative("assets/app.js").is_some());
        assert!(safe_relative("../secret").is_none());
        assert!(safe_relative("assets/../../secret").is_none());
        assert!(safe_relative("/etc/passwd").is_none());
    }

    #[test]
    fn app_routes_have_no_extension() {
        assert!(!has_extension("debug/registers"));
        assert!(has_extension("assets/index-abc.js"));
        assert!(!has_extension("v1.2/console"));
    }
}
