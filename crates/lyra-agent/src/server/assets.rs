use std::{
    hash::{DefaultHasher, Hash, Hasher},
    sync::{Arc, LazyLock},
};

use axum::{Router, http::header, response::Html, routing::get};

use super::App;

const DASHBOARD_TEMPLATE: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/index.html"));
const JAVASCRIPT: &str = "text/javascript; charset=utf-8";
const ASSETS: &[(&str, &str, &str)] = &[
    (
        "/app.css",
        "text/css; charset=utf-8",
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/app.css")),
    ),
    (
        "/lyra.svg",
        "image/svg+xml",
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/lyra.svg")),
    ),
    (
        "/lyra.webmanifest",
        "application/manifest+json",
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/lyra.webmanifest")),
    ),
    (
        "/startup-log",
        "text/html; charset=utf-8",
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/startup-log.html")),
    ),
    ("/app.js", JAVASCRIPT, include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/app.js"))),
    ("/compute-bootstrap.js", JAVASCRIPT, include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/compute-bootstrap.js"))),
    ("/js/paired-devices.js", JAVASCRIPT, include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/js/paired-devices.js"))),
    ("/js/connection-notifications.js", JAVASCRIPT, include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/js/connection-notifications.js"))),
    ("/js/launcher.js", JAVASCRIPT, include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/js/launcher.js"))),
    ("/js/startup-log.js", JAVASCRIPT, include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/js/startup-log.js"))),
    ("/js/api.js", JAVASCRIPT, include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/js/api.js"))),
    ("/js/devices.js", JAVASCRIPT, include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/js/devices.js"))),
    (
        "/service-worker.js",
        JAVASCRIPT,
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/service-worker.js")),
    ),
    (
        "/js/commands.js",
        JAVASCRIPT,
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/js/commands.js")),
    ),
    (
        "/js/sessions.js",
        JAVASCRIPT,
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/js/sessions.js")),
    ),
    (
        "/js/benchmark-results.js",
        JAVASCRIPT,
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/js/benchmark-results.js")),
    ),
    (
        "/js/context-settings.js",
        JAVASCRIPT,
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/js/context-settings.js")),
    ),
    (
        "/js/layout.js",
        JAVASCRIPT,
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/js/layout.js")),
    ),
    (
        "/js/memory-budget.js",
        JAVASCRIPT,
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/js/memory-budget.js")),
    ),
    (
        "/js/model-api.js",
        JAVASCRIPT,
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/js/model-api.js")),
    ),
    (
        "/js/model-list.js",
        JAVASCRIPT,
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/js/model-list.js")),
    ),
    (
        "/js/models.js",
        JAVASCRIPT,
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/js/models.js")),
    ),
    (
        "/js/resource-settings.js",
        JAVASCRIPT,
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/js/resource-settings.js")),
    ),
    (
        "/js/rustingstrata.js",
        JAVASCRIPT,
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/js/rustingstrata.js")),
    ),
    (
        "/js/telemetry.js",
        JAVASCRIPT,
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/js/telemetry.js")),
    ),
    ("/js/ui.js", JAVASCRIPT, include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/js/ui.js"))),
    (
        "/vendor/markdown-it.min.js",
        JAVASCRIPT,
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/vendor/markdown-it.min.js")),
    ),
    (
        "/js/markdown.js",
        JAVASCRIPT,
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/js/markdown.js")),
    ),
    (
        "/js/projects.js",
        JAVASCRIPT,
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/js/projects.js")),
    ),
    (
        "/js/project-history.js",
        JAVASCRIPT,
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/js/project-history.js")),
    ),
    (
        "/js/tool-preview.js",
        JAVASCRIPT,
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/js/tool-preview.js")),
    ),
    (
        "/js/chat-thinking.js",
        JAVASCRIPT,
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/js/chat-thinking.js")),
    ),
    (
        "/js/skills.js",
        JAVASCRIPT,
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/js/skills.js")),
    ),
    (
        "/js/mcp-servers.js",
        JAVASCRIPT,
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/js/mcp-servers.js")),
    ),
];

static UI_REVISION: LazyLock<String> = LazyLock::new(|| {
    let mut hasher = DefaultHasher::new();
    (DASHBOARD_TEMPLATE, ASSETS).hash(&mut hasher);
    format!("{:016x}", hasher.finish())
});
static DASHBOARD_HTML: LazyLock<String> =
    LazyLock::new(|| DASHBOARD_TEMPLATE.replace("__LYRA_UI_REVISION__", revision()));

pub(super) fn revision() -> &'static str {
    &UI_REVISION
}

static COMPUTE_HTML: LazyLock<String> = LazyLock::new(|| {
    DASHBOARD_HTML.replace("src=\"/app.js\"", "src=\"/compute-bootstrap.js\"")
});

pub(super) async fn client_page() -> Html<&'static str> { Html(COMPUTE_HTML.as_str()) }

pub(super) fn routes() -> Router<Arc<App>> { shared_routes(false).route("/client-dashboard", get(client_page)) }

pub(super) fn shared_routes<S: Clone + Send + Sync + 'static>(compute: bool) -> Router<S> {
    let mut router = Router::new().route("/", get(move || async move {
        Html(if compute { COMPUTE_HTML.as_str() } else { DASHBOARD_HTML.as_str() })
    }));
    for &(path, mime, content) in ASSETS {
        router = router.route(
            path,
            get(move || async move { ([(header::CONTENT_TYPE, mime)], content) }),
        );
    }
    router
}
