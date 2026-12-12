//! Local ComfyUI transport. The caller must own resource admission and
//! workflow approval before submitting a graph. No public RPC or arbitrary
//! URL, path, custom-node installation, or global cancellation surface.
use std::{fs::File,io::{Read,Seek,SeekFrom,Write},net::SocketAddr,time::Duration};
use serde_json::{Value, json};
use lyra_protocol::generation::Failure;

const MAX_JSON: usize = 8 * 1024 * 1024;
 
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

// Compare lexical native components only; never resolve a history path on disk.
// Windows Python can emit a plain drive path for a verbatim pinned root.
fn same_path_component(a: std::path::Component<'_>, b: std::path::Component<'_>) -> bool {
    #[cfg(windows)]
    if let (std::path::Component::Prefix(a), std::path::Component::Prefix(b)) = (a, b) {
        use std::path::Prefix;
        match (a.kind(), b.kind()) {
            (Prefix::Disk(a) | Prefix::VerbatimDisk(a), Prefix::Disk(b) | Prefix::VerbatimDisk(b)) => {
                return a.eq_ignore_ascii_case(&b);
            }
            _ => {}
        }
    }
    a == b
}

impl ImageOutput {
    fn parse_local_model_file(value: &str, root: &std::path::Path) -> Result<Self, String> {
        use std::path::{Component, Path};
        let invalid = || "Invalid ComfyUI model output path".to_owned();
        let path = Path::new(value);
        if !path.is_absolute() { return Err(invalid()); }
        let mut relative = path.components();
        for part in root.components() {
            if !relative.next().is_some_and(|candidate| same_path_component(candidate, part)) {
                return Err(invalid());
            }
        }
        let mut parts = Vec::new();
        for part in relative {
            let Component::Normal(value) = part else { return Err(invalid()); };
            let value = value.to_str().filter(|value| path_component(value)).ok_or_else(invalid)?;
            parts.push(value);
        }
        let filename = parts.pop().ok_or_else(invalid)?;
        let subfolder = parts.join("/");
        Self::parse(&json!({"type": "output", "filename": filename, "subfolder": subfolder}))
    }

    fn parse(value: &Value) -> Result<Self, String> {
        if value["type"] != "output" { return Err("Not a saved ComfyUI output".into()); }
        let filename = value["filename"].as_str().ok_or("Missing output filename")?;
        let subfolder = value["subfolder"].as_str().ok_or("Missing output subfolder")?;
        if !path_component(filename) || subfolder.len() > 1024
            || (!subfolder.is_empty() && !subfolder.split('/').all(path_component)) {
            return Err("Invalid ComfyUI output path".into());
        }
        if lyra_protocol::generation::filename_extension(filename).is_none(){
            return Err("Invalid saved output extension".into());
        }
        Ok(Self { filename: filename.to_owned(), subfolder: subfolder.to_owned() })
    }

    pub fn filename(&self) -> &str { &self.filename }

    /// Read only a history-declared file within the fresh, pinned job root.
    /// No path supplied directly by the remote Client is accepted here.
    pub(crate) fn stage_local(&self,root:&lyra_workspace::remote_fs::Root,media_type:&str,remaining:usize,staging:&std::path::Path,interrupted:impl FnMut()->bool)->Result<Image,String>{
        let max=remaining.min(lyra_protocol::generation::artifact_file_limit(media_type));
        let relative=std::path::Path::new(&self.subfolder).join(&self.filename);
        let (_,file)=root.open_read(&relative).map_err(|e|output_error(Failure::OutputStage,e))?;
        let size=file.metadata().map_err(|e|output_error(Failure::OutputStage,e))?.len();
        if size>max as u64{return Err(output_error(Failure::OutputLimit,format!("saved artifact {size} exceeds {max} bytes")))}
        let image=stage_artifact(file,media_type,max,staging,interrupted)?;
        if image.byte_size as u64!=size{return Err(output_error(Failure::OutputRead,"saved artifact length changed"))}
        root.check().map_err(|e|output_error(Failure::OutputStage,e))?;
        Ok(image)
    }
}

