use std::{hash::{DefaultHasher, Hash, Hasher}, sync::{Arc, LazyLock}};
use axum::{Router, http::header, response::Html, routing::get};
use super::App;

mod embedded {
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../frontend/embedded-routes.rs"));
}

static UI_REVISION: LazyLock<String> = LazyLock::new(|| {
    let mut hash = DefaultHasher::new();
    (embedded::DASHBOARD_HTML, embedded::ASSETS).hash(&mut hash);
    format!("{:016x}", hash.finish())
});

static DASHBOARD_HTML: LazyLock<String> = LazyLock::new(|| embedded::DASHBOARD_HTML.replace("__LYRA_UI_REVISION__", revision()));
pub(super) fn revision() -> &'static str { &UI_REVISION }
pub(super) async fn client_page() -> Html<&'static str> { Html(DASHBOARD_HTML.as_str()) }
pub(super) fn routes() -> Router<Arc<App>> { shared_routes(false).route("/client-dashboard", get(client_page)) }

pub(super) fn shared_routes<S: Clone + Send + Sync + 'static>(_compute: bool) -> Router<S> {
    embedded::routes()
        .route("/", get(|| async { Html(DASHBOARD_HTML.as_str()) }))
        .route("/lyra.svg", get(|| async { ([(header::CONTENT_TYPE, "image/svg+xml")], include_str!("../../../../assets/lyra.svg")) }))
        // A temporary retirement endpoint removes previously registered
        // service workers. Never register a new worker from the dashboard.
        .route("/service-worker.js", get(|| async { ([(header::CONTENT_TYPE, "text/javascript; charset=utf-8"),(header::CACHE_CONTROL,"no-store")], "self.addEventListener('install',()=>self.skipWaiting());self.addEventListener('activate',event=>event.waitUntil(self.registration.unregister()));") }))
        .route("/startup-log", get(|| async { Html(include_str!("../../../../web/startup-log.html")) }))
        .route("/app.css", get(|| async { ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], include_str!("../../../../web/app.css")) }))
        .route("/js/startup-log.js", get(|| async { ([(header::CONTENT_TYPE, "text/javascript; charset=utf-8")], include_str!("../../../../web/js/startup-log.js")) }))
}
