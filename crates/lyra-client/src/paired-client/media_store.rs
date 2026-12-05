//! Owner-local, project-scoped image assets for guarded Work results.
//! This store is not a new filesystem capability: only already admitted
//! tool results are captured. The timeline holds references, not image bytes.
//! Model capability discovery and garbage collection remain separate.
//! Never evict referenced assets here.
use std::{fs,io::{self,Write},path::Path,sync::Mutex};
use base64::{Engine as _,engine::general_purpose::STANDARD};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest,Sha256};

const MAX_IMAGE_BYTES:usize=32*1024*1024;
const MAX_PROJECT_BYTES:u64=512*1024*1024;
const MAX_PROJECT_IMAGES:usize=4096;
const MAX_RESULT_IMAGES:usize=32;
static WRITE_LOCK:Mutex<()>=Mutex::new(());

#[derive(Debug,Clone,PartialEq,Eq,Serialize)]
pub(super) struct ImageAsset{
    id:String,
    mime_type:String,
    byte_size:usize,
}

fn invalid(message:&str)->io::Error{io::Error::other(message)}
fn hex_identity(value:&str,len:usize)->bool{
    value.len()==len&&value.bytes().all(|b|b.is_ascii_digit()||(b'a'..=b'f').contains(&b))
}
fn mime(bytes:&[u8])->Option<&'static str>{
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n"){Some("image/png")}
    else if bytes.starts_with(&[0xff,0xd8,0xff]){Some("image/jpeg")}
    else if bytes.starts_with(b"GIF87a")||bytes.starts_with(b"GIF89a"){Some("image/gif")}
    else if bytes.starts_with(b"RIFF")&&bytes.get(8..12)==Some(b"WEBP"){Some("image/webp")}
    else{None}
}
fn checked_file(path:&Path)->io::Result<fs::Metadata>{
    let metadata=fs::symlink_metadata(path)?;
    if !metadata.is_file()||metadata.file_type().is_symlink(){return Err(invalid("Unsafe media file"))}
    #[cfg(unix)]{
        use std::os::unix::fs::MetadataExt;
        if metadata.uid()!=unsafe{libc::geteuid()}||metadata.nlink()!=1||metadata.mode()&0o077!=0{
            return Err(invalid("Media file is not owner-private"));
        }
    }
    #[cfg(windows)]{
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes()&0x400!=0{return Err(invalid("Media reparse point refused"))}
    }
    Ok(metadata)
}
fn store(base:&Path,project:&str,declared:&str,encoded:&str)->io::Result<ImageAsset>{
    if !hex_identity(project,32)||encoded.len()>MAX_IMAGE_BYTES.div_ceil(3)*4{
        return Err(invalid("Invalid media scope or oversized image"));
    }
    let bytes=STANDARD.decode(encoded).map_err(|_|invalid("Invalid image base64"))?;
    if bytes.len()>MAX_IMAGE_BYTES||mime(&bytes)!=Some(declared){
        return Err(invalid("Invalid image signature or size"));
    }
    // Signatures are not a full decoder. The owner UI receives inert binary
    // data after integrity checks and lets the browser decode it as an image.
    let id=format!("{:x}",Sha256::digest(&bytes));
    let asset=ImageAsset{id:id.clone(),mime_type:declared.to_owned(),byte_size:bytes.len()};
    let _guard=WRITE_LOCK.lock().map_err(|_|invalid("Media store unavailable"))?;
    let root=crate::private_child(base,"media")?;
    let directory=crate::private_child(&root,project)?;
    let target=directory.join(&id);
    match checked_file(&target){
        Ok(existing)=>{
            if existing.len()!=bytes.len() as u64||fs::read(&target)?!=bytes{
                return Err(invalid("Media asset collision or corruption"));
            }
            return Ok(asset)
        }
        Err(e) if e.kind()==io::ErrorKind::NotFound=>{},
        Err(e)=>return Err(e),
    }
    let mut total=0u64;let mut count=0usize;
    for entry in fs::read_dir(&directory)?{
        let entry=entry?;
        // Unexpected files consume the same quota; do not silently delete
        // partial files from an earlier interrupted process.
        total=total.saturating_add(checked_file(&entry.path())?.len());
        count+=1;
        if count>=MAX_PROJECT_IMAGES||total.saturating_add(bytes.len() as u64)>MAX_PROJECT_BYTES{
            return Err(invalid("Project image storage quota reached"));
        }
    }
    let mut pending=tempfile::Builder::new().prefix(".pending-image-").tempfile_in(&directory)?;
    pending.write_all(&bytes)?;
    pending.as_file().sync_all()?;
    pending.persist_noclobber(&target).map_err(|e|e.error)?;
    Ok(asset)
}

