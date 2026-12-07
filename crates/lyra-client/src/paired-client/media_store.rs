//! Owner-local, project-scoped image assets for guarded Work results.
//! This store is not a new filesystem capability: only already admitted
//! tool results are captured. The timeline holds references, not image bytes.
//! Model capability discovery and garbage collection remain separate.
//! Never evict referenced assets here.
use std::{collections::{BTreeMap,BTreeSet},fs,io::{self,Read,Seek,SeekFrom,Write},path::{Path,PathBuf},sync::Mutex,time::{Duration,SystemTime}};
use base64::{Engine as _,engine::general_purpose::STANDARD};
use serde::{Deserialize,Serialize};
use serde_json::Value;
use sha2::{Digest,Sha256};

const MAX_IMAGE_BYTES:usize=lyra_protocol::generation::ARTIFACT_MAX_PREVIEW;
const MAX_PROJECT_BYTES:u64=512*1024*1024;
const MAX_PROJECT_IMAGES:usize=4096;
const MAX_RESULT_IMAGES:usize=32;
static WRITE_LOCK:Mutex<()>=Mutex::new(());

#[derive(Debug,Clone,PartialEq,Eq,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ImageAsset{
    id:String,
    mime_type:String,
    byte_size:usize,
}

impl ImageAsset{
    pub(crate) fn id(&self)->&str{&self.id}
    pub(crate) fn byte_size(&self)->usize{self.byte_size}
    pub(crate) fn media_type(&self)->&str{&self.mime_type}
    pub(crate) fn valid(&self)->bool{
        hex_identity(&self.id,64)&&matches!(self.mime_type.as_str(),"image/png"|"image/jpeg"|"image/webp"|"image/gif")&&(1..=MAX_IMAGE_BYTES).contains(&self.byte_size)
    }
}
#[derive(Debug,Clone,PartialEq,Eq,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FileAsset{
    id:String,
    mime_type:String,
    byte_size:usize,
    // Legacy GLB manifests had no extension.
    #[serde(default,skip_serializing_if="Option::is_none")]
    extension:Option<String>,
}
impl FileAsset{
    pub(crate) fn id(&self)->&str{&self.id}
    pub(crate) fn media_type(&self)->&str{&self.mime_type}
    pub(crate) fn byte_size(&self)->usize{self.byte_size}
    pub(crate) fn extension(&self)->&str{self.extension.as_deref().or_else(||lyra_protocol::generation::legacy_artifact_extension(&self.mime_type)).unwrap_or("")}
    pub(crate) fn valid(&self)->bool{hex_identity(self.id(),64)&&self.mime_type!="image/png"&&lyra_protocol::generation::artifact_format(&self.mime_type,self.extension())&&lyra_protocol::generation::artifact_size_valid(&self.mime_type,self.byte_size)}
}
pub(crate) fn save_generated_file(base:&Path,project:&str,media:&str,extension:&str,bytes:&[u8])->io::Result<FileAsset>{
    if media=="image/png"||!lyra_protocol::generation::artifact_format(media,extension)||!lyra_protocol::generation::valid_artifact_bytes(media,bytes){return Err(invalid("Invalid generated file"));}
    let stored=store_generated_bytes(base,project,media,bytes)?;
    Ok(FileAsset{id:stored.id,mime_type:stored.mime_type,byte_size:stored.byte_size,extension:Some(extension.into())})
}
#[cfg(test)]
pub(crate) fn read_generated_file(base:&Path,project:&str,asset:&FileAsset)->io::Result<Vec<u8>>{
    if !asset.valid(){return Err(invalid("Invalid saved file manifest"));}
    let mut bytes=Vec::new();
    open_generation_blob(base,project,asset.id(),asset.media_type(),asset.extension(),asset.byte_size())?.read_to_end(&mut bytes)?;
    if bytes.len()!=asset.byte_size||!lyra_protocol::generation::valid_artifact_bytes(asset.media_type(),&bytes){return Err(invalid("Invalid saved artifact bytes"));}
    Ok(bytes)
}
pub(crate) fn mark_files(refs:&mut MediaReferences,project:&str,files:&[FileAsset])->io::Result<()>{
    if !hex_identity(project,32)||files.iter().any(|a|!a.valid()){return Err(invalid("Invalid saved file references"));}
    refs.entry(project.to_owned()).or_default().extend(files.iter().map(|a|a.id().to_owned()));
    Ok(())
}
pub(crate) fn validate_delegated_images(assets:&[ImageAsset])->io::Result<()>{
    let mut ids=std::collections::BTreeSet::new();
    if assets.len()>MAX_ATTACHMENTS||assets.iter().any(|a|!a.valid()||!ids.insert(a.id()))||
        assets.iter().map(|a|a.byte_size).sum::<usize>()>MAX_ATTACHMENT_BYTES{
        return Err(invalid("Invalid, duplicated or oversized delegated image manifest"))
    }
    Ok(())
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
/// Quality chosen by the owner for a tool-free Chat message.
#[derive(Clone,Copy,Debug,Default,PartialEq,Eq,Serialize,Deserialize)]
#[serde(rename_all="snake_case")]
pub(crate) enum ChatImageQuality{
    #[default] Preview, High, Original,
}
impl ChatImageQuality{
    pub(crate) fn as_str(self)->&'static str{match self{Self::Preview=>"preview",Self::High=>"high",Self::Original=>"original"}}
    pub(crate) fn max_encoded(self)->usize{match self{Self::Preview=>512*1024,Self::High=>2*1024*1024,Self::Original=>4*1024*1024}}
}
/// Reject originals above the existing per-image / aggregate model budget
/// before accepting a Chat turn. Never silently replace Original with Preview.
pub(crate) fn validate_chat_quality(assets:&[ImageAsset],quality:ChatImageQuality)->io::Result<()>{
    if quality==ChatImageQuality::Original{
        let sizes=assets.iter().map(|a|a.byte_size.div_ceil(3)*4);
        if sizes.clone().any(|size|size>quality.max_encoded())||sizes.sum::<usize>()>8*1024*1024{
            return Err(invalid("Original image exceeds Chat delivery budget; choose High or fewer images"))
        }
    }
    Ok(())
}
pub(crate) fn chat_prompt_images(base:&Path,project:&str,assets:&[ImageAsset])->io::Result<Vec<Value>>{
    if assets.len()>MAX_ATTACHMENTS{return Err(invalid("Too many Chat images"))}
    assets.iter().map(|asset|{
        let (media,bytes)=read_asset(base,project,asset.id())?;
        if media!=asset.mime_type||bytes.len()!=asset.byte_size{return Err(invalid("Saved attachment manifest changed"))}
        Ok(serde_json::json!({"type":"image","data":STANDARD.encode(bytes),"mimeType":media}))
    }).collect()
}
pub(crate) const MAX_ATTACHMENTS:usize=4;
pub(crate) const MAX_ATTACHMENT_BYTES:usize=32*1024*1024;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UserImage{
    mime_type:String,
    data:String,
}

impl UserImage{
    pub(crate) fn from_original_bytes(bytes:&[u8])->io::Result<Self>{
        if bytes.len()>MAX_ATTACHMENT_BYTES{return Err(invalid("Image attachment too large"))}
        let media=mime(bytes).ok_or_else(||invalid("Unsupported raster image"))?;
        Ok(Self{mime_type:media.to_owned(),data:STANDARD.encode(bytes)})
    }
}

/// Compute the manifest without touching storage, so a duplicate request
/// can be checked against its exact previously accepted attachments.
pub(crate) fn attachment_manifest(images:&[UserImage])->io::Result<Vec<ImageAsset>>{
    if images.len()>MAX_ATTACHMENTS{return Err(invalid("Too many image attachments"))}
    let mut total=0usize;
    let mut assets=Vec::with_capacity(images.len());
    for image in images{
        if image.data.len()>MAX_ATTACHMENT_BYTES.div_ceil(3)*4{return Err(invalid("Image attachment too large"))}
        let bytes=STANDARD.decode(&image.data).map_err(|_|invalid("Invalid attachment base64"))?;
        total=total.saturating_add(bytes.len());
        if total>MAX_ATTACHMENT_BYTES||mime(&bytes)!=Some(image.mime_type.as_str()){
            return Err(invalid("Invalid image attachment format or total size"))
        }
        assets.push(ImageAsset{id:format!("{:x}",Sha256::digest(&bytes)),mime_type:image.mime_type.clone(),byte_size:bytes.len()});
    }
    Ok(assets)
}
pub(crate) fn save_attachments(base:&Path,project:&str,images:&[UserImage])->io::Result<()>{
    // Validate the entire batch before storing anything. A failed disk write
    // can leave an unreferenced blob, never an admitted partial message.
    attachment_manifest(images)?;
    for image in images{store(base,project,&image.mime_type,&image.data)?;}
    Ok(())
}

fn store(base:&Path,project:&str,declared:&str,encoded:&str)->io::Result<ImageAsset>{
    if !hex_identity(project,32)||encoded.len()>MAX_IMAGE_BYTES.div_ceil(3)*4{
        return Err(invalid("Invalid media scope or oversized image"));
    }
    let bytes=STANDARD.decode(encoded).map_err(|_|invalid("Invalid image base64"))?;
    store_bytes(base,project,declared,&bytes)
}

pub(crate) fn save_generated_image(base:&Path,project:&str,bytes:&[u8])->io::Result<ImageAsset>{
    store_bytes(base,project,"image/png",bytes)
}

fn store_bytes(base:&Path,project:&str,declared:&str,bytes:&[u8])->io::Result<ImageAsset>{
    if !hex_identity(project,32)||bytes.len()>MAX_IMAGE_BYTES||mime(bytes)!=Some(declared){
        return Err(invalid("Invalid image signature or size"));
    }
    store_generated_bytes(base,project,declared,bytes)
}
fn store_generated_bytes(base:&Path,project:&str,declared:&str,bytes:&[u8])->io::Result<ImageAsset>{
    if !hex_identity(project,32)||bytes.len()>MAX_IMAGE_BYTES{return Err(invalid("Invalid generated asset scope or size"));}
    // Signatures are not a full decoder. The owner UI receives inert binary
    // data after integrity checks and lets the browser decode it as an image.
    let id=format!("{:x}",Sha256::digest(bytes));
    let asset=ImageAsset{id:id.clone(),mime_type:declared.to_owned(),byte_size:bytes.len()};
    let _guard=WRITE_LOCK.lock().map_err(|_|invalid("Media store unavailable"))?;
    let root=crate::private_child(base,"media")?;
    let directory=crate::private_child(&root,project)?;
    let target=directory.join(&id);
    match checked_file(&target){
        Ok(existing)=>{
            if existing.len()!=bytes.len() as u64||fs::read(&target)?.as_slice()!=bytes{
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
    pending.write_all(bytes)?;
    pending.as_file().sync_all()?;
    pending.persist_noclobber(&target).map_err(|e|e.error)?;
    Ok(asset)
}

/// A download is an inert, quota-accounted pending file, not yet a
/// generation receipt. The only publication path is a verified commit.
pub(crate) enum GeneratedAsset{Image(ImageAsset),File(FileAsset)}
impl GeneratedAsset{
    fn new(id:&str,media:&str,extension:&str,byte_size:usize)->Self{
        if media=="image/png"{
            Self::Image(ImageAsset{id:id.into(),mime_type:media.into(),byte_size})
        }else{
            Self::File(FileAsset{id:id.into(),mime_type:media.into(),byte_size,extension:Some(extension.into())})
        }
    }
}
const GENERATION_PENDING_PREFIX:&str=".pending-generation-";
const GENERATION_PENDING_RANDOM:usize=16;
fn generation_pending_name(name:&str)->bool{
    name.strip_prefix(GENERATION_PENDING_PREFIX).is_some_and(|s|s.len()==GENERATION_PENDING_RANDOM&&s.bytes().all(|b|b.is_ascii_alphanumeric()))
}
pub(crate) enum GenerationDownload{Existing(GeneratedAsset),Pending(PendingGeneration)}
pub(crate) struct PendingGeneration{
    pending:tempfile::NamedTempFile,
    target:PathBuf,
    id:String,
    media:String,
    extension:String,
    byte_size:usize,
}
impl PendingGeneration{
    pub(crate) fn file(&self)->io::Result<fs::File>{self.pending.as_file().try_clone()}
    pub(crate) fn commit(mut self)->io::Result<GeneratedAsset>{
        // Re-read the completed file before making it visible to history.
        verify_generation_file(self.pending.as_file_mut(),&self.id,&self.media,self.byte_size)?;
        self.pending.as_file().sync_all()?;
        let _guard=WRITE_LOCK.lock().map_err(|_|invalid("Media store unavailable"))?;
        match checked_file(&self.target){
            Ok(_)=>{
                let mut existing=fs::File::open(&self.target)?;
                verify_generation_file(&mut existing,&self.id,&self.media,self.byte_size)?;
            }
            Err(e) if e.kind()==io::ErrorKind::NotFound=>{
                self.pending.persist_noclobber(&self.target).map_err(|e|e.error)?;
            }
            Err(e)=>return Err(e),
        }
        Ok(GeneratedAsset::new(&self.id,&self.media,&self.extension,self.byte_size))
    }
}
pub(crate) fn begin_generation_download(base:&Path,project:&str,id:&str,media:&str,extension:&str,byte_size:usize)->io::Result<GenerationDownload>{
    if !hex_identity(project,32)||!hex_identity(id,64)||!lyra_protocol::generation::artifact_format(media,extension)||!lyra_protocol::generation::artifact_size_valid(media,byte_size){
        return Err(invalid("Invalid download manifest"));
    }
    let _guard=WRITE_LOCK.lock().map_err(|_|invalid("Media store unavailable"))?;
    let root=crate::private_child(base,"media")?;
    let directory=crate::private_child(&root,project)?;
    let target=directory.join(id);
    match checked_file(&target){
        Ok(_)=>{
            let mut file=fs::File::open(&target)?;
            verify_generation_file(&mut file,id,media,byte_size)?;
            return Ok(GenerationDownload::Existing(GeneratedAsset::new(id,media,extension,byte_size)));
        }
        Err(e) if e.kind()==io::ErrorKind::NotFound=>{},
        Err(e)=>return Err(e),
    }
    let mut total=byte_size as u64;let mut count=1usize;
    for entry in fs::read_dir(&directory)?{
        total=total.saturating_add(checked_file(&entry?.path())?.len());count+=1;
        if count>MAX_PROJECT_IMAGES||total>MAX_PROJECT_BYTES{return Err(invalid("Project media storage quota reached"));}
    }
    let pending=tempfile::Builder::new().prefix(GENERATION_PENDING_PREFIX).rand_bytes(GENERATION_PENDING_RANDOM).tempfile_in(&directory)?;
    // Reserve logical quota immediately, including concurrent downloads.
    // The filesystem may allocate physical blocks only when written.
    pending.as_file().set_len(byte_size as u64)?;
    Ok(GenerationDownload::Pending(PendingGeneration{pending,target,id:id.into(),media:media.into(),extension:extension.into(),byte_size}))
}

/// Store an owner edit from a bounded temporary file through the same
/// verified, quota-accounted, no-clobber publication as remote results.
pub(crate) fn save_staged_generation(base:&Path,project:&str,id:&str,media:&str,extension:&str,size:usize,source:&mut fs::File)->io::Result<GeneratedAsset>{
    verify_generation_file(source,id,media,size)?;
    match begin_generation_download(base,project,id,media,extension,size)?{
        GenerationDownload::Existing(asset)=>Ok(asset),
        GenerationDownload::Pending(pending)=>{
            let mut writer=pending.file()?;
            let copied=io::copy(&mut source.take(size as u64+1),&mut writer)?;
            if copied!=size as u64{return Err(invalid("Edited artifact size changed"));}
            writer.flush()?;drop(writer);
            pending.commit()
        }
    }
}

#[derive(Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PortableImage{asset:ImageAsset,data:String}

fn portable_refs(assets:Vec<ImageAsset>)->io::Result<std::collections::BTreeMap<String,ImageAsset>>{
    let mut refs=std::collections::BTreeMap::new();
    for asset in assets{
        if !asset.valid(){return Err(invalid("Invalid portable image reference"))}
        if let Some(previous)=refs.insert(asset.id.clone(),asset.clone()){
            if previous!=asset{return Err(invalid("Conflicting portable image references"))}
        }
    }
    if refs.len()>MAX_PROJECT_IMAGES{return Err(invalid("Too many portable images"))}
    Ok(refs)
}
pub(crate) fn export_portable(base:&Path,project:&str,assets:Vec<ImageAsset>,remaining:&mut usize)->io::Result<Vec<PortableImage>>{
    let mut result=Vec::new();
    for asset in portable_refs(assets)?.into_values(){
        *remaining=remaining.checked_sub(asset.byte_size).ok_or_else(||invalid("Project history images exceed archive limit"))?;
        let (kind,bytes)=read_asset(base,project,asset.id())?;
        if kind!=asset.mime_type||bytes.len()!=asset.byte_size{return Err(invalid("Image reference does not match stored bytes"))}
        result.push(PortableImage{asset,data:STANDARD.encode(bytes)});
    }
    Ok(result)
}
pub(crate) fn validate_portable(images:&[PortableImage],assets:Vec<ImageAsset>,remaining:&mut usize)->io::Result<()>{
    let mut refs=portable_refs(assets)?;
    if images.len()!=refs.len(){return Err(invalid("Missing or unexpected portable images"))}
    for image in images{
        let a=&image.asset;
        if refs.remove(a.id()).as_ref()!=Some(a)||image.data.len()>MAX_IMAGE_BYTES.div_ceil(3)*4{return Err(invalid("Invalid or duplicate portable image"))}
        *remaining=remaining.checked_sub(a.byte_size).ok_or_else(||invalid("Project history images exceed archive limit"))?;
        let bytes=STANDARD.decode(&image.data).map_err(|_|invalid("Invalid portable image encoding"))?;
        if bytes.len()!=a.byte_size||mime(&bytes)!=Some(a.mime_type.as_str())||format!("{:x}",Sha256::digest(&bytes))!=a.id{return Err(invalid("Portable image integrity check failed"))}
    }
    Ok(())
}
pub(crate) fn import_portable(base:&Path,project:&str,images:Vec<PortableImage>)->io::Result<()>{
    for image in images{
        let stored=store(base,project,&image.asset.mime_type,&image.data)?;
        if stored!=image.asset{return Err(invalid("Portable image changed during restore"))}
    }
    Ok(())
}

/// Owner UI retrieval only; the queue must first verify an exact live or
/// saved task reference. Never expose a filesystem path or remote URL.
fn checked_directory(path:&Path)->io::Result<()>{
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
    Ok(())
}
pub(crate) fn read_asset(base:&Path,project:&str,id:&str)->io::Result<(&'static str,Vec<u8>)>{
    let result=match read_asset_at(base,project,id){
        Err(e) if e.kind()==io::ErrorKind::NotFound=>{
            // Old Chat versions saved originals under projects/media.
            let legacy=base.join("projects");
            checked_directory(&legacy)?;
            read_asset_at(&legacy,project,id)
        },
        result=>result,
    }?;
     Ok(result)
}
fn read_asset_at(base:&Path,project:&str,id:&str)->io::Result<(&'static str,Vec<u8>)>{
    let bytes=read_blob_at(base,project,id)?;
    let media=mime(&bytes).ok_or_else(||invalid("Invalid image signature"))?;
    Ok((media,bytes))
}
/// Open only a manifest-owned, private blob, with no arbitrary path input.
fn open_blob_at(base:&Path,project:&str,id:&str)->io::Result<fs::File>{
    if !hex_identity(project,32)||!hex_identity(id,64){return Err(invalid("Invalid image asset identity"))}
    let _guard=WRITE_LOCK.lock().map_err(|_|invalid("Media store unavailable"))?;
    let root=base.join("media");
    let directory=root.join(project);
    // Retrieval must not create missing directories.
    for path in [&root,&directory]{checked_directory(path)?;}
    let path=directory.join(id);
    let meta=checked_file(&path)?;
    if meta.len()>lyra_protocol::generation::ARTIFACT_MAX_FILE as u64{return Err(invalid("Oversized media asset"))}
    let file=fs::File::open(&path)?;
    if file.metadata()?.len()!=meta.len(){return Err(invalid("Media asset changed while opening"));}
    Ok(file)
}
fn read_blob_at(base:&Path,project:&str,id:&str)->io::Result<Vec<u8>>{
    let file=open_blob_at(base,project,id)?;
    let len=file.metadata()?.len();
    if len>MAX_IMAGE_BYTES as u64{return Err(invalid("Oversized buffered image asset"));}
    let mut bytes=Vec::new();
    file.take(MAX_IMAGE_BYTES as u64+1).read_to_end(&mut bytes)?;
    if bytes.len() as u64!=len||format!("{:x}",Sha256::digest(&bytes))!=id{
        return Err(invalid("Image asset integrity check failed"))
    }
    Ok(bytes)
}
/// Verify a generation blob without allocating its entire payload. The
/// returned handle is rewound and remains pinned for the upload.
pub(crate) fn open_generation_blob(base:&Path,project:&str,id:&str,media:&str,extension:&str,byte_size:usize)->io::Result<fs::File>{
    if !lyra_protocol::generation::artifact_format(media,extension)||!lyra_protocol::generation::artifact_size_valid(media,byte_size){return Err(invalid("Invalid generated asset manifest"));}
    let mut file=match open_blob_at(base,project,id){
        Err(e) if e.kind()==io::ErrorKind::NotFound&&media=="image/png"=>{
            let legacy=base.join("projects");checked_directory(&legacy)?;
            open_blob_at(&legacy,project,id)?
        }
        result=>result?,
    };
    verify_generation_file(&mut file,id,media,byte_size)?;
    Ok(file)
}
pub(crate) fn verify_generation_file(file:&mut fs::File,id:&str,media:&str,byte_size:usize)->io::Result<()>{
    if file.metadata()?.len()!=byte_size as u64||!lyra_protocol::generation::artifact_size_valid(media,byte_size)||!hex_identity(id,64){return Err(invalid("Generated asset length or identity mismatch"));}
    file.seek(SeekFrom::Start(0))?;
    if media=="image/png"{
        let mut header=[0u8;8];file.read_exact(&mut header)?;
        if mime(&header)!=Some("image/png"){return Err(invalid("Invalid generated PNG"));}
    }else if media==lyra_protocol::generation::GLB_MEDIA_TYPE&&!lyra_protocol::generation::valid_glb_reader(&mut *file,byte_size as u64){
        return Err(invalid("Invalid generated GLB"));
    }
    file.seek(SeekFrom::Start(0))?;
    let mut digest=Sha256::new();
    let mut buffer=vec![0u8;lyra_protocol::client_link::GENERATION_CHUNK_BYTES];
    let mut count=0usize;
    loop{
        let n=file.read(&mut buffer)?;
        if n==0{break;}
        count=count.checked_add(n).filter(|n|*n<=byte_size).ok_or_else(||invalid("Generated asset length changed"))?;
        digest.update(&buffer[..n]);
    }
    if count!=byte_size||format!("{:x}",digest.finalize())!=id{return Err(invalid("Generated asset integrity check failed"));}
    file.seek(SeekFrom::Start(0))?;
    Ok(())
}

/// Collect only at startup while Client owns its process-wide lock,
/// before workers or HTTP handlers can create references.
pub(crate) type MediaReferences=BTreeMap<String,BTreeSet<String>>;
pub(crate) fn mark_assets(refs:&mut MediaReferences,project:&str,assets:&[ImageAsset])->io::Result<()>{
    if !hex_identity(project,32)||assets.iter().any(|a|!a.valid()){return Err(invalid("Invalid saved media reference; cleanup refused"))}
    refs.entry(project.to_owned()).or_default().extend(assets.iter().map(|a|a.id.clone()));
    Ok(())
}
pub(crate) fn mark_json_assets(refs:&mut MediaReferences,project:&str,assets:Option<&Value>)->io::Result<()>{
    if let Some(assets)=assets{
        let assets:Vec<ImageAsset>=serde_json::from_value(assets.clone()).map_err(|_|invalid("Invalid saved media manifest; cleanup refused"))?;
        mark_assets(refs,project,&assets)?;
    }
    Ok(())
}
pub(crate) fn mark_tool_images(refs:&mut MediaReferences,project:&str,rows:&[Value])->io::Result<()>{
    for row in rows{mark_json_assets(refs,project,row.get("image_assets"))?;}
    Ok(())
}
const ORPHAN_GRACE:Duration=Duration::from_secs(24*60*60);
struct OrphanCandidate{project:String,id:String,path:PathBuf,bytes:u64}
#[derive(Default,Debug,PartialEq,Eq)]
pub(crate) struct CleanupReport{pub removed:usize,pub bytes:u64}
fn candidates_at(base:&Path,now:SystemTime,out:&mut Vec<OrphanCandidate>)->io::Result<()>{
    let root=base.join("media");
    match checked_directory(&root){
        Ok(())=>{},
        Err(e) if e.kind()==io::ErrorKind::NotFound=>return Ok(()),
        Err(e)=>return Err(e),
    }
    for entry in fs::read_dir(&root)?{
        let entry=entry?;
        let project=entry.file_name().to_string_lossy().into_owned();
        if !hex_identity(&project,32){continue}
        checked_directory(&entry.path())?;
        for file in fs::read_dir(entry.path())?{
            let file=file?;
            let id=file.file_name().to_string_lossy().into_owned();
            // Only our content-addressed blobs or strictly recognized
            // interrupted generation downloads are eligible for cleanup.
            // Startup owns the process lock; no pending download is live.
            if !hex_identity(&id,64)&&!generation_pending_name(&id){continue}
            let meta=checked_file(&file.path())?;
            if now.duration_since(meta.modified()?).is_ok_and(|age|age>=ORPHAN_GRACE){
                out.push(OrphanCandidate{project:project.clone(),id,path:file.path(),bytes:meta.len()});
            }
        }
    }
    Ok(())
}
pub(crate) fn prune_at_startup(base:&Path,now:SystemTime,collect:impl FnOnce(&BTreeSet<String>)->io::Result<MediaReferences>)->io::Result<CleanupReport>{
    let _guard=WRITE_LOCK.lock().map_err(|_|invalid("Media store unavailable"))?;
    let mut candidates=Vec::new();
    candidates_at(base,now,&mut candidates)?;
    let legacy=base.join("projects");
    match checked_directory(&legacy){
        Ok(())=>candidates_at(&legacy,now,&mut candidates)?,
        Err(e) if e.kind()==io::ErrorKind::NotFound=>{},
        Err(e)=>return Err(e),
    }
    if candidates.is_empty(){return Ok(CleanupReport::default())}
    let projects=candidates.iter().map(|c|c.project.clone()).collect();
    // Complete marking before deleting even one file. Errors in any
    // authoritative history mean no sweep, not an empty reference set.
    let refs=collect(&projects)?;
    let mut report=CleanupReport::default();
    for candidate in candidates{
        if refs.get(&candidate.project).is_some_and(|ids|ids.contains(&candidate.id)){continue}
        let meta=checked_file(&candidate.path)?;
        if meta.len()!=candidate.bytes||!now.duration_since(meta.modified()?).is_ok_and(|age|age>=ORPHAN_GRACE){continue}
        fs::remove_file(&candidate.path)?;
        report.removed+=1;
        report.bytes=report.bytes.saturating_add(candidate.bytes);
    }
    Ok(report)
}

#[derive(Default)]
pub(super) struct Capture{
    pub assets:Vec<ImageAsset>,
    // Positional references: a failed capture must not shift later IDs.
    sources:Vec<Option<ImageAsset>>,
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
            Some(asset)=>{out.sources.push(Some(asset.clone()));out.assets.push(asset);},
            None=>{out.sources.push(None);out.omitted=true;},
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


const MODEL_TEXT_BUDGET:usize=1024*1024;
/// The large payload remains on the private Client -> Pi pipe; the trusted
/// extension resizes before returning image blocks to the agent or provider.
pub(super) const VISUAL_RPC_LIMIT:usize=49*1024*1024;
pub(super) fn prepare_visual_result(base:Option<&Path>,project:&str,name:&str,result:&mut Value)->io::Result<Capture>{
    use serde_json::json;
    if result["ok"]!=true||!matches!(name,"read"|"call_mcp_tool"){return Ok(Capture::default())}
    let mut captured=capture(base,project,name,result);
    if name=="read"{
        if result["image"].is_string(){
            result["lyra_image_id"]=json!(captured.sources.first().and_then(|a|a.as_ref()).map(|a|a.id.as_str()));
            result["lyra_quality"]=json!("preview");
        }
        return Ok(captured)
    }
    let Some(payload)=result.get_mut("result").and_then(Value::as_object_mut)else{return Ok(captured)};
    let images=payload.remove("images").and_then(|v|match v{Value::Array(a)=>Some(a),_=>None}).unwrap_or_default();
    let original_count=images.len();
    if serde_json::to_vec(&result)?.len()>MODEL_TEXT_BUDGET{
        let error=result["result"]["is_error"].clone();
        let server=result["server"].clone();
        let tool=result["name"].clone();
        *result=json!({"ok":true,"server":server,"name":tool,"result":{"is_error":error,"result_omitted":true,
            "note":"MCP call completed; non-image result exceeded the model transport budget. Do not replay."}});
    }
    let mut admitted=Vec::new();
    for (index,mut image) in images.into_iter().take(MAX_RESULT_IMAGES).enumerate(){
        if !image["data"].is_string(){continue}
        image["lyra_image_id"]=json!(captured.sources.get(index).and_then(|a|a.as_ref()).map(|a|a.id.as_str()));
        admitted.push(image);
    }
    captured.model_omitted=original_count-admitted.len();
    let payload=result["result"].as_object_mut().expect("normalized MCP result");
    payload.insert("images".into(),json!(admitted));
    if captured.model_omitted>0{
        payload.insert("images_omitted_from_model".into(),json!(captured.model_omitted));
    }
    Ok(captured)
}

pub(crate) fn quality_request(args:&Value)->Option<(&str,&str)>{
    let fields=args.as_object()?;
    if fields.keys().any(|k|!matches!(k.as_str(),"image_id"|"quality"|"region")){return None}
    let id=args["image_id"].as_str().filter(|id|hex_identity(id,64))?;
    let quality=args["quality"].as_str().filter(|s|matches!(*s,"preview"|"high"|"original"))?;
    if let Some(region)=fields.get("region"){
        if quality!="original"||!valid_image_region(region){return None}
    }
    Some((id,quality))
}

/// Pixel rectangle in the original raster, never a path or a normalized
/// coordinate. Keep a single request bounded even before decoding.
fn valid_image_region(region:&Value)->bool{
    let Some(fields)=region.as_object()else{return false};
    if fields.len()!=4||fields.keys().any(|k|!matches!(k.as_str(),"x"|"y"|"width"|"height")){return false}
    let Some(x)=region["x"].as_u64()else{return false};
    let Some(y)=region["y"].as_u64()else{return false};
    let Some(w)=region["width"].as_u64()else{return false};
    let Some(h)=region["height"].as_u64()else{return false};
    x<16384&&y<16384&&(1..=2048).contains(&w)&&(1..=2048).contains(&h)&&w*h<=1024*1024&&x+w<=16384&&y+h<=16384
}

/// Pass only validated coordinates across the private RPC, and keep the
/// original asset immutable. The confined Pi decoder checks actual bounds.
pub(crate) fn attach_image_region(args:&Value,result:&mut Value){
    if result["ok"]==true&&result["image"].is_string()&&quality_request(args).is_some(){
        if let Some(region)=args.get("region"){result["lyra_region"]=region.clone();}
    }
}

pub(crate) fn quality_result(base:&Path,project:&str,id:&str,quality:&str)->io::Result<Value>{
    let (media,bytes)=read_asset(base,project,id)?;
    Ok(serde_json::json!({"ok":true,"image":STANDARD.encode(bytes),"mime":media,"lyra_image_id":id,"lyra_quality":quality}))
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
    fn disk_backed_artifact_above_old_limit_does_not_enter_buffered_image_path(){
        let base=tempfile::tempdir().unwrap();
        let size=MAX_IMAGE_BYTES+1;
        let mut source=tempfile::tempfile().unwrap();source.set_len(size as u64).unwrap();
        let zero=vec![0u8;256*1024];let mut hash=Sha256::new();
        let mut remaining=size;
        while remaining>0{let n=remaining.min(zero.len());hash.update(&zero[..n]);remaining-=n;}
        let id=format!("{:x}",hash.finalize());
        let GeneratedAsset::File(asset)=save_staged_generation(base.path(),PROJECT,&id,"application/x-motion","motion",size,&mut source).unwrap() else{panic!("opaque asset")};
        assert!(asset.valid());assert_eq!(asset.byte_size(),size);
        let file=open_generation_blob(base.path(),PROJECT,&id,asset.media_type(),asset.extension(),size).unwrap();
        assert_eq!(file.metadata().unwrap().len(),size as u64);
        assert!(read_blob_at(base.path(),PROJECT,&id).is_err());
        assert!(begin_generation_download(base.path(),PROJECT,&id,"image/png","png",size).is_err());
    }
    #[test]
    fn staged_edit_checks_source_even_when_destination_blob_already_exists(){
        let base=tempfile::tempdir().unwrap();
        let bytes=b"edited animation";
        let id=format!("{:x}",Sha256::digest(bytes));
        let mut source=tempfile::tempfile().unwrap();source.write_all(bytes).unwrap();
        let result=save_staged_generation(base.path(),PROJECT,&id,"application/x-motion","motion",bytes.len(),&mut source).unwrap();
        let GeneratedAsset::File(asset)=result else{panic!("opaque asset")};
        assert_eq!(read_generated_file(base.path(),PROJECT,&asset).unwrap(),bytes);
        source.seek(SeekFrom::Start(0)).unwrap();source.write_all(b"X").unwrap();
        assert!(save_staged_generation(base.path(),PROJECT,&id,"application/x-motion","motion",bytes.len(),&mut source).is_err());
        assert_eq!(read_generated_file(base.path(),PROJECT,&asset).unwrap(),bytes);
        let mut png=tempfile::tempfile().unwrap();png.write_all(bytes).unwrap();
        assert!(save_staged_generation(base.path(),PROJECT,&id,"image/png","png",bytes.len(),&mut png).is_err());
    }
    #[test]
    fn streamed_download_is_private_until_verified_and_reuses_identical_blob(){
        let base=tempfile::tempdir().unwrap();
        let bytes=b"opaque motion bytes";
        let id=format!("{:x}",Sha256::digest(bytes));
        let begin=||begin_generation_download(base.path(),PROJECT,&id,"application/x-motion","motion",bytes.len());
        let target=base.path().join("media").join(PROJECT).join(&id);
        let GenerationDownload::Pending(pending)=begin().unwrap() else{panic!("new download")};
        let staged=pending.pending.path().to_owned();
        assert_eq!(fs::metadata(&staged).unwrap().len(),bytes.len() as u64);
        assert!(!target.exists());
        pending.file().unwrap().write_all(b"wrong").unwrap();
        assert!(pending.commit().is_err());assert!(!target.exists());assert!(!staged.exists());
        let GenerationDownload::Pending(pending)=begin().unwrap() else{panic!("new download")};
        let mut writer=pending.file().unwrap();writer.write_all(&bytes[..5]).unwrap();writer.write_all(&bytes[5..]).unwrap();drop(writer);
        assert!(!target.exists());
        let GeneratedAsset::File(asset)=pending.commit().unwrap() else{panic!("file asset")};
        assert_eq!(asset.id(),id);assert_eq!(asset.extension(),"motion");assert_eq!(asset.byte_size(),bytes.len());
        assert_eq!(read_generated_file(base.path(),PROJECT,&asset).unwrap(),bytes);
        let mut reader=open_generation_blob(base.path(),PROJECT,&id,asset.media_type(),asset.extension(),asset.byte_size()).unwrap();
        let mut actual=Vec::new();reader.read_to_end(&mut actual).unwrap();assert_eq!(actual,bytes);drop(reader);
        assert!(matches!(begin().unwrap(),GenerationDownload::Existing(GeneratedAsset::File(_))));
        assert!(open_generation_blob(base.path(),OTHER,&id,asset.media_type(),asset.extension(),asset.byte_size()).is_err());
        assert!(open_generation_blob(base.path(),PROJECT,&id,asset.media_type(),asset.extension(),asset.byte_size()+1).is_err());
        fs::write(&target,vec![0;bytes.len()]).unwrap();assert!(begin().is_err());
    }
    #[test]
    fn interrupted_generation_download_can_be_cleaned_without_deleting_unknown_files(){
        let base=tempfile::tempdir().unwrap();
        let id="a".repeat(64);
        let GenerationDownload::Pending(pending)=begin_generation_download(base.path(),PROJECT,&id,"application/x-motion","motion",1024).unwrap() else{panic!("pending")};
        let pending_path=pending.pending.path().to_owned();
        // Simulate process death by persisting only the random pending name.
        let (file,_)=pending.pending.keep().unwrap();drop(file);
        let directory=pending_path.parent().unwrap();
        let unknown=directory.join(".pending-generation-unrecognized");
        fs::write(&unknown,b"keep").unwrap();
        let later=SystemTime::now()+ORPHAN_GRACE+Duration::from_secs(60);
        let report=prune_at_startup(base.path(),later,|_|Ok(MediaReferences::new())).unwrap();
        assert_eq!(report.removed,1);assert!(!pending_path.exists());assert!(unknown.exists());
    }
    #[test]
    fn portable_images_preserve_exact_bytes_and_reject_corruption(){
        let base=tempfile::tempdir().unwrap();
        let a=store(base.path(),PROJECT,"image/png",PNG).unwrap();
        let mut remaining=1024;
        let images=export_portable(base.path(),PROJECT,vec![a.clone(),a.clone()],&mut remaining).unwrap();
        assert_eq!(images.len(),1);
        validate_portable(&images,vec![a.clone()],&mut 1024).unwrap();
        assert!(validate_portable(&images,vec![],&mut 1024).is_err());
        let mut corrupt:Vec<PortableImage>=serde_json::from_slice(&serde_json::to_vec(&images).unwrap()).unwrap();
        corrupt[0].data="bad".into();
        assert!(validate_portable(&corrupt,vec![a.clone()],&mut 1024).is_err());
        import_portable(base.path(),OTHER,images).unwrap();
        assert_eq!(read_asset(base.path(),OTHER,a.id()).unwrap().1,STANDARD.decode(PNG).unwrap());
    }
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
    fn large_original_reaches_private_resizer_and_can_be_reopened(){
        let base=tempfile::tempdir().unwrap();
        let mut bytes=STANDARD.decode(PNG).unwrap();
        bytes.resize(2*1024*1024,0);
        let encoded=STANDARD.encode(&bytes);
        let mut result=json!({"ok":true,"image":encoded,"mime":"image/png"});
        let capture=prepare_visual_result(Some(base.path()),PROJECT,"read",&mut result).unwrap();
        let id=&capture.assets[0].id;
        assert_eq!(result["lyra_image_id"].as_str(),Some(id.as_str()));
        assert_eq!(result["lyra_quality"],"preview");
        assert_eq!(result["image"],encoded);
        let full=quality_result(base.path(),PROJECT,id,"original").unwrap();
        assert_eq!(full["image"],encoded);
        assert_eq!(full["lyra_quality"],"original");
        assert!(quality_result(base.path(),OTHER,id,"original").is_err());
    }
    #[test]
    fn mcp_image_identity_does_not_shift_when_capture_fails(){
        let base=tempfile::tempdir().unwrap();
        let mut result=json!({"ok":true,"server":"godot","name":"capture","result":{"is_error":false,"text":["frame"],"images":[
            {"mimeType":"image/png","data":"invalid"},{"mimeType":"image/png","data":PNG}
        ]}});
        let capture=prepare_visual_result(Some(base.path()),PROJECT,"call_mcp_tool",&mut result).unwrap();
        assert!(capture.omitted);
        assert_eq!(capture.assets.len(),1);
        assert!(result["result"]["images"][0]["lyra_image_id"].is_null());
        assert_eq!(result["result"]["images"][1]["lyra_image_id"],capture.assets[0].id);
    }
    #[test]
    fn oversized_mcp_text_is_bounded_without_replaying(){
        let mut result=json!({"ok":true,"server":"test","name":"read","result":{"is_error":false,"text":["x".repeat(2*1024*1024)],"images":[]}});
        prepare_visual_result(None,PROJECT,"call_mcp_tool",&mut result).unwrap();
        assert_eq!(result["ok"],true);
        assert_eq!(result["result"]["result_omitted"],true);
        assert!(serde_json::to_vec(&result).unwrap().len()<MODEL_TEXT_BUDGET);
    }
    #[test]
    fn quality_arguments_are_exact_and_bounded(){
        let id="a".repeat(64);
        assert!(quality_request(&json!({"image_id":id,"quality":"high"})).is_some());
        assert!(quality_request(&json!({"image_id":id,"quality":"original","path":"other"})).is_none());
        assert!(quality_request(&json!({"image_id":"../image","quality":"original"})).is_none());
        assert!(quality_request(&json!({"image_id":id,"quality":"max"})).is_none());
    }
    #[test]
    fn chat_original_budget_is_explicit_and_saved_bytes_are_verified(){
        let base=tempfile::tempdir().unwrap();
        let image=UserImage{mime_type:"image/png".into(),data:PNG.into()};
        let manifest=attachment_manifest(&[image]).unwrap();
        save_attachments(base.path(),PROJECT,&[UserImage{mime_type:"image/png".into(),data:PNG.into()}]).unwrap();
        let images=chat_prompt_images(base.path(),PROJECT,&manifest).unwrap();
        assert_eq!(images[0]["data"],PNG);
        assert!(chat_prompt_images(base.path(),OTHER,&manifest).is_err());
        let mut oversized=manifest.clone();oversized[0].byte_size=4*1024*1024;
        assert!(validate_chat_quality(&oversized,ChatImageQuality::Original).is_err());
        assert!(validate_chat_quality(&oversized,ChatImageQuality::High).is_ok());
    }
    #[test]
    fn attachments_validate_before_storage_and_preserve_original_identity(){
        let base=tempfile::tempdir().unwrap();
        let image=UserImage{mime_type:"image/png".into(),data:PNG.into()};
        let manifest=attachment_manifest(&[image]).unwrap();
        assert_eq!(manifest.len(),1);
        assert!(!base.path().join("media").exists());
        let image=UserImage{mime_type:"image/png".into(),data:PNG.into()};
        save_attachments(base.path(),PROJECT,&[image]).unwrap();
        assert_eq!(read_asset(base.path(),PROJECT,manifest[0].id()).unwrap().1,STANDARD.decode(PNG).unwrap());
        assert!(attachment_manifest(&[UserImage{mime_type:"image/jpeg".into(),data:PNG.into()}]).is_err());
    }
    #[test]
    fn original_pixel_regions_require_exact_bounded_integer_coordinates(){
        let id="a".repeat(64);
        let args=json!({"image_id":id,"quality":"original","region":{"x":2000,"y":1000,"width":512,"height":512}});
        assert!(quality_request(&args).is_some());
        let mut result=json!({"ok":true,"image":PNG,"mime":"image/png"});
        attach_image_region(&args,&mut result);
        assert_eq!(result["lyra_region"],args["region"]);
        assert_eq!(result["image"],PNG);
        for bad in [
            json!({"x":-1,"y":0,"width":10,"height":10}),
            json!({"x":0.5,"y":0,"width":10,"height":10}),
            json!({"x":0,"y":0,"width":0,"height":10}),
            json!({"x":0,"y":0,"width":2048,"height":2048}),
            json!({"x":16383,"y":0,"width":2,"height":1}),
            json!({"x":0,"y":0,"width":1,"height":1,"path":"outside"})
        ]{
            let mut invalid=args.clone();invalid["region"]=bad;
            assert!(quality_request(&invalid).is_none());
        }
        let mut high=args.clone();high["quality"]=json!("high");
        assert!(quality_request(&high).is_none());
    }
    #[test]
    fn startup_cleanup_keeps_referenced_and_recent_originals_in_both_stores(){
        let base=tempfile::tempdir().unwrap();
        let legacy=crate::private_child(base.path(),"projects").unwrap();
        let asset=store(base.path(),PROJECT,"image/png",PNG).unwrap();
        let old=store(&legacy,PROJECT,"image/png",PNG).unwrap();
        assert_eq!(asset,old);
        // Same content in another project does not share retention.
        let other=store(base.path(),OTHER,"image/png",PNG).unwrap();
        let recent=prune_at_startup(base.path(),SystemTime::now(),|_|panic!("recent images need no history scan")).unwrap();
        assert_eq!(recent,CleanupReport::default());
        let later=SystemTime::now()+ORPHAN_GRACE+Duration::from_secs(60);
        let refused=prune_at_startup(base.path(),later,|_|Err(invalid("Unreadable history")));
        assert!(refused.is_err());
        assert!(read_asset(base.path(),OTHER,other.id()).is_ok());
        let kept=prune_at_startup(base.path(),later,|projects|{
            assert_eq!(projects,&BTreeSet::from([PROJECT.into(),OTHER.into()]));
            let mut refs=MediaReferences::new();
            mark_assets(&mut refs,PROJECT,&[asset.clone()])?;
            Ok(refs)
        }).unwrap();
        assert_eq!(kept.removed,1);
        assert!(read_asset(base.path(),OTHER,other.id()).is_err());
        assert!(read_asset_at(base.path(),PROJECT,asset.id()).is_ok());
        assert!(read_asset_at(&legacy,PROJECT,asset.id()).is_ok());
        // A missing primary copy can still be resolved for old Chat.
        fs::remove_file(base.path().join("media").join(PROJECT).join(asset.id())).unwrap();
        assert_eq!(read_asset(base.path(),PROJECT,asset.id()).unwrap().1,STANDARD.decode(PNG).unwrap());
        let removed=prune_at_startup(base.path(),later,|_|Ok(MediaReferences::new())).unwrap();
        assert_eq!(removed.removed,1);
        assert!(read_asset(base.path(),PROJECT,asset.id()).is_err());
    }
    #[test]
    fn corrupt_manifests_do_not_look_like_empty_references(){
        let mut refs=MediaReferences::new();
        assert!(mark_json_assets(&mut refs,PROJECT,Some(&json!([{"id":"invalid","mime_type":"image/png","byte_size":42}]))).is_err());
        assert!(mark_json_assets(&mut refs,PROJECT,Some(&Value::Null)).is_err());
        assert!(mark_json_assets(&mut refs,PROJECT,None).is_ok());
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
