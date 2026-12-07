//! Bounded Client-to-Compute RPC over an authenticated, encrypted byte stream.
//! This layer does not establish trust or open sockets. The transport adapter
//! must finish pairing/authentication before starting a Link. A Link is one
//! connection epoch: never transfer outstanding calls to a replacement stream.
use std::{collections::BTreeMap, io, sync::{Arc, Mutex}, time::{Duration, Instant}};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::{mpsc, oneshot, watch},
};

const VERSION: u16 = 3;
pub const MAX_MIRROR_BYTES:usize=512*1024;
static NEXT_LOCAL_EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
// Existing Node frames are bounded to 32 MiB. Allow room for the link envelope.
const MAX_FRAME: usize = 32 * 1024 * 1024 + 64 * 1024;
const MAX_CALLS: usize = 4;
// Leave one client-side slot for manifest synchronization, even when
// local HTTP callers occupy all of their available capacity.
const MAX_CLIENT_CALLS: usize = MAX_CALLS - 1;
const MAX_STATUS_FRAME: usize = 128 * 1024;
const STATUS_MAX_AGE: Duration = Duration::from_secs(20);
const FRAME_TIMEOUT: Duration = Duration::from_secs(30);
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);
const IDLE_TIMEOUT: Duration = Duration::from_secs(90);

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}
fn disconnected() -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionAborted,
        "Lyra link lost; outcome may be unknown, inspect state before retrying")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role { Client, Compute }

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Mcp { message: Value },
    // Initial or additive epoch inference grants. Never names or paths.
    InferenceGrants { project_ids: Vec<String> },
    // Fixed provider lifecycle operations, not a command or path surface.
    EngineControl { engine: Engine, action: EngineAction },
    // Client-owned agent completion; shares text stream admission and cleanup.
    ThinkingOptions { project_id:String, model:String },
    InferencePlan { project_id:String, model:String, work:bool,
        #[serde(default,skip_serializing_if="Option::is_none")] thinking:Option<String> },
    InferenceStart { stream_id:String, project_id:String, model:String, context_tokens:u32, work:bool, body:Value,
        #[serde(default,skip_serializing_if="Option::is_none")] thinking:Option<String> },
    GenerationCapabilities { project_id:String },
    GenerationValidate { project_id:String, graph:Value },
    GenerationStart { project_id:String, chat_id:String, job_id:String, submission:GenerationSubmission },
    GenerationStartWithReferences { project_id:String, chat_id:String, job_id:String, submission:GenerationSubmission, references:Vec<GenerationReference> },
    GenerationUploadBegin { project_id:String, chat_id:String, job_id:String, submission:GenerationSubmission, references:Vec<ReferenceManifest> },
    GenerationUploadChunk { project_id:String, chat_id:String, job_id:String, index:u32, offset:u64, data:String },
    GenerationUploadCommit { project_id:String, chat_id:String, job_id:String },
    GenerationUploadAbort { project_id:String, chat_id:String, job_id:String },
    GenerationStatus { project_id:String, chat_id:String, job_id:String },
    GenerationCancel { project_id:String, chat_id:String, job_id:String },
    GenerationRead { project_id:String, chat_id:String, job_id:String, artifact:u32, offset:u64 },
    GenerationRelease { project_id:String, chat_id:String, job_id:String },
    TextPoll { stream_id:String },
    TextStop { stream_id:String },
}

/// Chunk size is in raw bytes, before base64 encoding on the JSON link.
pub const GENERATION_CHUNK_BYTES:usize=256*1024;

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag="kind",rename_all="snake_case",deny_unknown_fields)]
pub enum GenerationSubmission {
    Registered { operation_id:String, revision:String, values:serde_json::Map<String,Value> },
    Client { graph:Value, revision:String },
}
/// First reference transport: bounded inline PNGs in an authenticated Start
/// frame. IDs are content digests; never names or paths.
pub const GENERATION_REFERENCE_MAX_BYTES:usize=8*1024*1024;
pub const GENERATION_REFERENCE_MAX_COUNT:usize=4;
/// Separate chunk-upload safety ceilings, independent of JSON frame size.
pub const GENERATION_UPLOAD_MAX_COUNT:usize=64;
pub const GENERATION_UPLOAD_MAX_FILE:usize=crate::generation::ARTIFACT_MAX_FILE;
pub const GENERATION_UPLOAD_MAX_BYTES:usize=crate::generation::ARTIFACT_MAX_BATCH;
#[derive(Clone,Debug,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReferenceManifest{pub id:String,pub format:ReferenceFormat,pub byte_size:usize}
pub fn valid_reference_upload(items:&[ReferenceManifest])->bool{
    !items.is_empty()&&items.len()<=GENERATION_UPLOAD_MAX_COUNT
        &&items.iter().map(|r|&r.id).collect::<std::collections::BTreeSet<_>>().len()==items.len()
        &&items.iter().all(|r|r.id.len()==64&&r.id.bytes().all(|b|b.is_ascii_digit()||(b'a'..=b'f').contains(&b))&&r.format.valid()&&crate::generation::artifact_size_valid(&r.format.media_type,r.byte_size))
        &&items.iter().map(|r|r.byte_size).try_fold(0usize,usize::checked_add).is_some_and(|n|n<=GENERATION_UPLOAD_MAX_BYTES)
}
#[cfg(test)]
#[test]
fn chunk_upload_manifest_is_not_limited_by_legacy_inline_size(){
    let format=ReferenceFormat{media_type:"application/x-motion".into(),extension:"motion".into()};
    let make=|i:usize,size:usize|ReferenceManifest{id:format!("{i:064x}"),format:format.clone(),byte_size:size};
    let mut items=(0..2).map(|i|make(i,GENERATION_UPLOAD_MAX_FILE)).collect::<Vec<_>>();
    assert!(valid_reference_upload(&items));
    items.push(make(8,1));assert!(!valid_reference_upload(&items));
    assert!(!valid_reference_upload(&[make(0,GENERATION_UPLOAD_MAX_FILE+1)]));
    assert!(!valid_reference_upload(&[make(0,1),make(0,1)]));
    assert!(valid_reference_chunk("AAAA"));assert!(!valid_reference_chunk("AAAA\n"));assert!(!valid_reference_chunk(&"A".repeat(GENERATION_CHUNK_BYTES.div_ceil(3)*4+4)));
}
pub fn valid_reference_chunk(data:&str)->bool{
    !data.is_empty()&&data.len()%4==0&&data.len()<=GENERATION_CHUNK_BYTES.div_ceil(3)*4
        &&data.bytes().all(|b|b.is_ascii_alphanumeric()||matches!(b,b'+'|b'/'|b'='))
}
#[derive(Clone,Debug,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GenerationReference{
    pub id:String,pub data:String,
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub format:Option<ReferenceFormat>,
}
#[derive(Clone,Debug,PartialEq,Eq,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReferenceFormat{pub media_type:String,pub extension:String}
impl ReferenceFormat{
    pub fn png()->Self{Self{media_type:"image/png".into(),extension:"png".into()}}
    pub fn valid(&self)->bool{crate::generation::artifact_format(&self.media_type,&self.extension)}
}
impl GenerationReference{
    pub fn effective_format(&self)->ReferenceFormat{self.format.clone().unwrap_or_else(ReferenceFormat::png)}
}
pub fn valid_generation_references(items:&[GenerationReference])->bool{
    !items.is_empty()&&items.len()<=GENERATION_REFERENCE_MAX_COUNT
        &&items.iter().map(|r|&r.id).collect::<std::collections::BTreeSet<_>>().len()==items.len()
        &&items.iter().all(|r|r.effective_format().valid()&&r.id.len()==64&&r.id.bytes().all(|b|b.is_ascii_digit()||(b'a'..=b'f').contains(&b))
            &&!r.data.is_empty()&&r.data.len()%4==0&&r.data.bytes().all(|b|b.is_ascii_alphanumeric()||matches!(b,b'+'|b'/'|b'=')))
        &&items.iter().map(|r|r.data.len()).try_fold(0usize,usize::checked_add)
            .is_some_and(|n|n<=4*((GENERATION_REFERENCE_MAX_BYTES+2)/3)+12)
}
pub const INSTALLED_GRAPH_POLICY:&str="installed_nodes_v1";
#[derive(Clone,Debug,Serialize,Deserialize)]
#[serde(untagged)]
pub enum GraphAssetSource{
    Generated(GeneratedGraphAsset),
    ProjectFile(ProjectGraphAsset),
}
#[derive(Clone,Debug,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GeneratedGraphAsset{pub chat_id:String,pub job_id:String,pub format:ReferenceFormat}
#[derive(Clone,Debug,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectGraphAsset{pub root_id:String,pub path:String,pub format:ReferenceFormat}
impl GraphAssetSource{
    pub fn format(&self)->&ReferenceFormat{match self{Self::Generated(s)=>&s.format,Self::ProjectFile(s)=>&s.format}}
    fn valid(&self)->bool{
        self.format().valid()&&match self{
            Self::Generated(s)=>text_id(&s.chat_id)&&text_id(&s.job_id),
            Self::ProjectFile(s)=>valid_project_graph_file(s),
        }
    }
}
pub fn valid_project_graph_file(source:&ProjectGraphAsset)->bool{
    source.format.valid()&&(source.root_id=="primary"||text_id(&source.root_id))&&
        !source.path.is_empty()&&source.path.len()<=1024&&
        source.path.split('/').all(|part|!part.is_empty()&&!part.starts_with('.')&&!part.ends_with(['.',' '])&&
            !part.chars().any(|c|c.is_control()||matches!(c,'\\'|':'|'<'|'>'|'"'|'|'|'?'|'*')))&&
        source.path.rsplit_once('.').is_some_and(|(_,ext)|ext.eq_ignore_ascii_case(&source.format.extension))
}
pub fn installed_graph(graph:&Value)->bool{graph["policy"]==INSTALLED_GRAPH_POLICY}
pub fn graph_asset_sources(graph:&Value)->Result<BTreeMap<String,GraphAssetSource>,String>{
    if !installed_graph(graph){return Ok(BTreeMap::new())}
    let sources:BTreeMap<String,GraphAssetSource>=match graph.get("assets"){
        Some(value)=>serde_json::from_value(value.clone()).map_err(|_|"Invalid graph asset sources")?,
        None=>BTreeMap::new(),
    };
    if sources.len()>GENERATION_UPLOAD_MAX_COUNT||sources.iter().any(|(id,source)|
        id.len()!=64||!id.bytes().all(|b|b.is_ascii_digit()||(b'a'..=b'f').contains(&b))||
        !source.valid()){
        return Err("Invalid graph asset source identity or format".into())
    }
    Ok(sources)
}
/// Normalization is an explicit, revision-bound declaration over already
/// verified source assets. Neither executable names nor arguments are accepted.
pub fn graph_asset_normalizations(graph:&Value)->Result<BTreeMap<String,String>,String>{
    let sources=graph_asset_sources(graph)?;
    let normalizations:BTreeMap<String,String>=match graph.get("normalizations"){
        Some(value)=>serde_json::from_value(value.clone()).map_err(|_|"Invalid asset normalizations")?,
        None=>BTreeMap::new(),
    };
    if normalizations.len()>sources.len()||normalizations.iter().any(|(id,target)|sources.get(id).is_none_or(|source|
        !crate::generation::normalization_allowed(&source.format().media_type,target))){
        return Err("Invalid asset normalization target or source".into())
    }
    Ok(normalizations)
}
pub fn normalized_reference_name(id:&str,format:&ReferenceFormat,target:Option<&str>)->Result<String,String>{
    if let Some(target)=target{
        let ext=crate::generation::normalization_extension(target).ok_or("Unsupported normalization target")?;
        if format.media_type!=target||format.extension!=ext{return Ok(format!("{id}.normalized.{ext}"))}
    }
    Ok(format!("{id}.{}",format.extension))
}
#[cfg(test)]
#[test]
fn graph_asset_sources_support_project_files_and_preserve_generated_sources(){
    let id="a".repeat(64);
    let mut graph=serde_json::json!({"policy":INSTALLED_GRAPH_POLICY,"assets":{
        (id.clone()):{"root_id":"primary","path":"assets/reference.png","format":{"media_type":"image/png","extension":"png"}},
        ("b".repeat(64)):{"chat_id":"c".repeat(32),"job_id":"d".repeat(32),"format":{"media_type":"model/gltf-binary","extension":"glb"}}
    }});
    let sources=graph_asset_sources(&graph).unwrap();
    assert!(matches!(sources.get(&id),Some(GraphAssetSource::ProjectFile(_))));
    assert!(matches!(sources.get(&"b".repeat(64)),Some(GraphAssetSource::Generated(_))));
    for path in ["../secret.png","/absolute.png",".git/secret.png","assets/reference.jpg"]{
        graph["assets"][&id]["path"]=serde_json::json!(path);
        assert!(graph_asset_sources(&graph).is_err());
    }
}
impl GenerationSubmission {
    pub fn accepts_references(&self)->bool{
        matches!(self,Self::Registered{..})||matches!(self,Self::Client{graph,..} if installed_graph(graph))
    }
    pub fn valid(&self)->bool {
        fn digest(s:&str)->bool{s.len()==64&&s.bytes().all(|b|b.is_ascii_digit()||(b'a'..=b'f').contains(&b))}
        match self {
            Self::Registered{operation_id,revision,values} => !operation_id.is_empty()&&operation_id.len()<=128
                &&operation_id.bytes().all(|b|b.is_ascii_alphanumeric()||matches!(b,b'_'|b'-'|b'.'))
                &&digest(revision)&&serde_json::to_vec(values).is_ok_and(|v|v.len()<=crate::generation::MAX_INPUT_BYTES),
            Self::Client{graph,revision}=>digest(revision)&&graph.is_object()
                &&serde_json::to_vec(graph).is_ok_and(|v|v.len()<=256*1024),
        }
    }
}