/// Owner UI retrieval only; the queue must first verify an exact live or
/// saved task reference. Never expose a filesystem path or remote URL.
pub(crate) fn read_asset(base:&Path,project:&str,id:&str)->io::Result<(&'static str,Vec<u8>)>{
    use std::io::Read;
    if !hex_identity(project,32)||!hex_identity(id,64){return Err(invalid("Invalid image asset identity"))}
    let _guard=WRITE_LOCK.lock().map_err(|_|invalid("Media store unavailable"))?;
    let root=base.join("media");
    let directory=root.join(project);
    // Retrieval must not create missing directories.
    for path in [&root,&directory]{
        let metadata=fs::symlink_metadata(path)?;
        if !metadata.is_dir()||metadata.file_type().is_symlink(){return Err(invalid("Unsafe media directory"))}
        #[cfg(unix)]{
            use std::os::unix::fs::MetadataExt;
            if metadata.uid()!=unsafe{libc::geteuid()}||metadata.mode()&0o077!=0{return Err(invalid("Media directory is not owner-private"))}
        }
        #[cfg(windows)]{
            use std::os::windows::fs::MetadataExt;
            if metadata.file_attributes()&0x400!=0{return Err(invalid("Media directory reparse point refused"))}
        }
    }
    let path=directory.join(id);
    let meta=checked_file(&path)?;
    if meta.len()>MAX_IMAGE_BYTES as u64{return Err(invalid("Oversized image asset"))}
    let mut bytes=Vec::new();
    fs::File::open(&path)?.take(MAX_IMAGE_BYTES as u64+1).read_to_end(&mut bytes)?;
    if bytes.len() as u64!=meta.len()||format!("{:x}",Sha256::digest(&bytes))!=id{
        return Err(invalid("Image asset integrity check failed"))
    }
    let media=mime(&bytes).ok_or_else(||invalid("Invalid image signature"))?;
    Ok((media,bytes))
}

#[derive(Default)]
pub(super) struct Capture{
    pub assets:Vec<ImageAsset>,
    pub omitted:bool,
    pub model_omitted:usize,
}

/// Accept only the exact post-admission read/MCP envelope produced by
/// ProjectTools::pi_request. Never treat arbitrary text or URLs as files.
pub(super) fn capture(base:Option<&Path>,project:&str,name:&str,result:&Value)->Capture{
    let mut out=Capture::default();
    if result["ok"]!=true{return out}
    let mut add=|mime:Option<&str>,data:Option<&str>|{
        if out.assets.len()>=MAX_RESULT_IMAGES{
            out.omitted=true;return
        }
        match base.zip(mime).zip(data).and_then(|((base,mime),data)|store(base,project,mime,data).ok()){
            Some(asset)=>out.assets.push(asset),
            None=>out.omitted=true,
        }
    };
    if name=="read"&&result.get("image").is_some(){
        add(result["mime"].as_str(),result["image"].as_str());
    }else if name=="call_mcp_tool"{
        if let Some(images)=result["result"]["images"].as_array(){
            for image in images.iter().take(MAX_RESULT_IMAGES){
                add(image["mimeType"].as_str(),image["data"].as_str());
            }
            if images.len()>MAX_RESULT_IMAGES{out.omitted=true;}
        }
    }
    out
}


const MODEL_RESULT_BUDGET:usize=1536*1024;
const MODEL_METADATA_HEADROOM:usize=8192;

