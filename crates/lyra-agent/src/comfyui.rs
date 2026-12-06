//! Local ComfyUI transport. The caller must own resource admission and
//! workflow approval before submitting a graph. No public RPC or arbitrary
//! URL, path, custom-node installation, or global cancellation surface.
use std::{io::Read, net::SocketAddr, time::Duration};
use serde_json::{Value, json};

const MAX_JSON: usize = 8 * 1024 * 1024;
const MAX_IMAGE: usize = 32 * 1024 * 1024;
const MAX_GRAPH: usize = 512 * 1024;

#[derive(Clone)]
pub struct ComfyUi {
    base: String,
    agent: ureq::Agent,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PromptId(String);

impl PromptId {
    fn parse(value: &str) -> Result<Self, String> {
        if value.len() != 36 || !value.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) { b == b'-' }
            else { b.is_ascii_digit() || (b'a'..=b'f').contains(&b) }
        }) {
            return Err("Invalid ComfyUI prompt ID".into());
        }
        Ok(Self(value.to_owned()))
    }

    pub fn as_str(&self) -> &str { &self.0 }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JobState {
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
    /// Neither queue nor history knows the prompt. Never resubmit automatically.
    Unknown,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImageOutput {
    filename: String,
    subfolder: String,
}

fn path_component(value: &str) -> bool {
    !value.is_empty() && value.len() <= 255 && !matches!(value, "." | "..")
        && !value.ends_with(['.', ' '])
        && !value.chars().any(|c| c.is_control() || matches!(c, '/' | '\\' | ':' | '?' | '*' | '"' | '<' | '>' | '|'))
}

impl ImageOutput {
    fn parse(value: &Value) -> Result<Self, String> {
        if value["type"] != "output" { return Err("Not a saved ComfyUI output".into()); }
        let filename = value["filename"].as_str().ok_or("Missing output filename")?;
        let subfolder = value["subfolder"].as_str().ok_or("Missing output subfolder")?;
        if !path_component(filename) || subfolder.len() > 1024
            || (!subfolder.is_empty() && !subfolder.split('/').all(path_component)) {
            return Err("Invalid ComfyUI output path".into());
        }
        if ![".png", ".jpg", ".jpeg", ".webp", ".glb"].iter().any(|ext| filename.to_ascii_lowercase().ends_with(ext)) {
            return Err("Unsupported ComfyUI image format".into());
        }
        Ok(Self { filename: filename.to_owned(), subfolder: subfolder.to_owned() })
    }

    pub fn filename(&self) -> &str { &self.filename }
}

#[derive(Debug)]
pub struct Image {
    pub media_type: &'static str,
    pub bytes: Vec<u8>,
}

fn read_bounded(response: ureq::Response, max: usize) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    response.into_reader().take(max as u64 + 1).read_to_end(&mut bytes)
        .map_err(|e| format!("ComfyUI response read failed: {e}"))?;
    if bytes.len() > max { return Err("ComfyUI response exceeds size limit".into()); }
    Ok(bytes)
}

fn http_error(error: ureq::Error) -> String {
    // Don't include arbitrary upstream response bodies, prompts, or local paths.
    match error {
        ureq::Error::Status(status, _) => format!("ComfyUI HTTP {status}"),
        ureq::Error::Transport(_) => "ComfyUI transport failed; request outcome may be unknown".into(),
    }
}

fn read_json(response: ureq::Response) -> Result<Value, String> {
    if !(200..300).contains(&response.status()) { return Err("Unexpected ComfyUI HTTP response".into()); }
    serde_json::from_slice(&read_bounded(response, MAX_JSON)?)
        .map_err(|_| "Invalid ComfyUI JSON response".into())
}

fn queue_contains(queue: &Value, key: &str, id: &PromptId) -> Result<bool, String> {
    let rows = queue[key].as_array().ok_or("Invalid ComfyUI queue response")?;
    if rows.iter().any(|row| row.get(1).and_then(Value::as_str).is_none()) {
        return Err("Invalid ComfyUI queue entry".into());
    }
    Ok(rows.iter().any(|row| row[1].as_str() == Some(id.as_str())))
}