fn text_id(s:&str)->bool{s.len()==32&&s.bytes().all(|b|b.is_ascii_digit()||(b'a'..=b'f').contains(&b))}

/// The host still checks this semantic mode against the exact model's capabilities.
pub fn valid_thinking_mode(mode:&str)->bool{
    mode!="auto"&&!mode.is_empty()&&mode.len()<=32&&mode.bytes().all(|b|b.is_ascii_lowercase()||b.is_ascii_digit()||matches!(b,b'_'|b'-'))
}

pub fn valid_inference_grants(ids:&[String])->bool{
    ids.len()<=64&&ids.iter().all(|id|text_id(id))
        &&ids.iter().collect::<std::collections::BTreeSet<_>>().len()==ids.len()
}

/// Accept only inline image data. Remote URLs, uploaded file references and
/// arbitrary media types must not turn a model call into a provider fetch.
pub fn valid_inline_image(url:&str)->bool{
    ["data:image/png;base64,","data:image/jpeg;base64,","data:image/webp;base64,","data:image/gif;base64,"]
        .iter().any(|prefix|url.strip_prefix(prefix).is_some_and(|data|!data.is_empty()&&data.bytes().all(|b|b.is_ascii_alphanumeric()||matches!(b,b'+'|b'/'|b'='))))
}

