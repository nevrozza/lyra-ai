use std::{io, sync::Arc};

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};

mod probe;

use super::App;

pub(super) use lyra_workspace::mcp_settings::Store;
use lyra_workspace::mcp_settings::{Config, Server, revision, bad_request, storage_error, Error};

pub(super) fn routes() -> Router<Arc<App>> {
    Router::new()
        .route(
            "/settings/mcp-servers",
            get(get_settings).post(save_settings),
        )
        .layer(DefaultBodyLimit::max(64 * 1024))
}

fn require_local(app: &App) -> Result<(), Error> {
    if app.lan_host.is_none() && app.compute.is_none() {
        return Ok(());
    }
    Err((
        StatusCode::FORBIDDEN,
        "Подключения MCP доступны в локальном режиме Lyra.".into(),
    ))
}

fn missing_server(name: &str) -> Error { (StatusCode::NOT_FOUND, format!("MCP server not found: {name}")) }

fn response(config: Config) -> (HeaderMap, Json<Config>) {
    let mut headers = HeaderMap::new();
    headers.insert(header::ETAG, HeaderValue::from_str(&revision(&config)).expect("valid ETag"));
    (headers, Json(config))
}

async fn get_settings(State(app): State<Arc<App>>) -> Result<(HeaderMap, Json<Config>), Error> {
    // HTTP adapters enforce owner access. Paired MCP still uses the
    // separate require_local guard below and cannot read these credentials.
    if app.lan_host.is_some() { require_local(&app)?; }
    app.mcp_servers.load().await.map(response).map_err(storage_error)
}

async fn save_settings(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(config): Json<Config>,
) -> Result<(HeaderMap, Json<Config>), Error> {
    if app.lan_host.is_some() { require_local(&app)?; }
    tokio::spawn(async move {
        let config = app.mcp_servers.replace(&headers, config).await?;
        app.task.send_modify(crate::run::Snapshot::mcp_servers_changed);
        Ok(response(config))
    }).await.map_err(|error| storage_error(io::Error::other(error)))?
}