/// Capture original bytes before trimming the private Pi RPC. This is not
/// image resizing: oversized images remain available to the owner, and
/// the model is explicitly told that it has not received their pixels.
pub(super) fn prepare_visual_result(base:Option<&Path>,project:&str,name:&str,result:&mut Value)->io::Result<Capture>{
    use serde_json::json;
    if result["ok"]!=true||!matches!(name,"read"|"call_mcp_tool"){return Ok(Capture::default())}
    let mut captured=capture(base,project,name,result);
    if name=="read"{
        if result["image"].as_str().is_some_and(|data|data.len()>MODEL_RESULT_BUDGET-MODEL_METADATA_HEADROOM){
            let fields=result.as_object_mut().expect("guarded image result");
            if let Some(asset)=captured.assets.first(){fields.insert("image_asset_id".into(),json!(&asset.id));}
            captured.model_omitted=1;
            fields.remove("image");
            fields.remove("mime");
            fields.insert("image_omitted_from_model".into(),json!(true));
            fields.insert("text".into(),json!(if captured.assets.is_empty(){
                "Image exceeds the model transport budget; original could not be saved in Work. Use a smaller authorized image if needed."
            }else{
                "Original image saved in Work, but its pixels exceed the model transport budget and were not delivered. Use a smaller authorized preview if needed. Do not claim to have seen the image."
            }));
        }
        return Ok(captured)
    }
    let Some(payload)=result.get_mut("result").and_then(Value::as_object_mut)else{return Ok(captured)};
    // Remove image bytes before sizing the textual envelope. Keep the
    // order of admitted images; never convert their base64 into model text.
    let images=payload.remove("images").and_then(|v|match v{Value::Array(a)=>Some(a),_=>None}).unwrap_or_default();
    let original_count=images.len();
    let base_size=serde_json::to_vec(&result)?.len();
    if base_size>MODEL_RESULT_BUDGET-MODEL_METADATA_HEADROOM{
        let error=result["result"]["is_error"].clone();
        let server=result["server"].clone();
        let tool=result["name"].clone();
        *result=json!({"ok":true,"server":server,"name":tool,"result":{"is_error":error,"result_omitted":true,
            "note":"MCP call completed; non-image result exceeded the model transport budget. Do not replay."}});
    }
    let mut remaining=(MODEL_RESULT_BUDGET-MODEL_METADATA_HEADROOM).saturating_sub(serde_json::to_vec(&result)?.len());
    let mut delivered=Vec::new();
    for image in images{
        let Some(data)=image["data"].as_str()else{continue};
        // The MCP normalizer admits only base64 and the four raster MIME
        // types; its serialized overhead is safely below this allowance.
        let cost=data.len().saturating_add(256);
        if delivered.len()>=MAX_RESULT_IMAGES||cost>remaining{continue}
        remaining-=cost;
        delivered.push(image);
    }
    let omitted=original_count-delivered.len();
    let payload=result["result"].as_object_mut().expect("normalized MCP result");
    payload.insert("images".into(),json!(delivered));
    captured.model_omitted=omitted;
    if omitted>0{
        payload.insert("images_omitted_from_model".into(),json!(omitted));
        payload.insert("image_delivery_note".into(),json!(if captured.omitted{
            "Some images exceeded the model transport budget or could not be stored. Undelivered pixels were not seen. Do not replay this MCP call."
        }else{
            "Originals are saved in Work; some images exceeded the model transport budget. Undelivered pixels were not seen. Do not replay this MCP call."
        }));
    }
    Ok(captured)
}