/// Shared nested Chat Completions validation for every protected Pi target.
/// This deliberately does not validate engine-owned top-level options.
pub fn validate_completion_content(body:&Value)->Result<(),String>{
    // The local model may propose function calls for Pi, but must never
    // request engine-hosted web/search/shell tools or a provider connector.
    if let Some(tools) = body.get("tools") {
        let tools = tools.as_array().ok_or("Expected function tool definitions")?;
        if tools.len()>64 || tools.iter().any(|tool| tool["type"] != "function"
            || tool.as_object().is_none_or(|fields| fields.keys().any(|key| !["type", "function"].contains(&key.as_str())))
            || !tool["function"]["name"].is_string()) {
            return Err("Only client-side function tools are permitted in inference".into());
        }
    }
    if let Some(choice) = body.get("tool_choice") {
        let valid = matches!(choice.as_str(), Some("auto" | "none" | "required"))
            || (choice["type"] == "function" && choice["function"]["name"].is_string()
                && choice.as_object().is_some_and(|fields| fields.keys().all(|key| ["type", "function"].contains(&key.as_str()))));
        if !valid { return Err("Unsupported inference tool choice".into()); }
    }
    let messages = body["messages"].as_array().ok_or("Expected chat messages")?;
    if messages.is_empty() || messages.len()>1024 {return Err("Expected bounded chat messages".into());}
    // Remote media URLs can induce a server-side network fetch. Permit only
    // text and inline base64 images in chat content.
    for message in messages {
        let message = message.as_object().ok_or("Invalid chat message")?;
        if message.keys().any(|key| !["role","content","name","tool_call_id","tool_calls","function_call",
            "reasoning_content","reasoning","reasoning_details","reasoning_opaque","refusal"].contains(&key.as_str()))
            || !message.get("role").and_then(Value::as_str).is_some_and(|role|
                matches!(role, "system" | "developer" | "user" | "assistant" | "tool" | "function"))
        {
            return Err("Unsupported chat message fields or role".into());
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
                                valid_inline_image(url)) => {}
                            _ => return Err("Only text and inline images are permitted in inference".into()),
                        }
                    }
                }
                _ => return Err("Unsupported chat content".into()),
            }
        }
    }
    Ok(())
}

