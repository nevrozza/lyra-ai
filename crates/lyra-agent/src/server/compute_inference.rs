//! Bounded upstream SSE relay for paired inference. Real engine endpoints
//! and credentials remain on Compute; no Pi process is launched here.
use std::{io::Read, net::SocketAddrV4, sync::LazyLock, time::Duration};

use serde_json::Value;
use tokio::sync::{Semaphore, mpsc};

use super::providers::PiProvider;

const REQUEST_LIMIT: usize = 64 * 1024 * 1024;
pub(super) const CHUNK: usize = 16 * 1024;
// Reuse local HTTP connections without changing timeouts or the trust boundary.
static INFERENCE_HTTP: LazyLock<ureq::Agent> = LazyLock::new(|| ureq::AgentBuilder::new()
    .try_proxy_from_env(false).redirects(0)
    .timeout_connect(Duration::from_secs(10))
    .timeout_write(Duration::from_secs(30))
    .timeout_read(Duration::from_secs(300))
    .build());
// A cancelled worker may leave an upstream read in progress. Do not start
// another provider request until that blocking connection actually exits.
static UPSTREAM_SLOT: Semaphore = Semaphore::const_new(1);

pub(super) struct ResponseHeader {
    pub status:u16,
    pub content_type:String,
}

// Bytes stay binary inside Compute. Only the authenticated link's final
// reply needs JSON/base64; do not allocate encoded strings for every hop.
enum UpstreamFrame {
    Header(ResponseHeader),
    Chunk(Vec<u8>),
    Done,
    Error(String),
}

pub(super) struct Broker {
    provider: PiProvider,
    endpoint: String,
    model: String,
    active: Option<(u64, mpsc::Receiver<UpstreamFrame>)>,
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
            upstream: None,
        })
    }

    pub(super) async fn start(&mut self, id: u64, body: Value) -> Result<ResponseHeader, String> {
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
        let (sender, mut receiver) = mpsc::channel(8);
        self.upstream=Some(tokio::task::spawn_blocking(move || {
            let _permit = permit;
            // Keep the real key in the trusted server. Bound idle I/O, not
            // total generation length; never inherit a proxy or follow a redirect.
            let key = std::env::var(provider.api_key).unwrap_or_else(|_| provider.api_key.into());
            let response = INFERENCE_HTTP.post(&endpoint)
                .set("Authorization", &format!("Bearer {key}"))
                .set("Accept", "text/event-stream, application/json")
                .send_json(body);
            let response = match response {
                Ok(response) => response,
                Err(ureq::Error::Status(_, response)) => response,
                Err(_) => {
                    log("host: local inference provider unreachable or header deadline expired");
                    let _ = sender.blocking_send(UpstreamFrame::Error("Local inference provider unreachable".into()));
                    return;
                }
            };
            let status = response.status();
            log(&format!("host: engine response HTTP {status} after {}ms", started.elapsed().as_millis()));
            if !(200..=599).contains(&status) || (300..400).contains(&status) {
                let _ = sender.blocking_send(UpstreamFrame::Error("Provider redirect or unsupported status rejected".into()));
                return;
            }
            let content_type = response.header("Content-Type").unwrap_or("application/json").to_owned();
            if sender.blocking_send(UpstreamFrame::Header(ResponseHeader{status,content_type})).is_err() { return; }
            let mut reader = response.into_reader();
            let mut bytes = vec![0u8; CHUNK];
            let mut chunks=0u64;let mut total=0u64;let mut first_ms=None;
            let mut completed=false;
            loop {
                match reader.read(&mut bytes) {
                    Ok(0) => {
                        completed=true;
                        let _ = sender.blocking_send(UpstreamFrame::Done);
                        break;
                    }
                    Ok(count) => {
                        chunks=chunks.saturating_add(1);total=total.saturating_add(count as u64);
                        if first_ms.is_none(){
                            first_ms=Some(started.elapsed().as_millis());
                            log(&format!("host: first engine body bytes after {}ms ({} bytes)",first_ms.unwrap_or_default(),count));
                        }
                        if sender.blocking_send(UpstreamFrame::Chunk(bytes[..count].to_vec())).is_err() { break; }
                    }
                    Err(_) => {
                        let _ = sender.blocking_send(UpstreamFrame::Error("Local inference stream interrupted".into()));
                        break;
                    }
                }
            }
            // HTTP read chunks are not token or SSE-event counts.
            log(&format!("host: engine body completed={completed} chunks={chunks} bytes={total} first_body_ms={first_ms:?} elapsed_ms={}",started.elapsed().as_millis()));
        }));
        let header=match receiver.recv().await{
            Some(UpstreamFrame::Header(header))=>header,
            Some(UpstreamFrame::Error(error))=>return Err(error),
            _=>return Err("Inference provider closed before headers".into()),
        };
        self.active = Some((id, receiver));
        Ok(header)
    }

    pub(super) async fn pull(&mut self, request: Option<u64>) -> Result<Option<Vec<u8>>, String> {
        let (id, receiver) = self.active.as_mut().ok_or("No active inference stream")?;
        if request != Some(*id) { return Err("Inference stream id mismatch".into()); }
        match receiver.recv().await{
            Some(UpstreamFrame::Chunk(bytes))=>Ok(Some(bytes)),
            Some(UpstreamFrame::Done)=>{self.active.take();Ok(None)},
            Some(UpstreamFrame::Error(error))=>{self.active.take();Err(error)},
            _=>{self.active.take();Err("Inference provider closed without completion".into())},
        }
    }
    // Retain the physical execution reservation until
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
    lyra_protocol::client_link::validate_completion_content(body)?;
    if serde_json::to_vec(body).map_err(|_| "Invalid inference request")?.len() > REQUEST_LIMIT {
        return Err("Inference request exceeds transport limit".into());
    }
    Ok(())
}
