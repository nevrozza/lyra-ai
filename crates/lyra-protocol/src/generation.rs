//! Declarative, provider-neutral generation catalog. Presentation metadata
//! cannot grant network, filesystem or execution privileges. The authenticated
//! source owns operation dispatch; the client binds selections to that source.
use std::collections::BTreeSet;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const SCHEMA_VERSION: u32 = 1;
pub const GLB_MEDIA_TYPE:&str="model/gltf-binary";
/// Metadata is an opaque declaration, never an executable handler or URL.
pub fn artifact_media_type(value:&str)->bool{
    let token=|s:&str|!s.is_empty()&&s.bytes().all(|b|b.is_ascii_lowercase()||b.is_ascii_digit()||matches!(b,b'!'|b'#'|b'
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
    artifact_media_type(media)&&!bytes.is_empty()&&bytes.len()<=32*1024*1024&&match media{
        "image/png"=>bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        GLB_MEDIA_TYPE=>valid_glb(bytes),
        _=>true,
    }
}
/// Bounded GLB 2.0 container validation, not a full geometry decoder.
/// Only self-contained assets; no external resources are fetched by Lyra.
pub fn valid_glb(bytes:&[u8])->bool{
    if bytes.len()<20||bytes.len()>32*1024*1024||bytes.get(..4)!=Some(b"glTF") {return false;}
    let read=|offset:usize|bytes.get(offset..offset+4).and_then(|b|b.try_into().ok()).map(u32::from_le_bytes);
    if read(4)!=Some(2)||read(8)!=Some(bytes.len() as u32){return false;}
    let Some(json_len)=read(12).map(|n|n as usize) else{return false;};
    if json_len==0||json_len>4*1024*1024||json_len%4!=0||bytes.get(16..20)!=Some(b"JSON"){return false;}
    let end=20+json_len;
    let Some(json)=bytes.get(20..end) else{return false;};
    let Ok(value)=serde_json::from_slice::<Value>(json) else{return false;};
    if value["asset"]["version"]!="2.0"{return false;}
    fn no_external(v:&Value)->bool{
        match v{
            Value::Object(o)=>!o.contains_key("uri")&&o.values().all(no_external),
            Value::Array(a)=>a.iter().all(no_external),
            _=>true,
        }
    }
    if !no_external(&value){return false;}
    if end==bytes.len(){return true;}
    let Some(bin_len)=read(end).map(|n|n as usize) else{return false;};
    bin_len%4==0&&bytes.get(end+4..end+8)==Some(b"BIN\0")&&end.checked_add(8+bin_len)==Some(bytes.len())
}
#[cfg(test)]
mod glb_tests{
    use super::*;
    fn make(json:&str)->Vec<u8>{
        let mut chunk=json.as_bytes().to_vec();while chunk.len()%4!=0{chunk.push(b' ');}
        let mut bytes=b"glTF".to_vec();bytes.extend(2u32.to_le_bytes());bytes.extend(((20+chunk.len()) as u32).to_le_bytes());
        bytes.extend((chunk.len() as u32).to_le_bytes());bytes.extend(b"JSON");bytes.extend(chunk);bytes
    }
    #[test]fn arbitrary_media_and_extensions_are_data_not_handlers(){
        assert!(artifact_format("application/vnd.example.motion+binary","motion"));
        assert!(valid_artifact_bytes("application/vnd.example.motion+binary",b"custom"));
        assert!(!artifact_format("application/vnd.example.motion+binary","../motion"));
        assert!(!artifact_format("image/png","glb"));
        assert!(!artifact_media_type("image/PNG"));assert!(!artifact_media_type("image/*"));
        assert!(!valid_artifact_bytes("image/png",b"custom"));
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
    Assets { media_types: Vec<String>, max_count: u32 },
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
            Self::Assets { media_types: types, max_count } => (1..=16).contains(max_count) && media_types(types),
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
|b'&'|b'^'|b'_'|b'.'|b'+'|b'-'));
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
    artifact_media_type(media)&&!bytes.is_empty()&&bytes.len()<=32*1024*1024&&match media{
        "image/png"=>bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        GLB_MEDIA_TYPE=>valid_glb(bytes),
        _=>true,
    }
}
/// Bounded GLB 2.0 container validation, not a full geometry decoder.
/// Only self-contained assets; no external resources are fetched by Lyra.
pub fn valid_glb(bytes:&[u8])->bool{
    if bytes.len()<20||bytes.len()>32*1024*1024||bytes.get(..4)!=Some(b"glTF") {return false;}
    let read=|offset:usize|bytes.get(offset..offset+4).and_then(|b|b.try_into().ok()).map(u32::from_le_bytes);
    if read(4)!=Some(2)||read(8)!=Some(bytes.len() as u32){return false;}
    let Some(json_len)=read(12).map(|n|n as usize) else{return false;};
    if json_len==0||json_len>4*1024*1024||json_len%4!=0||bytes.get(16..20)!=Some(b"JSON"){return false;}
    let end=20+json_len;
    let Some(json)=bytes.get(20..end) else{return false;};
    let Ok(value)=serde_json::from_slice::<Value>(json) else{return false;};
    if value["asset"]["version"]!="2.0"{return false;}
    fn no_external(v:&Value)->bool{
        match v{
            Value::Object(o)=>!o.contains_key("uri")&&o.values().all(no_external),
            Value::Array(a)=>a.iter().all(no_external),
            _=>true,
        }
    }
    if !no_external(&value){return false;}
    if end==bytes.len(){return true;}
    let Some(bin_len)=read(end).map(|n|n as usize) else{return false;};
    bin_len%4==0&&bytes.get(end+4..end+8)==Some(b"BIN\0")&&end.checked_add(8+bin_len)==Some(bytes.len())
}
#[cfg(test)]
mod glb_tests{
    use super::*;
    fn make(json:&str)->Vec<u8>{
        let mut chunk=json.as_bytes().to_vec();while chunk.len()%4!=0{chunk.push(b' ');}
        let mut bytes=b"glTF".to_vec();bytes.extend(2u32.to_le_bytes());bytes.extend(((20+chunk.len()) as u32).to_le_bytes());
        bytes.extend((chunk.len() as u32).to_le_bytes());bytes.extend(b"JSON");bytes.extend(chunk);bytes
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
    Assets { media_types: Vec<String>, max_count: u32 },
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

fn media_types(values: &[String]) -> bool {
    !values.is_empty() && values.len() <= 32
        && values.iter().all(|s| s.split_once('/').is_some_and(|(a,b)| id(a) && id(b)))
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
            Self::Assets { media_types: types, max_count } => (1..=16).contains(max_count) && media_types(types),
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