// The orchestrator sees configuration metadata only, not credential values,
// arguments, URLs (which may contain tokens), or arbitrary environment data.
fn summary(name: &str, server: &Server) -> Value {
    json!({
        "name": name,
        "type": if server.url.is_some() { "streamable-http" } else { "stdio" },
        "enabled": server.enabled,
        "exposure": server.exposure,
        "toolExposure": server.tool_exposure,
        "timeout": server.timeout,
        "has_env": !server.env.is_empty(),
        "has_headers": !server.headers.is_empty(),
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SaveServer {
    name: String,
    server: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NamedServer {
    name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct EnableServer {
    name: String,
    enabled: bool,
}

pub(super) async fn list_for_orchestrator(app: &App) -> Result<Value, Error> {
    require_local(app)?;
    let config = app.mcp_servers.load().await.map_err(storage_error)?;
    Ok(json!({"servers": config.mcp_servers.iter().map(|(name, server)| summary(name, server)).collect::<Vec<_>>(),
        "applies_to": "next Work run"}))
}

fn owner_required() -> Error {
    (StatusCode::FORBIDDEN, "Изменять или включать подключения MCP может только владелец в локальном Dashboard. Откройте «Серверы MCP» и проверьте настройки.".into())
}

// The orchestrator may prepare a new inactive entry, but cannot alter an
// existing connection or grant itself permission to launch a process or
// send credentials. The dashboard's revision-checked save is the owner gate.
fn propose(config: &mut Config, mut input: SaveServer) -> Result<Value, Error> {
    if config.mcp_servers.contains_key(&input.name) {
        return Err(owner_required());
    }
    let fields = input.server.as_object_mut().ok_or_else(|| bad_request("server must be an object".into()))?;
    fields.insert("enabled".into(), json!(false));
    let server: Server = serde_json::from_value(input.server)
        .map_err(|error| bad_request(format!("Invalid MCP server: {error}")))?;
    let mut result = summary(&input.name, &server);
    config.mcp_servers.insert(input.name, server);
    result["owner_approval_required"] = json!(true);
    result["note"] = json!("Saved disabled. Owner must review and enable in the local Dashboard before testing or using this connection.");
    Ok(result)
}

pub(super) async fn save_for_orchestrator(app: &App, input: SaveServer) -> Result<Value, Error> {
    require_local(app)?;
    let result = app.mcp_servers.update(|config| propose(config, input)).await?;
    app.task.send_modify(crate::run::Snapshot::mcp_servers_changed);
    Ok(result)
}

pub(super) async fn enable_for_orchestrator(app: &App, input: EnableServer) -> Result<Value, Error> {
    require_local(app)?;
    if input.enabled { return Err(owner_required()); }
    let result = app.mcp_servers.update(|config| {
        let server = config.mcp_servers.get_mut(&input.name).ok_or_else(|| missing_server(&input.name))?;
        server.enabled = false;
        Ok(summary(&input.name, server))
    }).await?;
    app.task.send_modify(crate::run::Snapshot::mcp_servers_changed);
    Ok(result)
}

pub(super) async fn remove_for_orchestrator(app: &App, input: NamedServer) -> Result<Value, Error> {
    require_local(app)?;
    let result = app.mcp_servers.update(|config| {
        let removed = config.mcp_servers.remove(&input.name).is_some();
        Ok(json!({"name": input.name, "removed": removed}))
    }).await?;
    app.task.send_modify(crate::run::Snapshot::mcp_servers_changed);
    Ok(result)
}

pub(super) async fn test_for_orchestrator(app: &App, input: NamedServer) -> Result<Value, Error> {
    require_local(app)?;
    let config = app.mcp_servers.load().await.map_err(storage_error)?;
    let server = config.mcp_servers.get(&input.name).ok_or_else(|| missing_server(&input.name))?;
    // A handshake can execute stdio code or transmit HTTP credentials.
    // Only the exact saved, owner-enabled configuration may be tested.
    if !server.enabled { return Err(owner_required()); }
    let tools = probe::test(server).await.map_err(|message| (StatusCode::BAD_GATEWAY, message))?;
    Ok(json!({"name": input.name, "connected": true, "enabled": server.enabled, "tools": tools,
        "note": "MCP handshake succeeded; tools discovered when supported. No tool invoked. Work uses its own Pi connection."}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn stores_servers_and_only_stages_enabled_connections_for_pi() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("mcp-servers.json"));
        assert!(store.enabled_snapshot().await.unwrap().is_none());
        let config: Config = serde_json::from_value(json!({"mcpServers": {
            "local": {"command": "uvx", "args": ["mcp-server-time"]},
            "remote": {"type": "streamable-http", "url": "https://example.com/mcp",
                "headers": {"Authorization": "Bearer ${API_TOKEN}"}, "toolExposure": {"write": "hidden"}},
            "off": {"command": "unused", "enabled": false}
        }})).unwrap();
        config.validate().unwrap();
        store.save(config, store.1.clone().lock_owned().await).await.unwrap();
        let snapshot = store.enabled_snapshot().await.unwrap().unwrap();
        let staged: serde_json::Value = serde_json::from_slice(&snapshot).unwrap();
        let servers = staged["mcpServers"].as_object().unwrap();
        assert_eq!(servers.len(), 2);
        assert_eq!(servers["local"]["exposure"], "direct");
        assert_eq!(servers["remote"]["toolExposure"]["write"], "hidden");
        assert!(!store.load().await.unwrap().mcp_servers["off"].enabled);
    }

    #[test]
    fn orchestrator_proposes_disabled_servers_without_changing_existing_connections() {
        let mut config: Config = serde_json::from_value(json!({"mcpServers": {
            "docs": {"url":"https://example.com/mcp", "headers":{"Authorization":"secret"}},
            "local": {"command":"node"}
        }})).unwrap();
        assert!(propose(&mut config, SaveServer { name:"docs".into(), server:json!({"url":"https://other.example/mcp"}) }).is_err());
        assert_eq!(config.mcp_servers["docs"].headers["Authorization"], "secret");
        assert_eq!(config.mcp_servers["docs"].url.as_deref(), Some("https://example.com/mcp"));
        let result = propose(&mut config, SaveServer { name:"new".into(), server:json!({"command":"uvx","enabled":true}) }).unwrap();
        assert_eq!(result["owner_approval_required"], true);
        assert!(!config.mcp_servers["new"].enabled);
        assert!(config.mcp_servers["local"].enabled);
        config.validate().unwrap();
    }

    #[test]
    fn validates_transport_and_rejects_conflicting_names_and_shell_values() {
        for servers in [
            json!({"mix": {"url": "https://example.com", "command": "node"}}),
            json!({"bad": {"url": "file:///test"}}),
            json!({"bad": {"url": "https://user:pass@example.com"}}),
            json!({"bad": {"url": "https://example.com", "headers": {"X-Key":"!some-command"}}}),
            json!({"a-b": {"command": "node"}, "a_b": {"command": "node"}}),
        ] {
            let config: Config = serde_json::from_value(json!({"mcpServers": servers})).unwrap();
            assert!(config.validate().is_err());
        }
    }
}