#[cfg(test)]
mod tests{
    use super::*;
    use serde_json::json;
    // A real 1x1 PNG fixture. Capture validates the declared format and
    // exact bytes, without decoding untrusted pixels in the Client.
    const PNG:&str="iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII=";
    const PROJECT:&str="aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const OTHER:&str="bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    #[test]
    fn read_and_mcp_share_assets_without_inline_data_or_cross_project_dedup(){
        let base=tempfile::tempdir().unwrap();
        let read=json!({"ok":true,"image":PNG,"mime":"image/png"});
        let mcp=json!({"ok":true,"server":"godot","name":"capture","result":{"images":[{"mimeType":"image/png","data":PNG}]}});
        let a=capture(Some(base.path()),PROJECT,"read",&read);
        let b=capture(Some(base.path()),PROJECT,"call_mcp_tool",&mcp);
        assert!(!a.omitted&&!b.omitted);
        assert_eq!(a.assets.len(),1);
        assert_eq!(a.assets,b.assets);
        assert!(!serde_json::to_string(&a.assets).unwrap().contains(PNG));
        let path=base.path().join("media").join(PROJECT).join(&a.assets[0].id);
        assert_eq!(fs::read(path).unwrap(),STANDARD.decode(PNG).unwrap());
        assert_eq!(fs::read_dir(base.path().join("media").join(PROJECT)).unwrap().count(),1);
        let c=capture(Some(base.path()),OTHER,"read",&read);
        assert_eq!(a.assets,c.assets);
        assert!(base.path().join("media").join(OTHER).join(&c.assets[0].id).is_file());
    }
    #[test]
    fn rejects_invalid_scope_format_and_malformed_data_without_replay(){
        let base=tempfile::tempdir().unwrap();
        assert!(store(base.path(),"../outside","image/png",PNG).is_err());
        assert!(store(base.path(),PROJECT,"image/jpeg",PNG).is_err());
        assert!(store(base.path(),PROJECT,"image/png","not base64").is_err());
        let result=json!({"ok":true,"result":{"images":[{"mimeType":"image/png","data":PNG},{"mimeType":"image/png","data":"bad"}]}});
        let capture=capture(Some(base.path()),PROJECT,"call_mcp_tool",&result);
        assert_eq!(capture.assets.len(),1);
        assert!(capture.omitted);
        assert_eq!(result["result"]["images"][0]["data"],PNG);
    }
    #[test]
    fn large_original_is_saved_before_model_budget_is_applied(){
        let base=tempfile::tempdir().unwrap();
        let mut bytes=STANDARD.decode(PNG).unwrap();
        bytes.resize(2*1024*1024,0);
        let encoded=STANDARD.encode(&bytes);
        let mut result=json!({"ok":true,"image":encoded,"mime":"image/png"});
        let capture=prepare_visual_result(Some(base.path()),PROJECT,"read",&mut result).unwrap();
        assert_eq!(capture.assets.len(),1);
        assert!(result["image"].is_null());
        assert_eq!(result["image_omitted_from_model"],true);
        assert_eq!(capture.model_omitted,1);
        assert!(result["text"].as_str().unwrap().contains("not delivered"));
        assert_eq!(read_asset(base.path(),PROJECT,&capture.assets[0].id).unwrap().1,bytes);
    }
    #[test]
    fn mcp_large_and_small_images_keep_originals_and_deliver_only_fitting_pixels(){
        let base=tempfile::tempdir().unwrap();
        let mut bytes=STANDARD.decode(PNG).unwrap();
        bytes.resize(2*1024*1024,0);
        let mut result=json!({"ok":true,"server":"godot","name":"capture","result":{"is_error":false,"text":["frame"],"images":[
            {"mimeType":"image/png","data":STANDARD.encode(&bytes)},{"mimeType":"image/png","data":PNG}
        ]}});
        let capture=prepare_visual_result(Some(base.path()),PROJECT,"call_mcp_tool",&mut result).unwrap();
        assert_eq!(capture.assets.len(),2);
        assert_eq!(result["result"]["images"].as_array().unwrap().len(),1);
        assert_eq!(result["result"]["images"][0]["data"],PNG);
        assert_eq!(result["result"]["images_omitted_from_model"],1);
        assert_eq!(capture.model_omitted,1);
        assert_eq!(result["result"]["text"],json!(["frame"]));
        assert!(serde_json::to_vec(&result).unwrap().len()<MODEL_RESULT_BUDGET);
    }
    #[test]
    fn oversized_mcp_text_is_bounded_without_replaying(){
        let mut result=json!({"ok":true,"server":"test","name":"read","result":{"is_error":false,"text":["x".repeat(2*1024*1024)],"images":[]}});
        prepare_visual_result(None,PROJECT,"call_mcp_tool",&mut result).unwrap();
        assert_eq!(result["ok"],true);
        assert_eq!(result["result"]["result_omitted"],true);
        assert!(serde_json::to_vec(&result).unwrap().len()<MODEL_RESULT_BUDGET);
    }
    #[test]
    fn owner_asset_read_checks_scope_identity_and_integrity(){
        let base=tempfile::tempdir().unwrap();
        let a=store(base.path(),PROJECT,"image/png",PNG).unwrap();
        assert_eq!(read_asset(base.path(),PROJECT,&a.id).unwrap(),("image/png",STANDARD.decode(PNG).unwrap()));
        assert!(read_asset(base.path(),OTHER,&a.id).is_err());
        assert!(read_asset(base.path(),PROJECT,"../outside").is_err());
        fs::write(base.path().join("media").join(PROJECT).join(&a.id),b"corrupt").unwrap();
        assert!(read_asset(base.path(),PROJECT,&a.id).is_err());
    }
    #[test]
    fn does_not_overwrite_existing_corrupt_asset(){
        let base=tempfile::tempdir().unwrap();
        let a=store(base.path(),PROJECT,"image/png",PNG).unwrap();
        let path=base.path().join("media").join(PROJECT).join(a.id);
        fs::write(&path,b"corrupt").unwrap();
        assert!(store(base.path(),PROJECT,"image/png",PNG).is_err());
        assert_eq!(fs::read(path).unwrap(),b"corrupt");
    }
    #[cfg(unix)]
    #[test]
    fn refuses_linked_asset(){
        use std::os::unix::fs::symlink;
        let base=tempfile::tempdir().unwrap();
        let a=store(base.path(),PROJECT,"image/png",PNG).unwrap();
        let path=base.path().join("media").join(PROJECT).join(a.id);
        fs::remove_file(&path).unwrap();
        let outside=base.path().join("outside");
        fs::write(&outside,b"keep").unwrap();
        symlink(&outside,&path).unwrap();
        assert!(store(base.path(),PROJECT,"image/png",PNG).is_err());
        assert_eq!(fs::read(outside).unwrap(),b"keep");
    }
}