/// Bounded completion payload, not a provider URL or execution request.
pub fn valid_inference_request(stream:&str,project:&str,model:&str,body:&Value)->bool{
    text_id(stream)&&text_id(project)&&!model.trim().is_empty()&&model.len()<=512
        &&!model.chars().any(char::is_control)
        &&body.as_object().is_some_and(|fields|fields.keys().all(|key|
            matches!(key.as_str(),"messages"|"tools"|"tool_choice"|"parallel_tool_calls"|"stream_options"|"temperature"|"top_p"|"stop")))
        &&validate_completion_content(body).is_ok()
        &&serde_json::to_vec(body).is_ok_and(|bytes|bytes.len()<=8*1024*1024)
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Engine { Ollama, RustingStrata }

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineAction { Start, Stop }

pub fn valid_device_name(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 256 && !name.chars().any(char::is_control)
}

impl Request {
    fn allowed_from(&self, role: Role) -> bool {
        match (role, self) {
            (Role::Client, Self::Mcp { message }) => message["jsonrpc"]=="2.0"&&message["method"]=="tools/call"&&message["params"]["name"]=="inspect",
            (Role::Client, Self::InferenceGrants { project_ids }) => valid_inference_grants(project_ids),
            (Role::Client, Self::EngineControl { .. }) => true,
            (Role::Client, Self::ThinkingOptions{project_id,model})=>text_id(project_id)&&!model.trim().is_empty()&&model.len()<=512&&!model.chars().any(char::is_control),
            (Role::Client, Self::InferencePlan{project_id,model,thinking,..})=>text_id(project_id)&&!model.trim().is_empty()&&model.len()<=512&&!model.chars().any(char::is_control)&&thinking.as_deref().is_none_or(valid_thinking_mode),
            (Role::Client, Self::InferenceStart{stream_id,project_id,model,context_tokens,body,thinking,..})=>(256..=1<<20).contains(context_tokens)&&valid_inference_request(stream_id,project_id,model,body)&&thinking.as_deref().is_none_or(valid_thinking_mode),
            (Role::Client, Self::GenerationCapabilities{project_id})=>text_id(project_id),
            (Role::Client, Self::GenerationValidate{project_id,graph})=>text_id(project_id)&&graph.is_object()
                &&serde_json::to_vec(graph).is_ok_and(|bytes|bytes.len()<=256*1024),
            (Role::Client, Self::GenerationStart{project_id,chat_id,job_id,submission})=>
                text_id(project_id)&&text_id(chat_id)&&text_id(job_id)&&submission.valid(),
            (Role::Client, Self::GenerationStartWithReferences{project_id,chat_id,job_id,submission,references})=>
                text_id(project_id)&&text_id(chat_id)&&text_id(job_id)&&submission.valid()
                    &&submission.accepts_references()&&valid_generation_references(references),
            (Role::Client, Self::GenerationUploadBegin{project_id,chat_id,job_id,submission,references})=>
                text_id(project_id)&&text_id(chat_id)&&text_id(job_id)&&submission.valid()
                    &&submission.accepts_references()&&valid_reference_upload(references),
            (Role::Client, Self::GenerationUploadChunk{project_id,chat_id,job_id,index,offset,data})=>
                text_id(project_id)&&text_id(chat_id)&&text_id(job_id)&&(*index as usize)<GENERATION_UPLOAD_MAX_COUNT
                    &&*offset<GENERATION_UPLOAD_MAX_FILE as u64&&*offset%(GENERATION_CHUNK_BYTES as u64)==0&&valid_reference_chunk(data),
            (Role::Client, Self::GenerationUploadCommit{project_id,chat_id,job_id}
                |Self::GenerationUploadAbort{project_id,chat_id,job_id}
                |Self::GenerationStatus{project_id,chat_id,job_id}
                |Self::GenerationCancel{project_id,chat_id,job_id}
                |Self::GenerationRelease{project_id,chat_id,job_id})=>text_id(project_id)&&text_id(chat_id)&&text_id(job_id),
            (Role::Client, Self::GenerationRead{project_id,chat_id,job_id,artifact,offset})=>
                text_id(project_id)&&text_id(chat_id)&&text_id(job_id)&&*artifact<64
                    &&*offset<crate::generation::ARTIFACT_MAX_FILE as u64&&*offset%(GENERATION_CHUNK_BYTES as u64)==0,
            (Role::Client, Self::TextPoll{stream_id}|Self::TextStop{stream_id})=>text_id(stream_id),
            _ => false,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "status", content = "value", rename_all = "snake_case")]
pub enum Outcome {
    Ok(Value),
    Error(String),
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Message {
    Heartbeat,
    // Optional one-way display metadata; negotiated in the manifest reply.
    DeviceName { name: String },
    ComputeStatus { snapshot: Value },
    ClientMirror { snapshot: Value },
    Request { id: u64, request: Request },
    Reply { id: u64, outcome: Outcome },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    version: u16,
    message: Message,
}

fn encode(message: Message) -> io::Result<Vec<u8>> {
    let bytes = serde_json::to_vec(&Envelope { version: VERSION, message })?;
    if bytes.len() > MAX_FRAME {
        return Err(invalid("Oversized Lyra link frame"));
    }
    Ok(bytes)
}

async fn read_frame(reader: &mut (impl AsyncRead + Unpin)) -> io::Result<Envelope> {
    // Both endpoints send heartbeats even when no application calls are
    // pending. A silent/half-open connection must not keep an epoch alive.
    let first = tokio::time::timeout(IDLE_TIMEOUT, reader.read_u8()).await
        .map_err(|_| {
            crate::client_connection::connection_log("transport: heartbeat receive deadline expired");
            io::Error::new(io::ErrorKind::TimedOut, "Lyra link heartbeat lost")
        })??;
    tokio::time::timeout(FRAME_TIMEOUT, async {
        let mut header = [first, 0, 0, 0];
        reader.read_exact(&mut header[1..]).await?;
        let len = u32::from_be_bytes(header) as usize;
        if len == 0 || len > MAX_FRAME { return Err(invalid("Invalid Lyra link frame size")); }
        let mut bytes = vec![0; len];
        reader.read_exact(&mut bytes).await?;
        let envelope: Envelope = serde_json::from_slice(&bytes)?;
        if envelope.version != VERSION { return Err(invalid("Unsupported Lyra link protocol")); }
        Ok(envelope)
    }).await.map_err(|_| {
        crate::client_connection::connection_log("transport: frame receive deadline expired");
        invalid("Incomplete Lyra link frame timed out")
    })?
}

struct PendingCall {
    manifest: bool,
    sender: oneshot::Sender<Outcome>,
}

struct State {
    closed: bool,
    next_id: u64,
    pending: BTreeMap<u64, PendingCall>,
    incoming: usize,
}

struct Shared {
    role: Role,
    local_epoch: u64,
    state: Mutex<State>,
    closed: watch::Sender<bool>,
    requests: mpsc::Sender<Vec<u8>>,
    replies: mpsc::Sender<Vec<u8>>,
    status_out: watch::Sender<Option<Vec<u8>>>,
    status_in: watch::Sender<Option<(Instant, Value)>>,
    device_name: watch::Sender<Option<String>>,
    mirror_out: watch::Sender<Option<Vec<u8>>>,
    mirror_in: watch::Sender<Option<(Instant, Value)>>,
}

impl Shared {
    fn close(&self) { self.close_with_reason("local close"); }

    fn close_with_reason(&self, reason: &str) {
        let mut state = self.state.lock().expect("link state");
        if !state.closed {
            state.closed = true;
            crate::client_connection::connection_log(&format!("{:?}: link closed: {reason}", self.role));
            state.pending.clear();
            self.status_in.send_replace(None);
            self.mirror_in.send_replace(None);
            self.closed.send_replace(true);
        }
    }
}

// Cancellation after submission cannot prove whether the peer applied a
// mutation. Close the epoch, not just its waiter; no implicit retry.
struct UncertainCall(Option<Arc<Shared>>);
impl Drop for UncertainCall {
    fn drop(&mut self) {
        if let Some(shared) = self.0.take() { shared.close_with_reason("submitted RPC cancelled or timed out"); }
    }
}

#[derive(Clone)]
pub struct Handle(Arc<Shared>);

impl Handle {
    pub fn closed(&self) -> watch::Receiver<bool> { self.0.closed.subscribe() }

    pub fn local_epoch(&self) -> u64 { self.0.local_epoch }

    pub fn close(&self) { self.0.close(); }

    /// Display metadata is one-way and consumes no RPC capacity or timeout.
    /// Call only after the remote manifest advertises support.
    pub fn publish_device_name(&self, name: String) -> io::Result<()> {
        if self.0.role != Role::Client || !valid_device_name(&name) {
            return Err(invalid("Invalid client device name"));
        }
        let frame = encode(Message::DeviceName { name })?;
        let state = self.0.state.lock().expect("link state");
        if state.closed { return Err(disconnected()); }
        self.0.status_out.send_replace(Some(frame));
        Ok(())
    }

    pub fn device_name(&self) -> watch::Receiver<Option<String>> {
        self.0.device_name.subscribe()
    }

    /// One-way, coalesced, best-effort status publication. Never consumes an
    /// RPC slot or waits for an acknowledgement. Only compute may publish.
    pub fn publish_status(&self, snapshot: Value) -> io::Result<()> {
        if self.0.role != Role::Compute || !snapshot.is_object() {
            return Err(invalid("Invalid compute status direction or shape"));
        }
        let frame = encode(Message::ComputeStatus { snapshot })?;
        if frame.len() > MAX_STATUS_FRAME { return Err(invalid("Compute status too large")); }
        let state = self.0.state.lock().expect("link state");
        if state.closed { return Err(disconnected()); }
        self.0.status_out.send_replace(Some(frame));
        Ok(())
    }

    /// The timestamp is local monotonic receipt time, not the peer's clock.
    /// Old snapshots and disconnected epochs are never represented as live.
    pub fn compute_status(&self) -> Option<Value> {
        if self.0.role != Role::Client { return None; }
        let state = self.0.state.lock().expect("link state");
        if state.closed { return None; }
        self.0.status_in.borrow().as_ref()
            .filter(|(at, _)| at.elapsed() <= STATUS_MAX_AGE)
            .map(|(_, snapshot)| snapshot.clone())
    }

    /// One-way coalesced display data; never a reverse operation or receipt.
    pub fn publish_client_mirror(&self,snapshot:Value)->io::Result<()>{
        if self.0.role!=Role::Client||!snapshot.is_object(){return Err(invalid("Invalid Client mirror"))}
        let frame=encode(Message::ClientMirror{snapshot})?;
        if frame.len()>MAX_MIRROR_BYTES{return Err(invalid("Client mirror too large"))}
        let state=self.0.state.lock().expect("link state");
        if state.closed{return Err(disconnected())}
        self.0.mirror_out.send_replace(Some(frame));Ok(())
    }
    pub fn client_mirror(&self)->Option<Value>{
        if self.0.role!=Role::Compute{return None}
        let state=self.0.state.lock().expect("link state");
        if state.closed{return None}
        self.0.mirror_in.borrow().as_ref().filter(|(at,_)|at.elapsed()<=STATUS_MAX_AGE).map(|(_,value)|value.clone())
    }

    pub async fn call(&self, request: Request, timeout: Duration) -> io::Result<Outcome> {
        let shared = &self.0;
        if !request.allowed_from(shared.role) { return Err(invalid("Operation not allowed for this link role")); }
        let receiver = {
            let mut state = shared.state.lock().expect("link state");
            if state.closed { return Err(disconnected()); }
            let manifest = matches!(&request, Request::InferenceGrants { .. });
            let has_manifest = state.pending.values().any(|call| call.manifest);
            let ordinary = state.pending.values().filter(|call| !call.manifest).count();
            if state.pending.len() >= MAX_CALLS || (shared.role == Role::Client &&
                if manifest { has_manifest } else { ordinary >= MAX_CLIENT_CALLS }) {
                return Err(io::Error::new(io::ErrorKind::WouldBlock, "Lyra link request capacity reached"));
            }
            let id = state.next_id;
            let next_id = id.checked_add(1).ok_or_else(|| invalid("Lyra link request ID exhausted"))?;
            let frame = encode(Message::Request { id, request })?;
            let (sender, receiver) = oneshot::channel();
            // Enqueue and allocate IDs under the same lock, preserving their
            // order even when multiple local MCP requests start concurrently.
            state.pending.insert(id, PendingCall { manifest, sender });
            if shared.requests.try_send(frame).is_err() {
                state.pending.remove(&id);
                return Err(io::Error::new(io::ErrorKind::WouldBlock, "Lyra link request not submitted"));
            }
            state.next_id = next_id;
            receiver
        };
        let mut guard = UncertainCall(Some(shared.clone()));
        let outcome = tokio::time::timeout(timeout, receiver).await
            .map_err(|_| {
                shared.close_with_reason("RPC response timeout");
                io::Error::new(io::ErrorKind::TimedOut,
                    "Lyra link request timed out; inspect actual state before retrying")
            })?
            .map_err(|_| disconnected())?;
        guard.0 = None;
        Ok(outcome)
    }
}

/// Each admitted request must be answered exactly once or the epoch closes.
/// The request handler must enforce the existing Compute/Node permissions;
/// role validation is a transport boundary, not workspace authorization.
pub struct Incoming {
    pub request: Request,
    reply: Reply,
}

impl Incoming {
    pub fn into_parts(self) -> (Request, Reply) { (self.request, self.reply) }
}

pub struct Reply {
    id: u64,
    shared: Option<Arc<Shared>>,
}

impl Reply {
    pub fn send(mut self, outcome: Outcome) -> io::Result<()> {
        let shared = self.shared.take().expect("reply already consumed");
        let result = (|| {
            let frame = encode(Message::Reply { id: self.id, outcome })?;
            let mut state = shared.state.lock().expect("link state");
            if state.closed { return Err(disconnected()); }
            shared.replies.try_send(frame).map_err(|_| invalid("Lyra link reply queue overflow"))?;
            state.incoming -= 1;
            Ok(())
        })();
        if result.is_err() { shared.close(); }
        result
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        if let Some(shared) = self.shared.take() { shared.close_with_reason("incoming RPC dropped without reply"); }
    }
}

/// Owner of the connection. Handlers should observe closed() and discard
/// logical workspace sessions on closure. Dropping Link always closes it.
pub struct Link {
    handle: Handle,
    incoming: mpsc::Receiver<Incoming>,
}

impl Link {
    pub fn start<S>(role: Role, stream: S) -> Self
    where S: AsyncRead + AsyncWrite + Unpin + Send + 'static {
        let (reader, writer) = tokio::io::split(stream);
        let (request_tx, request_rx) = mpsc::channel(MAX_CALLS);
        let (reply_tx, reply_rx) = mpsc::channel(MAX_CALLS);
        let (incoming_tx, incoming) = mpsc::channel(MAX_CALLS);
        let (closed, mut closed_rx) = watch::channel(false);
        let (status_out, status_rx) = watch::channel(None);
        let (status_in, _) = watch::channel(None);
        let (device_name, _) = watch::channel(None);
        let (mirror_out, mirror_rx)=watch::channel(None);
        let (mirror_in,_)=watch::channel(None);
        let shared = Arc::new(Shared {
            role, local_epoch: NEXT_LOCAL_EPOCH.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            closed, requests: request_tx, replies: reply_tx, status_out, status_in, device_name, mirror_out, mirror_in,
            state: Mutex::new(State { closed: false, next_id: 1, pending: BTreeMap::new(), incoming: 0 }),
        });
        let driver = shared.clone();
        tokio::spawn(async move {
            let (stage, result) = tokio::select! {
                result = receive(reader, driver.clone(), incoming_tx) => ("read", result),
                result = transmit(writer, request_rx, reply_rx, status_rx, mirror_rx) => ("write", result),
                _ = wait_closed(&mut closed_rx) => ("local shutdown", Ok(())),
            };
            // Error kinds only: never record peer-supplied payloads.
            if let Err(error) = result {
                driver.close_with_reason(&format!("{stage}: {:?}", error.kind()));
            } else {
                driver.close_with_reason(stage);
            }
        });
        Self { handle: Handle(shared), incoming }
    }

    pub fn handle(&self) -> Handle { self.handle.clone() }

    pub async fn recv(&mut self) -> Option<Incoming> {
        let mut closed = self.handle.closed();
        tokio::select! {
            biased;
            _ = wait_closed(&mut closed) => None,
            message = self.incoming.recv() => message,
        }
    }
}

impl Drop for Link {
    fn drop(&mut self) { self.handle.close(); }
}

async fn wait_closed(closed: &mut watch::Receiver<bool>) {
    let _ = closed.wait_for(|closed| *closed).await;
}

async fn receive(
    mut reader: impl AsyncRead + Unpin,
    shared: Arc<Shared>,
    incoming: mpsc::Sender<Incoming>,
) -> io::Result<()> {
    let mut last_id = 0;
    let peer = match shared.role { Role::Client => Role::Compute, Role::Compute => Role::Client };
    loop {
        match read_frame(&mut reader).await?.message {
            Message::Heartbeat => {},
            Message::DeviceName { name } => {
                if shared.role != Role::Compute || !valid_device_name(&name) {
                    return Err(invalid("Invalid device name metadata"));
                }
                shared.device_name.send_replace(Some(name));
            }
            Message::ComputeStatus { snapshot } => {
                if shared.role != Role::Client || !snapshot.is_object()
                    || serde_json::to_vec(&snapshot)?.len() > MAX_STATUS_FRAME {
                    return Err(invalid("Invalid compute status"));
                }
                let state = shared.state.lock().expect("link state");
                if state.closed { return Err(disconnected()); }
                shared.status_in.send_replace(Some((Instant::now(), snapshot)));
            }
            Message::ClientMirror{snapshot}=>{
                if shared.role!=Role::Compute||!snapshot.is_object()||serde_json::to_vec(&snapshot)?.len()>MAX_MIRROR_BYTES{
                    return Err(invalid("Invalid Client mirror"))
                }
                let state=shared.state.lock().expect("link state");
                if state.closed{return Err(disconnected())}
                shared.mirror_in.send_replace(Some((Instant::now(),snapshot)));
            }
            Message::Request { id, request } => {
                if id <= last_id || !request.allowed_from(peer) {
                    return Err(invalid("Invalid Lyra link request ID or direction"));
                }
                last_id = id;
                {
                    let mut state = shared.state.lock().expect("link state");
                    if state.closed { return Err(disconnected()); }
                    if state.incoming >= MAX_CALLS { return Err(invalid("Lyra link peer exceeded request capacity")); }
                    state.incoming += 1;
                }
                // Never wait for handlers here; an inspection or engine
                // operation must not stall frame reception.
                incoming.try_send(Incoming { request, reply: Reply { id, shared: Some(shared.clone()) } })
                    .map_err(|_| invalid("Lyra link incoming queue overflow"))?;
            }
            Message::Reply { id, outcome } => {
                let sender = shared.state.lock().expect("link state").pending.remove(&id)
                    .ok_or_else(|| invalid("Unexpected or duplicate Lyra link reply"))?;
                sender.sender.send(outcome).map_err(|_| disconnected())?;
            }
        }
    }
}

async fn transmit(
    mut writer: impl AsyncWrite + Unpin,
    mut requests: mpsc::Receiver<Vec<u8>>,
    mut replies: mpsc::Receiver<Vec<u8>>,
    mut status: watch::Receiver<Option<Vec<u8>>>,
    mut mirror:watch::Receiver<Option<Vec<u8>>>,
) -> io::Result<()> {
    loop {
        let frame = tokio::select! {
            biased;
            frame = replies.recv() => frame,
            frame = requests.recv() => frame,
            changed = status.changed() => {
                changed.map_err(|_| disconnected())?;
                status.borrow_and_update().clone()
            }
            changed=mirror.changed()=>{
                changed.map_err(|_|disconnected())?;
                mirror.borrow_and_update().clone()
            }
            _ = tokio::time::sleep(HEARTBEAT_INTERVAL) => Some(encode(Message::Heartbeat)?),
        }.ok_or_else(disconnected)?;
        tokio::time::timeout(FRAME_TIMEOUT, async {
            writer.write_all(&(frame.len() as u32).to_be_bytes()).await?;
            writer.write_all(&frame).await?;
            writer.flush().await
        }).await.map_err(|_| {
            crate::client_connection::connection_log("transport: frame write deadline expired");
            invalid("Lyra link write timed out")
        })??;
    }
}

#[cfg(test)]
mod removed_chat_tests{
    #[test]
    fn remote_owner_chat_operation_is_not_accepted(){
        let wire=serde_json::json!({"operation":"client_chat","action":{"action":"read","project_id":1,"session_id":2}});
        assert!(serde_json::from_value::<super::Request>(wire).is_err());
    }
}

#[cfg(test)]
mod text_stream_tests{
    use super::*;
    #[tokio::test]
    async fn client_mirror_is_one_way_and_epoch_local(){
        let (a,b)=tokio::io::duplex(128*1024);
        let client=Link::start(Role::Client,a);let compute=Link::start(Role::Compute,b);
        let c=client.handle();let h=compute.handle();
        let value=serde_json::json!({"projects":[],"truncated":false});
        assert!(h.publish_client_mirror(value.clone()).is_err());
        assert!(c.client_mirror().is_none());
        c.publish_client_mirror(value.clone()).unwrap();
        tokio::time::timeout(Duration::from_secs(2),async{
            while h.client_mirror().is_none(){tokio::time::sleep(Duration::from_millis(10)).await;}
        }).await.unwrap();
        assert_eq!(h.client_mirror(),Some(value));
        h.close();assert!(h.client_mirror().is_none());
    }
    #[test]fn agent_inference_is_client_only_and_rejects_provider_overrides(){
        let stream="a".repeat(32);let project="b".repeat(32);
        let mut body=serde_json::json!({"messages":[{"role":"user","content":"Question"},{"role":"assistant","tool_calls":[{"id":"call","type":"function","function":{"name":"read","arguments":"{}"}}]},{"role":"tool","tool_call_id":"call","content":"result"}],"tools":[{"type":"function","function":{"name":"read","parameters":{"type":"object"}}}]});
        let request=Request::InferenceStart{stream_id:stream.clone(),project_id:project.clone(),model:"example".into(),context_tokens:8192,work:true,body:body.clone(),thinking:Some("low".into())};
        assert!(request.allowed_from(Role::Client));
        assert!(!request.allowed_from(Role::Compute));
        let plan=Request::InferencePlan{project_id:project.clone(),model:"example".into(),work:true,thinking:Some("off".into())};
        assert!(plan.allowed_from(Role::Client));
        assert!(valid_thinking_mode("xhigh"));
        assert!(!valid_thinking_mode("high\n"));
        assert!(!valid_thinking_mode(""));
        assert!(!plan.allowed_from(Role::Compute));
        let invalid=Request::InferenceStart{stream_id:stream.clone(),project_id:project.clone(),model:"example".into(),context_tokens:0,work:true,body:body.clone(),thinking:Some("low".into())};
        assert!(!invalid.allowed_from(Role::Client));
        for key in ["model","base_url","api_key","max_tokens","chat_template_kwargs","stream"]{
            body[key]=serde_json::json!("override");
            assert!(!valid_inference_request(&stream,&project,"example",&body));
            body.as_object_mut().unwrap().remove(key);
        }
    }
    #[test]fn retired_agent_and_reverse_file_operations_are_not_wire_variants(){
        for wire in [
            serde_json::json!({"operation":"open_workspace","project_id":"a".repeat(32)}),
            serde_json::json!({"operation":"workspace","session_id":1,"message":{"tool":"read","path":"private"}}),
            serde_json::json!({"operation":"close_workspace","session_id":1}),
            serde_json::json!({"operation":"text_start","stream_id":"a".repeat(32),"project_id":"b".repeat(32),"model":"model","messages":[]}),
            serde_json::json!({"operation":"projects","projects":[]}),
        ]{assert!(serde_json::from_value::<Request>(wire).is_err());}
        let retired=Request::Mcp{message:serde_json::json!({"jsonrpc":"2.0","method":"tools/call","params":{"name":"enqueue_project_tasks"}})};
        assert!(!retired.allowed_from(Role::Client));
        assert!(!retired.allowed_from(Role::Compute));
        let inspect=Request::Mcp{message:serde_json::json!({"jsonrpc":"2.0","method":"tools/call","params":{"name":"inspect","arguments":{}}})};
        assert!(inspect.allowed_from(Role::Client));assert!(!inspect.allowed_from(Role::Compute));
    }
    #[test]fn grants_allow_only_unique_opaque_project_ids(){
        let id="a".repeat(32);
        let grants=Request::InferenceGrants{project_ids:vec![id.clone()]};
        assert!(grants.allowed_from(Role::Client));assert!(!grants.allowed_from(Role::Compute));
        assert!(valid_inference_grants(&[]));
        assert!(!valid_inference_grants(&[id.clone(),id]));
        assert!(!valid_inference_grants(&["/private/project".into()]));
        assert!(!valid_inference_grants(&["A".repeat(32)]));
        assert!(serde_json::from_value::<Request>(serde_json::json!({"operation":"inference_grants","project_ids":[],"root":"/private"})).is_err());
    }

}