fn history_state(entry: &Value) -> JobState {
    let status = &entry["status"];
    if status["status_str"] == "success" && status["completed"] == true {
        return JobState::Succeeded;
    }
    if status["messages"].as_array().is_some_and(|messages| messages.iter().any(|m| m[0] == "execution_interrupted")) {
        return JobState::Cancelled;
    }
    if status["status_str"] == "error" {
        return JobState::Failed;
    }
    JobState::Unknown
}

impl ComfyUi {
    /// Only an owner-configured loopback IP and port. Never follow redirects
    /// or use proxy settings for the local backend.
    pub fn new(endpoint: SocketAddr) -> Result<Self, String> {
        Self::with_timeout(endpoint, Duration::from_secs(30))
    }

    pub(crate) fn with_timeout(endpoint: SocketAddr, timeout: Duration) -> Result<Self, String> {
        if !endpoint.ip().is_loopback() || endpoint.port() == 0 {
            return Err("ComfyUI requires a loopback address and nonzero port".into());
        }
        Ok(Self {
            base: format!("http://{endpoint}"),
            agent: ureq::AgentBuilder::new()
                .redirects(0)
                .try_proxy_from_env(false)
                .timeout(timeout)
                .build(),
        })
    }

    fn get(&self, route: &str) -> Result<Value, String> {
        read_json(self.agent.get(&format!("{}{route}", self.base)).call().map_err(http_error)?)
    }

    fn post(&self, route: &str, body: Value) -> Result<ureq::Response, String> {
        let response = self.agent.post(&format!("{}{route}", self.base))
            .send_json(body).map_err(http_error)?;
        if !(200..300).contains(&response.status()) { return Err("Unexpected ComfyUI HTTP response".into()); }
        Ok(response)
    }

    pub fn health(&self) -> Result<(), String> {
        let stats = self.get("/system_stats")?;
        if !stats["system"].is_object() || !stats["devices"].is_array() {
            return Err("Unexpected ComfyUI system response".into());
        }
        Ok(())
    }

    /// Raw node inventory for local workflow registration only. It is not
    /// a capability catalog and must not be sent to a remote model wholesale.
    pub fn object_info(&self) -> Result<Value, String> {
        let info = self.get("/object_info")?;
        if !info.is_object() { return Err("Invalid ComfyUI node inventory".into()); }
        Ok(info)
    }

    /// Shape/size validation is not owner approval or node validation.
    pub(crate) fn validate_graph(graph: &Value) -> Result<(), String> {
        let nodes = graph.as_object().ok_or("Expected ComfyUI API-format graph")?;
        if nodes.is_empty() || nodes.len() > 256 || nodes.values().any(|node| {
            node["class_type"].as_str().is_none_or(str::is_empty) || !node["inputs"].is_object()
        }) {
            return Err("Invalid ComfyUI graph".into());
        }
        if serde_json::to_vec(&graph).map_err(|e| e.to_string())?.len() > MAX_GRAPH {
            return Err("ComfyUI graph too large".into());
        }
        Ok(())
    }

    /// Submit an owner-approved API-format graph. The caller is responsible
    /// for binding only declared inputs and holding the shared resource lease.
    pub fn submit_approved(&self, graph: Value) -> Result<PromptId, String> {
        Self::validate_graph(&graph)?;
        let reply = read_json(self.post("/prompt", json!({"prompt": graph}))?)?;
        PromptId::parse(reply["prompt_id"].as_str().ok_or("Missing ComfyUI prompt ID; inspect queue before retrying")?)
    }

    fn history(&self, id: &PromptId) -> Result<Value, String> {
        let history = self.get(&format!("/history/{}", id.as_str()))?;
        if !history.is_object() { return Err("Invalid ComfyUI history response".into()); }
        Ok(history)
    }

