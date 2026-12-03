//! Per-run inference broker for compute-only Pi. The worker has no reason
//! to know engine URLs/credentials or to reach the network. All messages
//! use its existing private stdio channel; there is no new HTTP listener.
use std::{io::Read, net::SocketAddrV4, time::Duration};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use tokio::sync::{Semaphore, mpsc};

use super::providers::PiProvider;

const REQUEST_LIMIT: usize = 64 * 1024 * 1024;
const CHUNK: usize = 16 * 1024;
// A cancelled worker may leave an upstream read in progress. Do not start
// another provider request until that blocking connection actually exits.
static UPSTREAM_SLOT: Semaphore = Semaphore::const_new(1);

pub(super) const PRELOAD: &str = include_str!("compute-worker/inference.cjs");
pub(super) const BASE_URL: &str = "http://lyra-inference.invalid/v1";
pub(super) const TOKEN: &str = "lyra-compute-broker";

pub(super) struct Broker {
    provider: PiProvider,
    endpoint: String,
    model: String,
    active: Option<(u64, mpsc::Receiver<Value>)>,
    last_id: u64,
    upstream: Option<tokio::task::JoinHandle<()>>,
}

impl Broker {
    pub(super) fn new(provider: &PiProvider, model: &str) -> Result<Self, String> {
        // The owner-selected provider is fixed by the server, not the worker.
        // Never allow arbitrary hosts, URLs, credentials or redirects.
        let authority = provider.base_url.strip_prefix("http://")
            .and_then(|url| url.strip_suffix("/v1"))
            .ok_or("Compute inference requires a local HTTP provider")?;
        let addr: SocketAddrV4 = authority.parse().map_err(|_| "Compute inference requires a numeric IPv4 endpoint")?;
        if !addr.ip().is_loopback() || addr.port() == 0 {
            return Err("Compute inference provider must use loopback".into());
        }
        Ok(Self {
            provider: provider.clone(),
            endpoint: format!("http://{addr}/v1/chat/completions"),
            model: model.to_owned(),
            active: None,
            last_id: 0,
            upstream: None,
        })
    }

    pub(super) async fn handle(&mut self, event: &Value) -> Result<Value, String> {
        let id = event["id"].as_u64().ok_or("Invalid inference RPC id")?;
        if id <= self.last_id { return Err("Inference RPC ids must increase".into()); }
        self.last_id = id;
        let result = match event["operation"].as_str() {
            Some("start") => self.start(id, event["body"].clone()).await,
            Some("pull") => self.pull(event["request"].as_u64()).await,
            Some("cancel") => {
                if self.active.as_ref().is_some_and(|(key, _)| Some(*key) == event["request"].as_u64()) {
                    self.active.take();
                }
                Ok(json!({"done": true}))
            }
            _ => Err("Unsupported inference operation".into()),
        };
        Ok(match result {
            Ok(value) => json!({"type":"lyra_inference_reply","id":id,"ok":true,"result":value}),
            Err(error) => json!({"type":"lyra_inference_reply","id":id,"ok":false,"error":error}),
        })
    }

    pub(super) async fn start(&mut self, id: u64, body: Value) -> Result<Value, String> {
        if self.active.is_some() {
            return Err("An inference request is already active; finish or cancel it first".into());
        }
        let log = lyra_protocol::client_connection::connection_log;
        validate_body(&body, &self.model).map_err(|error| {
            log("host: inference request validation rejected");
            error
        })?;
        let permit = UPSTREAM_SLOT.try_acquire().map_err(|_| {
            log("host: inference start blocked by previous upstream connection");
            "Previous compute inference is still closing; retry after it releases"
        })?;
        log("host: sending inference request to local engine");
        let started = std::time::Instant::now();
        let provider = self.provider.clone();
        let endpoint = self.endpoint.clone();
        let (sender, mut receiver) = mpsc::channel(4);
        self.upstream=Some(tokio::task::spawn_blocking(move || {
            let _permit = permit;
            // Keep the real key in the trusted server. Bound idle I/O, not
            // total generation length; never inherit a proxy or follow a redirect.
            let key = std::env::var(provider.api_key).unwrap_or_else(|_| provider.api_key.into());
            let response = ureq::AgentBuilder::new()
                .try_proxy_from_env(false).redirects(0)
                .timeout_connect(Duration::from_secs(10))
                .timeout_write(Duration::from_secs(30))
                .timeout_read(Duration::from_secs(300))
                .build().post(&endpoint)
                .set("Authorization", &format!("Bearer {key}"))
                .set("Accept", "text/event-stream, application/json")
                .send_json(body);
            let response = match response {
                Ok(response) => response,
                Err(ureq::Error::Status(_, response)) => response,
                Err(_) => {
                    log("host: local inference provider unreachable or header deadline expired");
                    let _ = sender.blocking_send(json!({"error":"Local inference provider unreachable"}));
                    return;
                }
            };
            let status = response.status();
            log(&format!("host: engine response HTTP {status} after {}ms", started.elapsed().as_millis()));
            if !(200..=599).contains(&status) || (300..400).contains(&status) {
                let _ = sender.blocking_send(json!({"error":"Provider redirect or unsupported status rejected"}));
                return;
            }
            let content_type = response.header("Content-Type").unwrap_or("application/json").to_owned();
            if sender.blocking_send(json!({"status":status,"content_type":content_type})).is_err() { return; }
            let mut reader = response.into_reader();
            let mut bytes = vec![0u8; CHUNK];
            loop {
                match reader.read(&mut bytes) {
                    Ok(0) => {
                        let _ = sender.blocking_send(json!({"done":true}));
                        break;
                    }
                    Ok(count) => {
                        if sender.blocking_send(json!({"chunk":STANDARD.encode(&bytes[..count])})).is_err() { break; }
                    }
                    Err(_) => {
                        let _ = sender.blocking_send(json!({"error":"Local inference stream interrupted"}));
                        break;
                    }
                }
            }
        }));
        let header = receiver.recv().await.ok_or("Inference provider closed before headers")?;
        if let Some(error) = header["error"].as_str() { return Err(error.into()); }
        self.active = Some((id, receiver));
        Ok(header)
    }

