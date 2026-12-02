// Compile-time asset table. No directory listing, dynamic path resolution,
// filesystem reads, or generic SPA fallback that could swallow API routes.
use axum::{Router, http::header, routing::get};

include!(concat!(env!("OUT_DIR"), "/embedded-ui.rs"));

pub fn routes<S: Clone + Send + Sync + 'static>() -> Router<S> {
    let mut router = Router::new();
    for &(path, mime, bytes) in ASSETS {
        router = router.route(path, get(move || async move { ([(header::CONTENT_TYPE, mime)], bytes) }));
    }
    router
}
