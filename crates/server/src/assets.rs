use axum::http::{StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};

/// `(path, content type, bytes)`. The UI has no build step: these are the files as written.
pub const FILES: &[(&str, &str, &[u8])] = &[
    ("index.html", "text/html; charset=utf-8", include_bytes!("../ui/index.html")),
    ("style.css", "text/css; charset=utf-8", include_bytes!("../ui/style.css")),
    ("app.js", "text/javascript; charset=utf-8", include_bytes!("../ui/app.js")),
    ("api.js", "text/javascript; charset=utf-8", include_bytes!("../ui/api.js")),
    ("systems.js", "text/javascript; charset=utf-8", include_bytes!("../ui/systems.js")),
    ("graph.js", "text/javascript; charset=utf-8", include_bytes!("../ui/graph.js")),
    ("layout.js", "text/javascript; charset=utf-8", include_bytes!("../ui/layout.js")),
    ("charts.js", "text/javascript; charset=utf-8", include_bytes!("../ui/charts.js")),
    ("icon.svg", "image/svg+xml", include_bytes!("../ui/icon.svg")),
];

pub async fn serve(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };
    match FILES.iter().find(|(name, _, _)| *name == path) {
        Some((_, kind, body)) => ([(header::CONTENT_TYPE, *kind)], *body).into_response(),
        None => (StatusCode::NOT_FOUND, "not found\n").into_response(),
    }
}