    pub(super) async fn pull(&mut self, request: Option<u64>) -> Result<Value, String> {
        let (id, receiver) = self.active.as_mut().ok_or("No active inference stream")?;
        if request != Some(*id) { return Err("Inference stream id mismatch".into()); }
        let value = receiver.recv().await;
        match value {
            Some(value) => {
                if value["done"] == true || value["error"].is_string() { self.active.take(); }
                if let Some(error) = value["error"].as_str() { return Err(error.into()); }
                Ok(value)
            }
            None => {
                self.active.take();
                Err("Inference provider closed without completion".into())
            }
        }
    }
    // For paired text, retain the physical execution reservation until
    // the blocking upstream worker has actually exited. Dropping only the
    // stream receiver is not a completion/cancellation acknowledgment.
    pub(super) async fn drain(mut self)->Result<(),String>{
        self.active.take();
        if let Some(worker)=self.upstream.take(){
            worker.await.map_err(|_|"Local inference worker failed".to_owned())?;
        }
        Ok(())
    }
}

pub(super) fn validate_body(body: &Value, model: &str) -> Result<(), String> {
    let map = body.as_object().ok_or("Expected inference JSON object")?;
    if body["model"].as_str() != Some(model) {
        return Err("Inference model must match the admitted worker model".into());
    }
    // Keep only the chat-completions fields used by our two local engines.
    // In particular, do not accept provider-specific URLs, templates,
    // arbitrary runtime options, model loading or file retrieval requests.
    const ALLOWED: &[&str] = &[
        "model","messages","tools","tool_choice","parallel_tool_calls",
        "stream","stream_options","max_tokens","max_completion_tokens",
        "temperature","top_p","top_k","min_p","frequency_penalty",
        "presence_penalty","stop","seed","reasoning_effort","reasoning",
        "chat_template_kwargs","thinking","store","n","user",
        "response_format","logprobs","top_logprobs","service_tier","enable_thinking","thinking_budget","prompt_cache_key","prompt_cache_retention",
    ];
    if map.keys().any(|key| !ALLOWED.contains(&key.as_str())) {
        return Err("Unsupported inference request field".into());
    }
    if body.get("n").is_some_and(|n| n.as_u64() != Some(1)) {
        return Err("Compute inference supports one completion per request".into());
    }
    // The local model may propose function calls for Pi, but must never
    // request engine-hosted web/search/shell tools or a provider connector.
    if let Some(tools) = body.get("tools") {
        let tools = tools.as_array().ok_or("Expected function tool definitions")?;
        if tools.iter().any(|tool| tool["type"] != "function"
            || tool.as_object().is_none_or(|fields| fields.keys().any(|key| !["type", "function"].contains(&key.as_str())))
            || !tool["function"]["name"].is_string()) {
            return Err("Only client-side function tools are permitted in compute inference".into());
        }
    }
    if let Some(choice) = body.get("tool_choice") {
        let valid = matches!(choice.as_str(), Some("auto" | "none" | "required"))
            || (choice["type"] == "function" && choice["function"]["name"].is_string()
                && choice.as_object().is_some_and(|fields| fields.keys().all(|key| ["type", "function"].contains(&key.as_str()))));
        if !valid { return Err("Unsupported compute inference tool choice".into()); }
    }
    let messages = body["messages"].as_array().ok_or("Expected chat messages")?;
    // Remote media URLs can induce a server-side network fetch. Permit only
    // text and inline base64 images in chat content.
    for message in messages {
        let message = message.as_object().ok_or("Invalid chat message")?;
        if message.keys().any(|key| !["role","content","name","tool_call_id","tool_calls","function_call",
            "reasoning_content","reasoning","reasoning_details","reasoning_opaque","refusal"].contains(&key.as_str()))
            || !message.get("role").and_then(Value::as_str).is_some_and(|role|
                matches!(role, "system" | "developer" | "user" | "assistant" | "tool" | "function"))
        {
            return Err("Unsupported compute chat message fields or role".into());
        }
        if let Some(content) = message.get("content") {
            match content {
                Value::String(_) | Value::Null => {}
                Value::Array(parts) => {
                    for part in parts {
                        match part["type"].as_str() {
                            Some("text") if part["text"].is_string() && part.as_object().is_some_and(|fields| fields.keys().all(|key| ["type", "text"].contains(&key.as_str()))) => {}
                            Some("image_url") if part.as_object().is_some_and(|fields| fields.keys().all(|key| ["type", "image_url"].contains(&key.as_str())))
                                && part["image_url"].as_object().is_some_and(|fields| fields.keys().all(|key| ["url", "detail"].contains(&key.as_str())))
                                && part["image_url"]["url"].as_str().is_some_and(|url|
                                ["data:image/png;base64,","data:image/jpeg;base64,","data:image/webp;base64,","data:image/gif;base64,"]
                                    .iter().any(|prefix| url.starts_with(prefix))) => {}
                            _ => return Err("Only text and inline images are permitted in compute inference".into()),
                        }
                    }
                }
                _ => return Err("Unsupported chat content".into()),
            }
        }
    }
    if serde_json::to_vec(body).map_err(|_| "Invalid inference request")?.len() > REQUEST_LIMIT {
        return Err("Inference request exceeds transport limit".into());
    }
    Ok(())
}