    pub fn state(&self, id: &PromptId) -> Result<JobState, String> {
        let queue = self.get("/queue")?;
        if queue_contains(&queue, "queue_running", id)? { return Ok(JobState::Running); }
        if queue_contains(&queue, "queue_pending", id)? { return Ok(JobState::Queued); }
        // Query history after queue to avoid a completion race.
        let history = self.history(id)?;
        Ok(history.get(id.as_str()).map_or(JobState::Unknown, history_state))
    }

    /// Delete only our own pending prompt. Running interruption is intentionally
    /// not implemented: older servers interpret /interrupt as global.
    /// A request racing with job start may leave it running; check the state.
    pub fn cancel_pending(&self, id: &PromptId) -> Result<JobState, String> {
        let state = self.state(id)?;
        if state != JobState::Queued { return Ok(state); }
        self.post("/queue", json!({"delete": [id.as_str()]}))?;
        // Unknown does not prove cancellation (history may be unavailable).
        self.state(id)
    }

    pub(crate) fn saved_outputs(&self,id:&PromptId,node:Option<&str>,key:&str,media_type:&str)->Result<Vec<ImageOutput>,String>{
        let history = self.history(id)?;
        let entry = history.get(id.as_str()).ok_or("ComfyUI job has no history")?;
        if history_state(entry) != JobState::Succeeded {
            return Err("ComfyUI job has not succeeded".into());
        }
        let outputs = entry["outputs"].as_object().ok_or("Missing ComfyUI outputs")?;
        let mut images = Vec::new();
        for (node_id,output) in outputs {
            if node.is_some_and(|id|id!=node_id.as_str()){continue;}
            if let Some(items) = output.get(key) {
                for item in items.as_array().ok_or("Invalid ComfyUI image list")? {
                    // Preview files are not durable outputs.
                    if item["type"] != "output" { continue; }
                    if images.len() >= 64 { return Err("Too many ComfyUI outputs".into()); }
                    let output=ImageOutput::parse(item)?;
                    let ext=match media_type{
                        "image/png"=>".png",
                        lyra_protocol::generation::GLB_MEDIA_TYPE=>".glb",
                        _=>return Err("Unsupported output media type".into()),
                    };
                    if !output.filename.to_ascii_lowercase().ends_with(ext){return Err("Unexpected output extension".into());}
                    images.push(output);
                }
            }
        }
        Ok(images)
    }

    /// The output handle comes from successful history, not arbitrary paths.
    /// Keep bytes staged; the Client's existing write policy owns project saves.
    pub fn download_image(&self, output: &ImageOutput) -> Result<Image, String> {
        let response = self.agent.get(&format!("{}/view", self.base))
            .query("filename", &output.filename)
            .query("subfolder", &output.subfolder)
            .query("type", "output")
            .call().map_err(http_error)?;
        if !(200..300).contains(&response.status()) { return Err("Unexpected ComfyUI HTTP response".into()); }
        let bytes = read_bounded(response, MAX_IMAGE)?;
        let media_type = if output.filename.to_ascii_lowercase().ends_with(".glb"){
                if !lyra_protocol::generation::valid_glb(&bytes){return Err("Invalid or non-self-contained GLB".into());}
                lyra_protocol::generation::GLB_MEDIA_TYPE
            } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") { "image/png" }
            else if bytes.starts_with(&[0xff, 0xd8, 0xff]) { "image/jpeg" }
            else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") { "image/webp" }
            else { return Err("Unexpected ComfyUI image bytes".into()); };
        Ok(Image { media_type, bytes })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Write, net::TcpListener};

    const ID: &str = "01234567-89ab-cdef-0123-456789abcdef";

    fn mock(responses: Vec<(&'static str, String)>) -> (ComfyUi, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = ComfyUi::new(listener.local_addr().unwrap()).unwrap();
        let handle = std::thread::spawn(move || {
            for (expected, body) in responses {
                let (mut stream, _) = listener.accept().unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                let mut header = Vec::new();
                while !header.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    stream.read_exact(&mut byte).unwrap();
                    header.push(byte[0]);
                    assert!(header.len() < 16384);
                }
                let header = String::from_utf8(header).unwrap();
                assert!(header.starts_with(expected), "{header}");
                let size = header.lines().find_map(|line| {
                    let (key, value) = line.split_once(':')?;
                    key.eq_ignore_ascii_case("content-length").then(|| value.trim().parse::<usize>().unwrap())
                }).unwrap_or(0);
                let mut request_body = vec![0; size];
                stream.read_exact(&mut request_body).unwrap();
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
            }
        });
        (client, handle)
    }

