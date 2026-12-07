//! Declarative, provider-neutral generation catalog. Presentation metadata
//! cannot grant network, filesystem or execution privileges. The authenticated
//! source owns operation dispatch; the client binds selections to that source.
use std::collections::BTreeSet;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const SCHEMA_VERSION: u32 = 1;

/// Fixed, privacy-safe diagnostics across the Compute/Client/MCP boundary.
/// Never forward arbitrary Python exception messages, paths or prompts.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Failure {
    Admission, Permission, ManualComfyUi, Settings, PinnedOllama, PinnedStrata,
    TextIsolation, OllamaState, OllamaUnload, StrataState, StrataBusy, StrataUnload, StrataVerify, StrataRestart,
    Startup, StartupTimeout, ProcessExited, Inventory, LiveGraph,
    ReferenceBinding, DiskSpace, Submit, PromptRejected, Poll, Execution,
    OutOfMemory, MissingDependency, MissingFile, InvalidInput, Deadline,
    UnknownHistory, OutputMissing, OutputInvalid, OutputTransfer, OutputLimit, OutputHttp, OutputRead, OutputStage, OutputContainer, Cleanup,
    ReferenceTransfer, Unknown,
}
impl Failure {
    pub fn message(self)->&'static str{
        match self{
            Self::Admission=>"Generation admission failed: Compute is busy or unavailable.",
            Self::Permission=>"Generation permission is disabled or was revoked.",
            Self::ManualComfyUi=>"Generation preflight failed: stop the manually started ComfyUI in Compute; Lyra needs a dedicated process.",
            Self::Settings=>"Generation preflight failed: check the ComfyUI Python and directory settings in Compute.",
            Self::PinnedOllama=>"GPU preparation failed: an external or pinned Ollama runner is still loaded.",
            Self::PinnedStrata=>"GPU preparation failed: RustingStrata is pinned; unpin it to permit generation.",
            Self::TextIsolation=>"GPU preparation failed: Lyra could not release or verify the text-model runners.",
            Self::OllamaState=>"GPU preparation failed: Ollama runner state could not be verified.",
            Self::OllamaUnload=>"GPU preparation failed: Ollama did not confirm release of its managed models.",
            Self::StrataState=>"GPU preparation failed: RustingStrata state or API is unavailable.",
            Self::StrataBusy=>"GPU preparation failed: RustingStrata did not confirm an idle runner and empty request queue.",
            Self::StrataUnload=>"GPU preparation failed: RustingStrata native model unload failed.",
            Self::StrataVerify=>"GPU preparation failed: RustingStrata did not confirm that its model memory was released.",
            Self::StrataRestart=>"GPU preparation failed: legacy RustingStrata empty-engine restart failed.",
            Self::Startup=>"ComfyUI startup failed: inspect the local process log in Compute.",
            Self::StartupTimeout=>"ComfyUI did not become ready before the startup deadline.",
            Self::ProcessExited=>"Managed ComfyUI exited before generation finished; inspect its local process log.",
            Self::Inventory=>"ComfyUI started, but its live node inventory could not be retrieved.",
            Self::LiveGraph=>"Live graph validation failed: installed node, model, input or revision no longer matches.",
            Self::ReferenceBinding=>"Live reference binding failed: staged input or its manifest does not match the graph.",
            Self::DiskSpace=>"Generation staging failed: insufficient free space or inaccessible temporary volume.",
            Self::Submit=>"ComfyUI prompt submission failed; inspect Compute diagnostics.",
            Self::PromptRejected=>"ComfyUI rejected the prompt at submission (native validation).",
            Self::Poll=>"ComfyUI queue or history request failed during execution.",
            Self::Execution=>"ComfyUI reported a node execution error; inspect the local process log.",
            Self::OutOfMemory=>"ComfyUI reported an out-of-memory error during node execution.",
            Self::MissingDependency=>"ComfyUI reported a missing Python dependency during node execution.",
            Self::MissingFile=>"ComfyUI reported a missing file during node execution.",
            Self::InvalidInput=>"ComfyUI reported invalid input or a type error during node execution.",
            Self::Deadline=>"Generation exceeded its execution or artifact retrieval deadline.",
            Self::UnknownHistory=>"ComfyUI lost the prompt from queue and history; do not replay automatically.",
            Self::OutputMissing=>"Generation finished, but a declared saved output was missing from ComfyUI history.",
            Self::OutputInvalid=>"ComfyUI returned an invalid output descriptor, format or container.",
            Self::OutputTransfer=>"Generation finished, but artifact download or staging failed.",
            Self::OutputLimit=>"Generated artifact exceeds the file or batch limit. Check Compute output limits or simplify the asset.",
            Self::OutputHttp=>"ComfyUI could not serve the saved artifact over its local view API.",
            Self::OutputRead=>"ComfyUI artifact response was interrupted, incomplete or timed out.",
            Self::OutputStage=>"Compute could not write or read the temporary artifact file.",
            Self::OutputContainer=>"Downloaded artifact is empty or is not a supported self-contained container.",
            Self::Cleanup=>"Compute could not verify generator cleanup; local recovery is required.",
            Self::ReferenceTransfer=>"Generation reference upload failed or exceeded Compute limits.",
            Self::Unknown=>"Generation failed; inspect Compute diagnostics.",
        }
    }
    pub const ALL:&'static [Self]=&[
        Self::Admission,Self::Permission,Self::ManualComfyUi,Self::Settings,Self::PinnedOllama,Self::PinnedStrata,
        Self::TextIsolation,Self::OllamaState,Self::OllamaUnload,Self::StrataState,Self::StrataBusy,Self::StrataUnload,Self::StrataVerify,Self::StrataRestart,
        Self::Startup,Self::StartupTimeout,Self::ProcessExited,Self::Inventory,Self::LiveGraph,
        Self::ReferenceBinding,Self::DiskSpace,Self::Submit,Self::PromptRejected,Self::Poll,Self::Execution,
        Self::OutOfMemory,Self::MissingDependency,Self::MissingFile,Self::InvalidInput,Self::Deadline,
        Self::UnknownHistory,Self::OutputMissing,Self::OutputInvalid,Self::OutputTransfer,Self::OutputLimit,Self::OutputHttp,Self::OutputRead,Self::OutputStage,Self::OutputContainer,Self::Cleanup,
        Self::ReferenceTransfer,Self::Unknown,
    ];
}
pub fn public_failure_message(error:&str)->Option<&'static str>{
    Failure::ALL.iter().map(|f|f.message()).find(|message|*message==error)
}