#[derive(Debug)]
pub struct Image {
    pub media_type: String,
    pub file:File,
    pub byte_size:usize,
    pub sha256:String,
}
/// Copy an HTTP body to an anonymous private temporary file. No output
/// filename from history is used as a local path. Bound both body length
/// and total job budget before writing an excess block.
fn output_error(reason:Failure,detail:impl std::fmt::Display)->String{
    eprintln!("Generation {:?}: {detail}",reason);
    reason.message().into()
}
fn stage_artifact(mut reader:impl Read,media_type:&str,max:usize,staging:&std::path::Path,mut interrupted:impl FnMut()->bool)->Result<Image,String>{
    if !lyra_protocol::generation::artifact_media_type(media_type){return Err(Failure::OutputContainer.message().into());}
    let mut file=tempfile::tempfile_in(staging).map_err(|e|output_error(Failure::OutputStage,e))?;
    let mut buffer=vec![0u8;lyra_protocol::client_link::GENERATION_CHUNK_BYTES];
    let mut digest=ring::digest::Context::new(&ring::digest::SHA256);
    let mut byte_size=0usize;
    loop{
        if interrupted(){return Err("Output retrieval interrupted".into());}
        // Read at most one byte past the remaining budget to detect overflow.
        let want=(max-byte_size).saturating_add(1).min(buffer.len());
        let n=reader.read(&mut buffer[..want]).map_err(|e|output_error(Failure::OutputRead,e))?;
        if n==0{break;}
        byte_size=byte_size.checked_add(n).filter(|n|*n<=max).ok_or_else(||output_error(Failure::OutputLimit,format!("stream exceeds {max} bytes")))?;
        file.write_all(&buffer[..n]).map_err(|e|output_error(Failure::OutputStage,e))?;
        digest.update(&buffer[..n]);
    }
    if interrupted(){return Err("Output retrieval interrupted".into());}
    if byte_size==0{return Err(output_error(Failure::OutputContainer,"empty artifact"));}
    file.flush().map_err(|e|output_error(Failure::OutputStage,e))?;
    file.seek(SeekFrom::Start(0)).map_err(|e|output_error(Failure::OutputStage,e))?;
    if media_type=="image/png"{
        let mut header=[0u8;8];
        if file.read_exact(&mut header).is_err()||&header!=b"\x89PNG\r\n\x1a\n"{return Err(output_error(Failure::OutputContainer,"invalid declared PNG"));}
    }else if media_type==lyra_protocol::generation::GLB_MEDIA_TYPE&&!lyra_protocol::generation::valid_glb_reader(&mut file,byte_size as u64){
        return Err(output_error(Failure::OutputContainer,format!("invalid declared GLB, {byte_size} bytes")));
    }
    file.seek(SeekFrom::Start(0)).map_err(|e|output_error(Failure::OutputStage,e))?;
    let sha256=digest.finish().as_ref().iter().map(|b|format!("{b:02x}")).collect::<Vec<_>>().join("");
    Ok(Image{media_type:media_type.into(),file,byte_size,sha256})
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

fn history_failure(entry:&Value)->Failure{
    let Some(messages)=entry["status"]["messages"].as_array()else{return Failure::Execution};
    let Some(error)=messages.iter().rev().find(|m|m[0]=="execution_error") else{return Failure::Execution};
    let exception=error[1]["exception_type"].as_str().unwrap_or("");
    // Match only the exception type. Exception messages may contain paths,
    // prompts, environment variables, or other local information.
    match exception.rsplit('.').next().unwrap_or(""){
        "OutOfMemoryError"|"MemoryError"=>Failure::OutOfMemory,
        "ModuleNotFoundError"|"ImportError"=>Failure::MissingDependency,
        "FileNotFoundError"=>Failure::MissingFile,
        "TypeError"|"ValueError"|"KeyError"|"IndexError"=>Failure::InvalidInput,
        _=>Failure::Execution,
    }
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

    /// A successful history receipt alone does not prove that the private
    /// process has drained all work. Never retain or reuse a non-idle queue.
    pub(crate) fn queue_idle(&self)->Result<bool,String>{
        let queue=self.get("/queue")?;
        Ok(queue["queue_running"].as_array().ok_or("Invalid running queue")?.is_empty()
            &&queue["queue_pending"].as_array().ok_or("Invalid pending queue")?.is_empty())
    }

    pub fn system_stats(&self) -> Result<Value, String> {
        let stats = self.get("/system_stats")?;
        if !stats["system"].is_object() || !stats["devices"].is_array() {
            return Err("Unexpected ComfyUI system response".into());
        }
        Ok(stats)
    }

    pub fn health(&self) -> Result<(), String> {
        self.system_stats().map(|_| ())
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
        self.state_diagnostic(id).map(|(state,_)|state)
    }
    pub(crate) fn state_diagnostic(&self,id:&PromptId)->Result<(JobState,Option<Failure>),String>{
        let queue = self.get("/queue")?;
        if queue_contains(&queue, "queue_running", id)? { return Ok((JobState::Running,None)); }
        if queue_contains(&queue, "queue_pending", id)? { return Ok((JobState::Queued,None)); }
        // Query history after queue to avoid a completion race.
        let history = self.history(id)?;
        let Some(entry)=history.get(id.as_str())else{return Ok((JobState::Unknown,None))};
        let state=history_state(entry);
        Ok((state,(state==JobState::Failed).then(||history_failure(entry))))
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

    pub(crate) fn saved_outputs(&self,id:&PromptId,node:Option<&str>,key:&str,extension:&str,local_root:Option<&lyra_workspace::remote_fs::Root>)->Result<Vec<ImageOutput>,String>{
        let history = self.history(id)?;
        let entry = history.get(id.as_str()).ok_or("ComfyUI job has no history")?;
        if history_state(entry) != JobState::Succeeded {
            return Err("ComfyUI job has not succeeded".into());
        }
        let outputs = entry["outputs"].as_object().ok_or("Missing ComfyUI outputs")?;
        let mut images = Vec::new();
        for (node_id,output) in outputs {
            if node.is_some_and(|id|id!=node_id.as_str()){continue;}
            // Auto-discovery is restricted to the declared output node and
            // exact extension. Interpret legacy GLB strings only at model_file
            // on a declared node, and only for a managed, pinned job directory.
            let lists=if key=="*"{
                if node.is_none(){return Err("Automatic output discovery requires an exact node".into())}
                output.as_object().ok_or("Invalid output node history")?.iter()
                    .filter_map(|(name,items)|items.as_array().map(|list|(name.as_str(),list))).collect::<Vec<_>>()
            }else if let Some(items)=output.get(key){
                vec![(key,items.as_array().ok_or("Invalid ComfyUI output list")?)]
            }else{vec![]};
            for (name,list) in lists{
                for item in list{
                    let output=if let Some(path)=item.as_str(){
                        let Some(root)=local_root.filter(|_|node.is_some()&&name=="model_file"&&extension=="glb")else{continue;};
                        ImageOutput::parse_local_model_file(path,root.path())?
                    }else{
                        if item["type"]!="output"{continue}
                        if key=="*"&&item["filename"].as_str().and_then(lyra_protocol::generation::filename_extension)!=Some(extension){continue}
                        ImageOutput::parse(item)?
                    };
                    if lyra_protocol::generation::filename_extension(&output.filename)!=Some(extension){return Err("Unexpected output extension".into())}
                    if images.contains(&output){continue}
                    if images.len()>=64{return Err("Too many ComfyUI outputs".into())}
                    images.push(output);
                }
            }
        }
        Ok(images)
    }

    /// The output handle comes from successful history, not arbitrary paths.
    /// Keep bytes staged; the Client's existing write policy owns project saves.
    pub fn download_artifact(&self, output: &ImageOutput,media_type:&str,remaining:usize,timeout:Duration,staging:&std::path::Path,interrupted:impl FnMut()->bool) -> Result<Image, String> {
        let max=remaining.min(lyra_protocol::generation::artifact_file_limit(media_type));
        if max==0{return Err(Failure::OutputLimit.message().into());}
        // Control requests use a short deadline. Large artifact bodies need
        // their own bounded request deadline, never a generation resubmit.
        let response = self.agent.get(&format!("{}/view", self.base))
            .timeout(timeout)
            .query("filename", &output.filename)
            .query("subfolder", &output.subfolder)
            .query("type", "output")
            .set("Accept-Encoding","identity")
            .call().map_err(|e|output_error(Failure::OutputHttp,http_error(e)))?;
        if response.status()!=200 { return Err(output_error(Failure::OutputHttp,response.status())); }
        let length=response.header("Content-Length").and_then(|s|s.parse::<u64>().ok());
        if let Some(n)=length.filter(|n|*n>max as u64){
            return Err(output_error(Failure::OutputLimit,format!("Content-Length {n} exceeds {max} bytes")));
        }
        let image=stage_artifact(response.into_reader(),media_type,max,staging,interrupted)?;
        if length.is_some_and(|n|n!=image.byte_size as u64){
            return Err(output_error(Failure::OutputRead,"response length mismatch"));
        }
        Ok(image)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn local_output_staging_respects_history_root_and_file_budget(){
        let dir=tempfile::tempdir().unwrap();
        let root=lyra_workspace::remote_fs::Root::capture(&dir.path().canonicalize().unwrap()).unwrap();
        std::fs::create_dir(dir.path().join("nested")).unwrap();
        let bytes=b"\x89PNG\r\n\x1a\nreference";
        std::fs::write(dir.path().join("nested/result.png"),bytes).unwrap();
        let out=ImageOutput::parse(&json!({"filename":"result.png","subfolder":"nested","type":"output"})).unwrap();
        let staging=tempfile::tempdir().unwrap();
        let mut staged=out.stage_local(&root,"image/png",1024,staging.path(),||false).unwrap();
        assert_eq!(out.stage_local(&root,"image/png",1024,&staging.path().join("missing"),||false).unwrap_err(),Failure::OutputStage.message());
        let mut actual=Vec::new();staged.file.read_to_end(&mut actual).unwrap();assert_eq!(actual,bytes);
        assert_eq!(out.stage_local(&root,"image/png",4,dir.path(),||false).unwrap_err(),Failure::OutputLimit.message());
        assert!(ImageOutput::parse(&json!({"filename":"result.png","subfolder":"../","type":"output"})).is_err());
        #[cfg(unix)]{
            let outside=tempfile::tempdir().unwrap();
            std::fs::write(outside.path().join("secret.png"),bytes).unwrap();
            std::os::unix::fs::symlink(outside.path().join("secret.png"),dir.path().join("link.png")).unwrap();
            let link=ImageOutput::parse(&json!({"filename":"link.png","subfolder":"","type":"output"})).unwrap();
            assert!(link.stage_local(&root,"image/png",1024,dir.path(),||false).is_err());
        }
    }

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
    fn staged_artifact_is_bounded_and_hashes_exact_binary_bytes(){
        let bytes=vec![42;lyra_protocol::client_link::GENERATION_CHUNK_BYTES+7];
        let mut artifact=stage_artifact(bytes.as_slice(),"application/x-motion",bytes.len(),&std::env::temp_dir(),||false).unwrap();
        assert_eq!(artifact.byte_size,bytes.len());
        let hash=ring::digest::digest(&ring::digest::SHA256,&bytes).as_ref().iter().map(|b|format!("{b:02x}")).collect::<Vec<_>>().join("");
        assert_eq!(artifact.sha256,hash);
        let mut actual=Vec::new();artifact.file.read_to_end(&mut actual).unwrap();assert_eq!(actual,bytes);
        assert_eq!(stage_artifact(bytes.as_slice(),"application/x-motion",bytes.len()-1,&std::env::temp_dir(),||false).unwrap_err(),Failure::OutputLimit.message());
        assert!(stage_artifact(&b""[..],"application/x-motion",10,&std::env::temp_dir(),||false).is_err());
        assert!(stage_artifact(&b"bad png"[..],"image/png",32,&std::env::temp_dir(),||false).is_err());
        assert_eq!(stage_artifact(&b"bad glb"[..],lyra_protocol::generation::GLB_MEDIA_TYPE,32,&std::env::temp_dir(),||false).unwrap_err(),Failure::OutputContainer.message());
        assert!(stage_artifact(&b"opaque"[..],"invalid",32,&std::env::temp_dir(),||false).is_err());
        let mut checks=0;
        assert!(stage_artifact(bytes.as_slice(),"application/x-motion",bytes.len(),&std::env::temp_dir(),||{checks+=1;checks>1}).is_err());
    }
    #[test]
    fn http_output_download_respects_remaining_batch_budget(){
        let (client,thread)=mock(vec![("GET /view?","123456789".into())]);
        let output=ImageOutput::parse(&json!({"filename":"x.motion","subfolder":"","type":"output"})).unwrap();
        assert_eq!(client.download_artifact(&output,"application/x-motion",8,Duration::from_secs(5),&std::env::temp_dir(),||false).unwrap_err(),Failure::OutputLimit.message());
        thread.join().unwrap();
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
        let outputs=client.saved_outputs(&id,Some("7"),"custom","png",None).unwrap();
        assert_eq!(outputs.len(),1);assert_eq!(outputs[0].filename(),"chosen.png");
        assert!(client.saved_outputs(&id,Some("7"),"custom","glb",None).is_err());
        worker.join().unwrap();
    }

    #[test]
    fn managed_model_file_receipt_accepts_only_the_declared_glb_inside_the_job_root() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let job = base.join("job");
        let nested = job.join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        let root = lyra_workspace::remote_fs::Root::capture(&job).unwrap();
        let path = nested.join("motion.glb");
        let chunk = br#"{"asset":{"version":"2.0"}} "#;
        let mut bytes = b"glTF".to_vec();
        bytes.extend(2u32.to_le_bytes());
        bytes.extend(((20 + chunk.len()) as u32).to_le_bytes());
        bytes.extend((chunk.len() as u32).to_le_bytes());
        bytes.extend(b"JSON");
        bytes.extend(chunk);
        std::fs::write(&path, &bytes).unwrap();

        let entry = |path: &std::path::Path| json!({(ID):{
            "status":{"status_str":"success","completed":true},
            "outputs":{
                "1":{"model_file":[base.join("outside.glb")]},
                "7":{"model_file":[path,path],"unrelated_text":[base.join("outside.glb")]}
            }
        }}).to_string();
        let valid = entry(&path);
        let (client, worker) = mock(vec![
            ("GET /history/", valid.clone()),
            ("GET /history/", valid.clone()),
            ("GET /history/", valid),
            ("GET /history/", entry(&base.join("job-other/motion.glb"))),
            ("GET /history/", entry(&job.join("../outside.glb"))),
            ("GET /history/", entry(std::path::Path::new("nested/motion.glb"))),
        ]);
        let id = PromptId::parse(ID).unwrap();
        let explicit = client.saved_outputs(&id, Some("7"), "model_file", "glb", Some(&root)).unwrap();
        assert_eq!(explicit.len(), 1);
        assert_eq!(explicit[0].filename(), "motion.glb");
        let discovered = client.saved_outputs(&id, Some("7"), "*", "glb", Some(&root)).unwrap();
        assert_eq!(discovered, explicit);
        let mut artifact = explicit[0].stage_local(&root, lyra_protocol::generation::GLB_MEDIA_TYPE, 1024, dir.path(), || false).unwrap();
        let mut actual = Vec::new();
        artifact.file.read_to_end(&mut actual).unwrap();
        assert_eq!(actual, bytes);
        assert_eq!(
            explicit[0].stage_local(&root, lyra_protocol::generation::GLB_MEDIA_TYPE, 4, dir.path(), || false).unwrap_err(),
            Failure::OutputLimit.message()
        );
        assert!(client.saved_outputs(&id, Some("7"), "model_file", "glb", None).unwrap().is_empty());
        for _ in 0..3 {
            assert!(client.saved_outputs(&id, Some("7"), "*", "glb", Some(&root)).is_err());
        }
        worker.join().unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn managed_model_file_accepts_plain_and_verbatim_drive_paths_but_not_other_drives() {
        use std::path::Path;
        let root = Path::new(r"\\?\D:\Lyra\output\job");
        for value in [r"D:\Lyra\output\job\motion.glb", r"\\?\D:\Lyra\output\job\motion.glb"] {
            assert_eq!(ImageOutput::parse_local_model_file(value, root).unwrap().filename(), "motion.glb");
        }
        for value in [r"E:\Lyra\output\job\motion.glb", r"D:Lyra\output\job\motion.glb", r"D:\Lyra\output\job\sub\..\motion.glb"] {
            assert!(ImageOutput::parse_local_model_file(value, root).is_err());
        }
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
    fn history_diagnostic_uses_exception_type_not_private_message(){
        for (ty,expected) in [("torch.OutOfMemoryError",Failure::OutOfMemory),
            ("builtins.ModuleNotFoundError",Failure::MissingDependency),("FileNotFoundError",Failure::MissingFile),
            ("ValueError",Failure::InvalidInput),("RuntimeError",Failure::Execution)]{
            let entry=json!({"status":{"status_str":"error","messages":[["execution_error",{"exception_type":ty,"exception_message":"private/token","traceback":["secret"]}]]}});
            assert_eq!(history_failure(&entry),expected);
            assert!(!history_failure(&entry).message().contains("private"));
        }
    }
    #[test]
    fn history_distinguishes_failure_interrupt_and_success() {
        assert_eq!(history_state(&json!({"status":{"status_str":"error"}})), JobState::Failed);
        assert_eq!(history_state(&json!({"status":{"status_str":"error","messages":[["execution_interrupted",{}]]}})), JobState::Cancelled);
        assert_eq!(history_state(&json!({"status":{"status_str":"success","completed":false}})), JobState::Unknown);
    }
}