    #[test]
    fn loopback_only_and_output_paths_are_bounded() {
        assert!(ComfyUi::new("192.168.1.1:8188".parse().unwrap()).is_err());
        assert!(ComfyUi::new("127.0.0.1:0".parse().unwrap()).is_err());
        assert!(ComfyUi::new("[::1]:8188".parse().unwrap()).is_ok());
        assert!(PromptId::parse("../prompt").is_err());
        for subfolder in ["../other", "/absolute", "a\\b", "a//b"] {
            assert!(ImageOutput::parse(&json!({"filename":"x.png","subfolder":subfolder,"type":"output"})).is_err());
        }
        assert!(ImageOutput::parse(&json!({"filename":"x.png","subfolder":"a/b","type":"output"})).is_ok());
    }

    #[test]
    fn submit_and_read_completed_history() {
        let (client, worker) = mock(vec![
            ("POST /prompt ", json!({"prompt_id":ID}).to_string()),
            ("GET /queue ", json!({"queue_running":[],"queue_pending":[]}).to_string()),
            ("GET /history/", json!({(ID):{"status":{"status_str":"success","completed":true}}}).to_string()),
        ]);
        let id = client.submit_approved(json!({"1":{"class_type":"SaveImage","inputs":{}}})).unwrap();
        assert_eq!(id.as_str(), ID);
        assert_eq!(client.state(&id).unwrap(), JobState::Succeeded);
        worker.join().unwrap();
    }

    #[test]
    fn declarative_history_selects_only_the_declared_node_and_list(){
        let entry=json!({(ID):{"status":{"status_str":"success","completed":true},"outputs":{
            "1":{"custom":[{"filename":"unrelated.png","subfolder":"","type":"output"}]},
            "7":{"custom":[{"filename":"chosen.png","subfolder":"a","type":"output"},{"filename":"preview.png","subfolder":"","type":"temp"}],"images":[{"filename":"other.png","subfolder":"","type":"output"}]}
        }}}).to_string();
        let (client,worker)=mock(vec![("GET /history/",entry.clone()),("GET /history/",entry)]);
        let id=PromptId::parse(ID).unwrap();
        let outputs=client.saved_outputs(&id,Some("7"),"custom","image/png").unwrap();
        assert_eq!(outputs.len(),1);assert_eq!(outputs[0].filename(),"chosen.png");
        assert!(client.saved_outputs(&id,Some("7"),"custom",lyra_protocol::generation::GLB_MEDIA_TYPE).is_err());
        worker.join().unwrap();
    }

    #[test]
    fn queue_removal_is_targeted_and_never_uses_interrupt() {
        let queued = json!({"queue_running":[],"queue_pending":[[1,ID]]}).to_string();
        let empty = json!({"queue_running":[],"queue_pending":[]}).to_string();
        let (client, worker) = mock(vec![
            ("GET /queue ", queued),
            ("POST /queue ", String::new()),
            ("GET /queue ", empty),
            ("GET /history/", "{}".into()),
        ]);
        assert_eq!(client.cancel_pending(&PromptId::parse(ID).unwrap()).unwrap(), JobState::Unknown);
        worker.join().unwrap();
    }

    #[test]
    fn history_distinguishes_failure_interrupt_and_success() {
        assert_eq!(history_state(&json!({"status":{"status_str":"error"}})), JobState::Failed);
        assert_eq!(history_state(&json!({"status":{"status_str":"error","messages":[["execution_interrupted",{}]]}})), JobState::Cancelled);
        assert_eq!(history_state(&json!({"status":{"status_str":"success","completed":false}})), JobState::Unknown);
    }
}