#[cfg(test)]
#[test]
fn generation_failure_messages_allow_only_exact_public_diagnostics(){
    for reason in Failure::ALL{
        assert_eq!(public_failure_message(reason.message()),Some(reason.message()));
        assert!(public_failure_message(&format!("{} private/path",reason.message())).is_none());
    }
    assert!(public_failure_message("private/token").is_none());
}

pub const GLB_MEDIA_TYPE:&str="model/gltf-binary";
/// Wire-independent ceilings for disk-backed generation artifacts.
pub const ARTIFACT_MAX_FILE:usize=256*1024*1024;
pub const ARTIFACT_MAX_BATCH:usize=512*1024*1024;
/// Preview/inline PNG consumers still allocate decoded images in memory.
pub const ARTIFACT_MAX_PREVIEW:usize=32*1024*1024;
pub fn artifact_file_limit(media:&str)->usize{
    if media=="image/png"{ARTIFACT_MAX_PREVIEW}else{ARTIFACT_MAX_FILE}
}
pub fn artifact_size_valid(media:&str,size:usize)->bool{
    artifact_media_type(media)&&(1..=artifact_file_limit(media)).contains(&size)
}
/// Metadata is an opaque declaration, never an executable handler or URL.
pub fn artifact_media_type(value:&str)->bool{
    let token=|s:&str|!s.is_empty()&&s.bytes().all(|b|b.is_ascii_lowercase()||b.is_ascii_digit()||b"!#$&^_.+-".contains(&b));
    value.len()<=128&&value.split_once('/').is_some_and(|(a,b)|token(a)&&token(b))
}
pub fn artifact_extension(value:&str)->bool{
    !value.is_empty()&&value.len()<=16&&value.bytes().all(|b|b.is_ascii_lowercase()||b.is_ascii_digit())
}
pub fn filename_extension(filename:&str)->Option<&str>{
    let (_,ext)=filename.rsplit_once('.')?;
    artifact_extension(ext).then_some(ext)
}
/// Compatibility for descriptors created before explicit extensions.
pub fn legacy_artifact_extension(media:&str)->Option<&'static str>{
    match media{"image/png"=>Some("png"),GLB_MEDIA_TYPE=>Some("glb"),_=>None}
}
pub fn artifact_format(media:&str,ext:&str)->bool{
    artifact_media_type(media)&&artifact_extension(ext)&&legacy_artifact_extension(media).is_none_or(|expected|expected==ext)
}
/// Unrecognized formats are inert bytes. Never render, execute or fetch
/// external resources based on a declared media type.
pub fn valid_artifact_bytes(media:&str,bytes:&[u8])->bool{
    artifact_size_valid(media,bytes.len())&&match media{
        "image/png"=>bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        GLB_MEDIA_TYPE=>valid_glb(bytes),
        _=>true,
    }
}
/// Bounded GLB 2.0 container validation, not a full geometry decoder.
/// Only self-contained assets; no external resources are fetched by Lyra.
pub fn valid_glb(bytes:&[u8])->bool{
    valid_glb_reader(std::io::Cursor::new(bytes),bytes.len() as u64)
}
/// Read only bounded metadata, not the potentially large binary mesh chunk.
pub fn valid_glb_reader(mut reader:impl std::io::Read+std::io::Seek,len:u64)->bool{
    use std::io::SeekFrom;
    if !(20..=ARTIFACT_MAX_FILE as u64).contains(&len){return false;}
    if reader.seek(SeekFrom::Start(0)).is_err(){return false;}
    let mut header=[0u8;20];
    if reader.read_exact(&mut header).is_err(){return false;}
    let read=|offset:usize|u32::from_le_bytes(header[offset..offset+4].try_into().unwrap());
    if &header[..4]!=b"glTF"||read(4)!=2||u64::from(read(8))!=len{return false;}
    let json_len=read(12) as usize;
    if json_len==0||json_len>4*1024*1024||json_len%4!=0||&header[16..20]!=b"JSON"{return false;}
    let end=20+json_len as u64;
    if end>len{return false;}
    let mut json=vec![0;json_len];
    if reader.read_exact(&mut json).is_err(){return false;}
    let Ok(value)=serde_json::from_slice::<Value>(&json) else{return false;};
    if value["asset"]["version"]!="2.0"{return false;}
    fn no_external(v:&Value)->bool{
        match v{
            Value::Object(o)=>!o.contains_key("uri")&&o.values().all(no_external),
            Value::Array(a)=>a.iter().all(no_external),
            _=>true,
        }
    }
    if !no_external(&value){return false;}
    if end==len{return true;}
    let mut bin=[0;8];
    if reader.read_exact(&mut bin).is_err(){return false;}
    let bin_len=u64::from(u32::from_le_bytes(bin[..4].try_into().unwrap()));
    bin_len%4==0&& &bin[4..]==b"BIN\0"&&end.checked_add(8+bin_len)==Some(len)
}
#[cfg(test)]
mod glb_tests{
    use super::*;
    fn make(json:&str)->Vec<u8>{
        let mut chunk=json.as_bytes().to_vec();while chunk.len()%4!=0{chunk.push(b' ');}
        let mut bytes=b"glTF".to_vec();bytes.extend(2u32.to_le_bytes());bytes.extend(((20+chunk.len()) as u32).to_le_bytes());
        bytes.extend((chunk.len() as u32).to_le_bytes());bytes.extend(b"JSON");bytes.extend(chunk);bytes
    }
    #[test]fn disk_artifact_limits_are_separate_from_preview_and_inline_limits(){
        assert!(artifact_size_valid("application/x-motion",ARTIFACT_MAX_FILE));
        assert!(artifact_size_valid(GLB_MEDIA_TYPE,ARTIFACT_MAX_FILE));
        assert!(!artifact_size_valid("application/x-motion",ARTIFACT_MAX_FILE+1));
        assert!(!artifact_size_valid("image/png",ARTIFACT_MAX_PREVIEW+1));
        assert!(artifact_size_valid("image/png",ARTIFACT_MAX_PREVIEW));
        // Validate only GLB metadata and the binary header, without allocating
        // a binary chunk representing a large mesh.
        let mut bytes=make(r#"{"asset":{"version":"2.0"}}"#);
        let len=64*1024*1024u32;
        let bin_len=len-bytes.len() as u32-8;
        bytes[8..12].copy_from_slice(&len.to_le_bytes());
        bytes.extend(bin_len.to_le_bytes());bytes.extend(b"BIN\0");
        assert!(valid_glb_reader(std::io::Cursor::new(bytes),u64::from(len)));
    }
    #[test]fn arbitrary_media_and_extensions_are_data_not_handlers(){
        assert!(artifact_format("application/vnd.example.motion+binary","motion"));
        assert!(valid_artifact_bytes("application/vnd.example.motion+binary",b"custom"));
        assert!(!artifact_format("application/vnd.example.motion+binary","../motion"));
        assert!(!artifact_format("image/png","glb"));
        assert!(!artifact_media_type("image/PNG"));assert!(!artifact_media_type("image/*"));
        assert!(!valid_artifact_bytes("image/png",b"custom"));
    }
    #[test]fn glb_reader_validates_binary_chunk_without_loading_it(){
        let mut bytes=make(r#"{"asset":{"version":"2.0"}}"#);
        bytes.extend(4u32.to_le_bytes());bytes.extend(b"BIN\0");bytes.extend([1,2,3,4]);
        let len=bytes.len() as u32;bytes[8..12].copy_from_slice(&len.to_le_bytes());
        let mut reader=std::io::Cursor::new(&bytes);
        assert!(valid_glb_reader(&mut reader,u64::from(len)));
        assert_eq!(reader.position(),u64::from(len)-4);
        assert!(valid_glb(&bytes));
        assert!(!valid_glb(&bytes[..bytes.len()-1]));
    }
    #[test]fn validates_container_and_rejects_external_resources(){
        let good=make(r#"{"asset":{"version":"2.0"},"animations":[]}"#);
        assert!(valid_glb(&good));assert!(!valid_glb(&good[..good.len()-1]));
        assert!(!valid_glb(&make(r#"{"asset":{"version":"2.0"},"buffers":[{"uri":"https://example.com/a.bin"}]}"#)));
    }
}
pub const MAX_CATALOG_BYTES: usize = 512 * 1024;
pub const MAX_INPUT_BYTES: usize = 256 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    pub schema_version: u32,
    pub tabs: Vec<Tab>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tab {
    pub id: String,
    pub label: String,
    pub operations: Vec<Operation>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Operation {
    pub id: String,
    /// Opaque revision; submissions must match the selected catalog revision.
    pub revision: String,
    pub label: String,
    #[serde(default)]
    pub description: String,
    pub fields: Vec<Field>,
    /// Declared result types, not filesystem extensions or download URLs.
    pub output_media_types: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Field {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub advanced: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    pub control: Control,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Control {
    Text { max_length: u32, #[serde(default)] multiline: bool },
    Integer { min: i64, max: i64 },
    Number { min: f64, max: f64 },
    Boolean,
    Select { choices: Vec<Choice> },
    /// References to already admitted uploads/artifacts, never paths or URLs.
    Assets { media_types: Vec<String>, #[serde(default="default_asset_max_count")] max_count: u32 },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    pub value: String,
    pub label: String,
}

fn id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && s.bytes().all(|b| {
        b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')
    })
}

fn label(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 256 && !s.chars().any(char::is_control)
}

/// Generic input families are input constraints only, never artifact MIME types.
pub fn asset_media_matches(types:&[String], media:&str)->bool{
    artifact_media_type(media)&&types.iter().any(|t|t==media||
        matches!(t.as_str(),"image/*"|"audio/*"|"video/*")&&media.split_once('/').is_some_and(|(family,_)|t.strip_suffix("/*")==Some(family)))
}
/// File picker mapping for common media containers. Unknown types require
/// a concrete declared MIME whose subtype matches the extension.
pub fn reference_format_for_filename(path:&str,types:&[String])->Option<crate::client_link::ReferenceFormat>{
    let extension=path.rsplit_once('.')?.1.to_ascii_lowercase();
    if !artifact_extension(&extension){return None}
    let candidates:&[&str]=match extension.as_str(){
        "png"=>&["image/png"],"jpg"|"jpeg"=>&["image/jpeg"],"webp"=>&["image/webp"],
        "bmp"=>&["image/bmp"],"tif"|"tiff"=>&["image/tiff"],"gif"=>&["image/gif"],
        "heic"=>&["image/heic"],"heif"=>&["image/heif"],"avif"=>&["image/avif"],
        "wav"=>&["audio/wav","audio/x-wav"],"mp3"=>&["audio/mpeg"],"flac"=>&["audio/flac"],
        "m4a"=>&["audio/mp4"],"aac"=>&["audio/aac"],"ogg"|"opus"=>&["audio/ogg","audio/opus"],
        "mp4"=>&["video/mp4","audio/mp4"],"mov"=>&["video/quicktime"],"webm"=>&["video/webm","audio/webm"],
        "mkv"=>&["video/x-matroska"],"avi"=>&["video/x-msvideo"],
        "glb"=>&["model/gltf-binary"],"gltf"=>&["model/gltf+json"],"obj"=>&["model/obj"],"stl"=>&["model/stl"],
        _=>&[],
    };
    let media=candidates.iter().copied().find(|m|asset_media_matches(types,m)).or_else(||
        types.iter().map(String::as_str).find(|m|artifact_media_type(m)&&m.rsplit_once('/').is_some_and(|(_,sub)|sub==extension)))?;
    artifact_format(media,&extension).then(||crate::client_link::ReferenceFormat{media_type:media.into(),extension})
}
/// A bounded set of built-in normalization targets. This is separate from
/// the original artifact format and never an arbitrary codec or command.
pub fn normalization_extension(target:&str)->Option<&'static str>{
    match target{"image/png"=>Some("png"),"audio/wav"=>Some("wav"),"video/mp4"=>Some("mp4"),_=>None}
}
pub fn normalization_allowed(source:&str,target:&str)->bool{
    normalization_extension(target).is_some()&&artifact_media_type(source)&&source.split_once('/').map(|x|x.0)==target.split_once('/').map(|x|x.0)
}
fn default_asset_max_count()->u32{crate::client_link::GENERATION_UPLOAD_MAX_COUNT as u32}
fn asset_media_types(values:&[String])->bool{
    !values.is_empty()&&values.len()<=32&&values.iter().all(|s|artifact_media_type(s)||matches!(s.as_str(),"image/*"|"audio/*"|"video/*"))
        &&values.iter().collect::<BTreeSet<_>>().len()==values.len()
}
fn media_types(values: &[String]) -> bool {
    !values.is_empty() && values.len() <= 32
        && values.iter().all(|s| artifact_media_type(s))
        && values.iter().collect::<BTreeSet<_>>().len() == values.len()
}

fn unique<'a>(values: impl Iterator<Item = &'a str>) -> bool {
    let mut seen = BTreeSet::new();
    values.into_iter().all(|s| id(s) && seen.insert(s))
}

impl Catalog {
    pub fn from_json(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_CATALOG_BYTES { return Err("Generation catalog too large".into()); }
        let catalog: Self = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        catalog.validate()?;
        Ok(catalog)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != SCHEMA_VERSION { return Err("Unsupported generation schema version".into()); }
        if self.tabs.len() > 32 || !unique(self.tabs.iter().map(|t| t.id.as_str())) {
            return Err("Invalid generation tabs".into());
        }
        let operations: Vec<_> = self.tabs.iter().flat_map(|t| &t.operations).collect();
        if operations.len() > 128 || !unique(operations.iter().map(|o| o.id.as_str())) {
            return Err("Invalid or duplicate generation operations".into());
        }
        for tab in &self.tabs {
            if !label(&tab.label) || tab.operations.is_empty() { return Err("Invalid generation tab".into()); }
            for operation in &tab.operations { operation.validate()?; }
        }
        if serde_json::to_vec(self).map_err(|e| e.to_string())?.len() > MAX_CATALOG_BYTES {
            return Err("Generation catalog too large".into());
        }
        Ok(())
    }

    pub fn operation(&self, operation_id: &str, revision: &str) -> Option<&Operation> {
        self.tabs.iter().flat_map(|t| &t.operations)
            .find(|o| o.id == operation_id && o.revision == revision)
    }
}

impl Operation {
    fn validate(&self) -> Result<(), String> {
        if !id(&self.id) || !id(&self.revision) || !label(&self.label)
            || self.description.len() > 4096 || !media_types(&self.output_media_types)
            || self.fields.len() > 64 || !unique(self.fields.iter().map(|f| f.id.as_str())) {
            return Err(format!("Invalid generation operation: {}", self.id));
        }
        for field in &self.fields {
            if !label(&field.label) || field.description.len() > 4096 || !field.control.valid_definition() {
                return Err(format!("Invalid generation field: {}", field.id));
            }
            if let Some(value) = &field.default {
                if matches!(&field.control, Control::Assets { .. }) || !field.accepts(value) {
                    return Err(format!("Invalid generation default: {}", field.id));
                }
            }
        }
        Ok(())
    }

    /// Reject undeclared fields and validate inputs server-side too.
    /// Asset ownership, media type, limits and authorization are additional
    /// checks for the provider/transport, not established by this schema.
    pub fn normalize_inputs(&self, values: &Map<String, Value>) -> Result<Map<String, Value>, String> {
        self.validate()?;
        if serde_json::to_vec(values).map_err(|e| e.to_string())?.len() > MAX_INPUT_BYTES {
            return Err("Generation inputs too large".into());
        }
        if values.keys().any(|key| !self.fields.iter().any(|f| &f.id == key)) {
            return Err("Unknown generation input".into());
        }
        let mut normalized = Map::new();
        for field in &self.fields {
            match values.get(&field.id).or(field.default.as_ref()) {
                Some(value) if field.accepts(value) => { normalized.insert(field.id.clone(), value.clone()); }
                Some(_) => return Err(format!("Invalid generation input: {}", field.id)),
                None if field.required => return Err(format!("Missing generation input: {}", field.id)),
                None => {}
            }
        }
        if serde_json::to_vec(&normalized).map_err(|e| e.to_string())?.len() > MAX_INPUT_BYTES {
            return Err("Generation inputs too large".into());
        }
        Ok(normalized)
    }
}

impl Field {
    fn accepts(&self, value: &Value) -> bool {
        if !self.control.accepts(value) { return false; }
        if !self.required { return true; }
        match value {
            Value::String(s) => !s.trim().is_empty(),
            Value::Array(a) => !a.is_empty(),
            _ => true,
        }
    }
}

impl Control {
    fn valid_definition(&self) -> bool {
        match self {
            Self::Text { max_length, .. } => (1..=32768).contains(max_length),
            Self::Integer { min, max } => min <= max
                && *min >= -9_007_199_254_740_991 && *max <= 9_007_199_254_740_991,
            Self::Number { min, max } => min.is_finite() && max.is_finite() && min <= max,
            Self::Boolean => true,
            Self::Select { choices } => !choices.is_empty() && choices.len() <= 256
                && choices.iter().all(|c| !c.value.is_empty() && c.value.len() <= 256
                    && !c.value.chars().any(char::is_control) && label(&c.label))
                && choices.iter().map(|c| &c.value).collect::<BTreeSet<_>>().len() == choices.len(),
            Self::Assets { media_types: types, max_count } => (1..=crate::client_link::GENERATION_UPLOAD_MAX_COUNT as u32).contains(max_count) && asset_media_types(types),
        }
    }

    fn accepts(&self, value: &Value) -> bool {
        match self {
            Self::Text { max_length, multiline } => value.as_str().is_some_and(|s|
                s.chars().count() <= *max_length as usize && (*multiline || !s.contains(['\n', '\r']))),
            Self::Integer { min, max } => value.as_i64().is_some_and(|n| (*min..=*max).contains(&n)),
            Self::Number { min, max } => value.as_f64().is_some_and(|n| n.is_finite() && (*min..=*max).contains(&n)),
            Self::Boolean => value.is_boolean(),
            Self::Select { choices } => value.as_str().is_some_and(|s| choices.iter().any(|c| c.value == s)),
            Self::Assets { max_count, .. } => value.as_array().is_some_and(|a|
                a.len() <= *max_count as usize && a.iter().all(|v| v.as_str().is_some_and(id))
                && a.iter().filter_map(Value::as_str).collect::<BTreeSet<_>>().len() == a.len()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn example() -> Catalog {
        Catalog::from_json(include_bytes!("../fixtures/generation-catalog.json")).unwrap()
    }

    #[test]
    fn generic_asset_families_are_not_artifact_types(){
        assert!(asset_media_matches(&["image/*".into()],"image/jpeg"));
        assert!(!asset_media_matches(&["image/*".into()],"audio/wav"));
        assert!(!artifact_media_type("image/*"));
        assert!(Control::Assets{media_types:vec!["image/*".into()],max_count:64}.valid_definition());
        assert!(!Control::Assets{media_types:vec!["*/*".into()],max_count:64}.valid_definition());
    }
    #[test]
    fn catalog_supports_new_tabs_without_protocol_changes() {
        let catalog = example();
        assert_eq!(catalog.tabs.len(), 2);
        let op = catalog.operation("illustration.generate", "1").unwrap();
        let inputs = json!({"prompt":"tree","references":["artifact-1"]});
        let normalized = op.normalize_inputs(inputs.as_object().unwrap()).unwrap();
        assert_eq!(normalized["width"], 1024);
        assert!(catalog.operation("illustration.generate", "2").is_none());
        assert_eq!(Catalog::from_json(&serde_json::to_vec(&catalog).unwrap()).unwrap().tabs.len(), 2);
    }

    #[test]
    fn rejects_unknown_missing_invalid_and_unsafe_inputs() {
        let catalog = example();
        let op = catalog.operation("illustration.generate", "1").unwrap();
        for inputs in [json!({}), json!({"prompt":" "}), json!({"prompt":"tree","width":0}),
            json!({"prompt":"tree","width":1024.5}), json!({"prompt":"tree","url":"https://example.com"}),
            json!({"prompt":"tree","references":["../private"]}),
            json!({"prompt":"tree","references":["https://example.com/a.png"]}),
            json!({"prompt":"tree","references":["a","a"]})] {
            assert!(op.normalize_inputs(inputs.as_object().unwrap()).is_err(), "{inputs}");
        }
    }

    #[test]
    fn rejects_duplicate_operations_bad_defaults_and_unsupported_schema() {
        let mut catalog = example();
        catalog.tabs[1].operations[0].id = catalog.tabs[0].operations[0].id.clone();
        assert!(catalog.validate().is_err());
        let mut catalog = example();
        catalog.tabs[0].operations[0].fields[1].default = Some(json!(0));
        assert!(catalog.validate().is_err());
        let mut catalog = example();
        catalog.schema_version += 1;
        assert!(catalog.validate().is_err());
        assert!(Catalog::from_json(&vec![b' '; MAX_CATALOG_BYTES + 1]).is_err());
    }
}