#[cfg(test)]
mod generation_request_tests {
    use super::*;
    #[test]
    fn generation_requests_are_bounded_and_client_only(){
        let id="a".repeat(32);
        let request=Request::GenerationStart{project_id:id.clone(),chat_id:id.clone(),job_id:id.clone(),
            submission:GenerationSubmission::Registered{operation_id:"image.checkpoint".into(),
                revision:"b".repeat(64),values:serde_json::Map::new()}};
        assert!(request.allowed_from(Role::Client));
        assert!(!request.allowed_from(Role::Compute));
        let bad=Request::GenerationStart{project_id:id.clone(),chat_id:"../other".into(),job_id:id.clone(),
            submission:GenerationSubmission::Client{graph:serde_json::json!({}),revision:"b".repeat(64)}};
        assert!(!bad.allowed_from(Role::Client));
        let refs=vec![GenerationReference{id:"a".repeat(64),data:"AAAA".into(),format:None}];
        let request=Request::GenerationStartWithReferences{project_id:id.clone(),chat_id:id.clone(),job_id:id.clone(),
            submission:GenerationSubmission::Registered{operation_id:"image.reference".into(),revision:"b".repeat(64),values:serde_json::Map::new()},references:refs.clone()};
        assert!(request.allowed_from(Role::Client));assert!(!request.allowed_from(Role::Compute));
        assert!(!valid_generation_references(&[refs[0].clone(),refs[0].clone()]));
        let request=Request::GenerationStartWithReferences{project_id:id.clone(),chat_id:id.clone(),job_id:id.clone(),
            submission:GenerationSubmission::Client{graph:serde_json::json!({}),revision:"b".repeat(64)},references:refs};
        assert!(!request.allowed_from(Role::Client));
        let chunk=Request::GenerationRead{project_id:id.clone(),chat_id:id.clone(),job_id:id.clone(),artifact:0,offset:GENERATION_CHUNK_BYTES as u64};
        assert!(chunk.allowed_from(Role::Client));
        let large=Request::GenerationRead{project_id:id.clone(),chat_id:id.clone(),job_id:id.clone(),artifact:0,offset:64*1024*1024};
        assert!(large.allowed_from(Role::Client));
        let oversized=Request::GenerationRead{project_id:id.clone(),chat_id:id.clone(),job_id:id.clone(),artifact:0,offset:crate::generation::ARTIFACT_MAX_FILE as u64};
        assert!(!oversized.allowed_from(Role::Client));
        let bad=Request::GenerationRead{project_id:id.clone(),chat_id:id.clone(),job_id:id,artifact:0,offset:1};
        assert!(!bad.allowed_from(Role::Client));
    }
}
