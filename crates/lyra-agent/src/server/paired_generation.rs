//! One generation job per authenticated connection epoch. Physical
//! admission stays in generation_runtime. No project paths or editor actions
//! cross the Compute link. The Client owns durable chat/asset persistence.
use std::{collections::{BTreeSet,BTreeMap},fs::File,io::{Read,Seek,SeekFrom,Write},sync::Arc,time::{Duration,Instant}};
use base64::{Engine as _,engine::general_purpose::STANDARD};
use lyra_protocol::client_link::{GenerationSubmission,GenerationReference,ReferenceManifest,valid_reference_upload,valid_reference_chunk,GENERATION_CHUNK_BYTES};
use serde_json::{Value,json};
use tokio::{sync::{OwnedSemaphorePermit,oneshot,watch},task::JoinSet};
use super::{App,generation_runtime::{self,GeneratedImage,Outcome,Progress}};

const MAX_EPOCH_JOBS:usize=4096;

#[derive(Clone,Debug,PartialEq,Eq)]
pub(super) struct Identity{
    pub project:String,
    pub chat:String,
    pub job:String,
}

struct Artifact{
    image:GeneratedImage,
}
impl Artifact{
    fn new(image:GeneratedImage)->Self{Self{image}}
    fn manifest(&self,index:usize)->Value{
        json!({"artifact":index,"filename":self.image.filename,"media_type":self.image.media_type,
            "byte_size":self.image.byte_size,"sha256":self.image.sha256})
    }
    fn read(&self,index:u32,offset:u64)->Result<Value,String>{
        let start=usize::try_from(offset).map_err(|_|"Invalid artifact offset")?;
        if start>=self.image.byte_size||start%GENERATION_CHUNK_BYTES!=0{return Err("Invalid artifact offset".into());}
        let end=(start+GENERATION_CHUNK_BYTES).min(self.image.byte_size);
        let mut file=&self.image.file;
        if file.metadata().map_err(|e|e.to_string())?.len()!=self.image.byte_size as u64{return Err("Staged output length changed".into());}
        file.seek(SeekFrom::Start(offset)).map_err(|e|e.to_string())?;
        let mut bytes=vec![0;end-start];file.read_exact(&mut bytes).map_err(|e|e.to_string())?;
        Ok(json!({"artifact":index,"offset":offset,"byte_size":end-start,
            "data":STANDARD.encode(bytes),"eof":end==self.image.byte_size}))
    }
}
enum Terminal{
    Completed(Vec<Artifact>),
    Cancelled,
    Failed(&'static str),
    Unknown,
}
impl Terminal{
    fn view(&self)->Value{
        match self{
            Self::Completed(artifacts)=>json!({"state":"succeeded","artifacts":artifacts.iter().enumerate()
                .map(|(i,a)|a.manifest(i)).collect::<Vec<_>>()}),
            Self::Cancelled=>json!({"state":"cancelled"}),
            Self::Failed(message)=>json!({"state":"failed","error":message}),
            Self::Unknown=>json!({"state":"unknown","error":"Generation outcome unknown; do not resubmit automatically"}),
        }
    }
}
struct Job{
    identity:Identity,
    cancel:watch::Sender<bool>,
    progress:watch::Receiver<Progress>,
    result:oneshot::Receiver<Terminal>,
    terminal:Option<Terminal>,
    // Retained temporary output files stay bounded across authenticated clients.
    _permit:Arc<OwnedSemaphorePermit>,
}
impl Job{
    fn refresh(&mut self){
        if self.terminal.is_some(){return}
        match self.result.try_recv(){
            Ok(result)=>self.terminal=Some(result),
            Err(oneshot::error::TryRecvError::Empty)=>{},
            Err(oneshot::error::TryRecvError::Closed)=>self.terminal=Some(Terminal::Unknown),
        }
    }
    fn view(&mut self)->Value{
        self.refresh();
        let mut view=if let Some(terminal)=&self.terminal{terminal.view()}else{
            json!({"state":"active","phase":*self.progress.borrow(),"cancel_requested":*self.cancel.borrow()})
        };
        view["project_id"]=json!(self.identity.project);
        view["chat_id"]=json!(self.identity.chat);
        view["job_id"]=json!(self.identity.job);
        view
    }
}
impl Drop for Job{
    fn drop(&mut self){self.cancel.send_replace(true);}
}

const UPLOAD_IDLE:Duration=Duration::from_secs(120);
struct UploadFile{manifest:ReferenceManifest,file:File,written:usize,poisoned:bool}
impl UploadFile{
    fn new(directory:&std::path::Path,manifest:ReferenceManifest)->Result<Self,String>{
        let file=generation_runtime::reference_file(directory,&manifest.id,&manifest.format)?;
        Ok(Self{manifest,file,written:0,poisoned:false})
    }
    fn append(&mut self,offset:u64,data:&str)->Result<usize,String>{
        if self.poisoned||!valid_reference_chunk(data)||offset!=self.written as u64||self.written>=self.manifest.byte_size||self.written%GENERATION_CHUNK_BYTES!=0{return Err("Invalid or out-of-order reference chunk".into());}
        let chunk=STANDARD.decode(data).map_err(|_|"Invalid reference chunk encoding")?;
        let expected=(self.manifest.byte_size-self.written).min(GENERATION_CHUNK_BYTES);
        if chunk.len()!=expected{return Err("Reference chunk length does not match manifest".into());}
        if let Err(error)=self.file.write_all(&chunk){self.poisoned=true;return Err(format!("Reference disk write failed: {error}"));}
        self.written+=chunk.len();
        Ok(self.written)
    }
    fn finish(mut self)->Result<(String,lyra_protocol::client_link::ReferenceFormat),String>{
        if self.poisoned||self.written!=self.manifest.byte_size{return Err("Incomplete reference upload".into());}
        self.file.flush().map_err(|e|e.to_string())?;
        generation_runtime::verified_reference_file(&self.manifest.id,&self.manifest.format,self.written,&mut self.file)?;
        Ok((self.manifest.id,self.manifest.format))
    }
}
struct Upload{
    identity:Identity,
    submission:GenerationSubmission,
    files:Vec<UploadFile>,
    directory:tempfile::TempDir,
    last_activity:Instant,
    permit:Arc<OwnedSemaphorePermit>,
}
#[derive(Default)]
pub(super) struct Jobs{
    epoch:Arc<()>,
    job:Option<Job>,
    upload:Option<Upload>,
    seen:BTreeSet<String>,
}
impl Jobs{
    pub(super) fn start(&mut self,app:Arc<App>,identity:Identity,submission:GenerationSubmission,workers:&mut JoinSet<()>)->Result<Value,String>{
        self.start_references(app,identity,submission,vec![],workers)
    }
    pub(super) fn start_references(&mut self,app:Arc<App>,identity:Identity,submission:GenerationSubmission,references:Vec<GenerationReference>,workers:&mut JoinSet<()>)->Result<Value,String>{
        if self.seen.contains(&identity.job){
            // A retry of the same identity is a status read, never a new
            // execution. After release it is rejected, not resurrected.
            return self.get(&identity).map(Job::view);
        }
        let permit=self.reserve(&app,&identity)?;
        let references=if references.is_empty(){generation_runtime::StagedReferences::default()}else{generation_runtime::decode_references(references,&app.comfyui_service.generation_temp_base()?)?};
        app.comfyui_service.check_reference_sizes(references.sizes()?)?;
        self.launch(app,identity,submission,references,permit,workers)
    }
    fn reserve(&mut self,app:&App,identity:&Identity)->Result<Arc<OwnedSemaphorePermit>,String>{
        self.expire_upload();
        if self.job.is_some()||self.upload.is_some(){return Err("Release the previous generation or upload first".into());}
        if self.seen.contains(&identity.job)||self.seen.len()>=MAX_EPOCH_JOBS{return Err("Generation identity already used or epoch limit reached".into());}
        if !app.comfyui_service.paired_generation_enabled()?{return Err("Paired generation is disabled in Compute settings".into());}
        Ok(Arc::new(app.generation_slots.clone().try_acquire_owned()
            .map_err(|_|"Compute generation transfer capacity is full; release completed jobs".to_owned())?))
    }
    pub(super) fn expire_upload(&mut self){
        if self.upload.as_ref().is_some_and(|u|u.last_activity.elapsed()>=UPLOAD_IDLE){self.upload.take();}
    }
    pub(super) fn upload_begin(&mut self,app:&App,identity:Identity,submission:GenerationSubmission,references:Vec<ReferenceManifest>)->Result<Value,String>{
        if !valid_reference_upload(&references){return Err("Invalid reference upload manifest".into());}
        let permit=self.reserve(app,&identity)?;
        let formats=references.iter().map(|r|(r.id.clone(),r.format.clone())).collect::<BTreeMap<_,_>>();
        // Reject incompatible or unregistered destinations before accepting bytes.
        match &submission{
            GenerationSubmission::Registered{operation_id,revision,values}=>{app.generation_workflows.prepare_references(operation_id,revision,values,&formats)?;},
            GenerationSubmission::Client{graph,revision} if lyra_protocol::client_link::installed_graph(graph)=>{generation_runtime::validate_installed_submission(app,graph,revision,&formats)?;},
            _=>return Err("Graph cannot receive references".into()),
        }
        app.comfyui_service.check_reference_sizes(references.iter().map(|r|r.byte_size))?;
        let directory=generation_runtime::reference_directory(&app.comfyui_service.generation_temp_base()?)?;
        generation_runtime::check_reference_disk_space(directory.path(),references.iter().map(|r|r.byte_size).sum())?;
        let files=references.into_iter().map(|manifest|UploadFile::new(directory.path(),manifest)).collect::<Result<Vec<_>,_>>()?;
        self.seen.insert(identity.job.clone());
        self.upload=Some(Upload{identity,submission,files,directory,last_activity:Instant::now(),permit});
        Ok(json!({"accepted":true}))
    }
    pub(super) fn upload_chunk(&mut self,identity:&Identity,index:u32,offset:u64,data:&str)->Result<Value,String>{
        self.expire_upload();
        let upload=self.upload.as_mut().filter(|u|&u.identity==identity).ok_or("Reference upload unavailable")?;
        let file=upload.files.get_mut(index as usize).ok_or("Unknown reference index")?;
        // A failed disk write poisons the file; the owner may still abort
        // and receive an acknowledgement, but commit can never succeed.
        let next=file.append(offset,data)?;
        upload.last_activity=Instant::now();
        Ok(json!({"index":index,"next_offset":next}))
    }
    pub(super) fn upload_abort(&mut self,identity:&Identity)->Result<Value,String>{
        if self.upload.as_ref().is_none_or(|u|&u.identity!=identity){return Err("Reference upload unavailable".into());}
        self.upload.take();
        Ok(json!({"aborted":true}))
    }
    pub(super) fn upload_commit(&mut self,app:Arc<App>,identity:Identity,workers:&mut JoinSet<()>)->Result<Value,String>{
        self.expire_upload();
        if self.job.as_ref().is_some_and(|j|j.identity==identity){return self.get(&identity).map(Job::view);}
        if self.upload.as_ref().is_none_or(|u|u.identity!=identity){return Err("Reference upload unavailable".into());}
        // Consume once, including on failure. No partially uploaded job starts.
        let upload=self.upload.take().ok_or("Reference upload unavailable")?;
        if !app.comfyui_service.paired_generation_enabled()?{return Err("Paired generation disabled".into());}
        app.comfyui_service.check_reference_sizes(upload.files.iter().map(|f|f.manifest.byte_size))?;
        let mut formats=BTreeMap::new();
        for file in upload.files{
            let (id,format)=file.finish()?;
            formats.insert(id,format);
        }
        let references=generation_runtime::StagedReferences{formats,directory:Some(upload.directory)};
        self.launch(app,identity,upload.submission,references,upload.permit,workers)
    }
    fn launch(&mut self,app:Arc<App>,identity:Identity,submission:GenerationSubmission,references:generation_runtime::StagedReferences,permit:Arc<OwnedSemaphorePermit>,workers:&mut JoinSet<()>)->Result<Value,String>{
        let (cancel,rx)=watch::channel(false);
        let (progress_tx,progress)=watch::channel(Progress::Waiting);
        let scope=super::comfyui_service::GenerationScope{epoch:self.epoch.clone(),project:identity.project.clone(),chat:identity.chat.clone()};
        let worker=match submission{
            GenerationSubmission::Registered{operation_id,revision,values} if !references.is_empty()=>
                generation_runtime::spawn_staged_references(app.clone(),scope,operation_id,revision,values,references,rx,progress_tx)?,
            GenerationSubmission::Registered{operation_id,revision,values}=>
                generation_runtime::spawn_registered_images(app.clone(),scope,operation_id,revision,values,rx,progress_tx)?,
            GenerationSubmission::Client{graph,revision} if references.is_empty()=>
                generation_runtime::spawn_client_images(app.clone(),scope,graph,revision,rx,progress_tx)?,
            GenerationSubmission::Client{graph,revision} if lyra_protocol::client_link::installed_graph(&graph)=>
                generation_runtime::spawn_client_references(app.clone(),scope,graph,revision,references,rx,progress_tx)?,
            _=>return Err("Restricted client graphs cannot receive references".into()),
        };
        let (tx,result)=oneshot::channel();
        let worker_permit=permit.clone();
        workers.spawn(async move{
            let terminal=match worker.await{
                Ok(Ok(Outcome::Completed(images)))=>Terminal::Completed(images.into_iter().map(Artifact::new).collect()),
                Ok(Ok(Outcome::Cancelled))=>Terminal::Cancelled,
                Ok(Err(error))=>{
                    // Do not leak local paths or upstream response details
                    // in the paired reply. Unknown outcomes are never replayed.
                    eprintln!("Paired generation failed: {error}");
                    if app.task.borrow().generation_cleanup_required(){Terminal::Unknown}else{
                        Terminal::Failed(lyra_protocol::generation::public_failure_message(&error).unwrap_or(lyra_protocol::generation::Failure::Unknown.message()))
                    }
                }
                Err(error)=>{eprintln!("Paired generation worker: {error}");Terminal::Unknown}
            };
            let _=tx.send(terminal);
            drop(worker_permit);
        });
        self.seen.insert(identity.job.clone());
        self.job=Some(Job{identity,cancel,progress,result,terminal:None,_permit:permit});
        Ok(self.job.as_mut().expect("inserted job").view())
    }

    fn get(&mut self,identity:&Identity)->Result<&mut Job,String>{
        self.job.as_mut().filter(|job|&job.identity==identity).ok_or_else(||"Generation job unavailable in this connection".into())
    }
    pub(super) fn status(&mut self,identity:&Identity)->Result<Value,String>{Ok(self.get(identity)?.view())}
    pub(super) fn cancel(&mut self,identity:&Identity)->Result<Value,String>{
        let job=self.get(identity)?;
        job.refresh();
        if job.terminal.is_none(){job.cancel.send_replace(true);}
        Ok(job.view())
    }
    pub(super) fn read(&mut self,identity:&Identity,artifact:u32,offset:u64)->Result<Value,String>{
        let job=self.get(identity)?;
        job.refresh();
        let Some(Terminal::Completed(artifacts))=&job.terminal else{return Err("Generation result not available".into());};
        artifacts.get(artifact as usize).ok_or_else(||"Unknown artifact".to_owned())?.read(artifact,offset)
    }
    pub(super) fn release(&mut self,identity:&Identity)->Result<Value,String>{
        let job=self.get(identity)?;
        job.refresh();
        if job.terminal.is_none(){return Err("Wait for terminal generation state before release".into());}
        self.job.take();
        Ok(json!({"released":true}))
    }
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn reference_upload_larger_than_inline_limit_checks_order_size_and_digest(){
        use lyra_protocol::client_link::ReferenceFormat;
        let bytes=vec![42;9*1024*1024+7];
        let id=ring::digest::digest(&ring::digest::SHA256,&bytes).as_ref().iter().map(|b|format!("{b:02x}")).collect::<Vec<_>>().join("");
        let manifest=ReferenceManifest{id,format:ReferenceFormat{media_type:"application/x-motion".into(),extension:"motion".into()},byte_size:bytes.len()};
        let dir=tempfile::tempdir().unwrap();
        let mut file=UploadFile::new(dir.path(),manifest.clone()).unwrap();
        assert!(file.append(1,&STANDARD.encode(&bytes[..GENERATION_CHUNK_BYTES])).is_err());
        assert!(file.append(0,&STANDARD.encode(b"short")).is_err());
        for (i,chunk) in bytes.chunks(GENERATION_CHUNK_BYTES).enumerate(){
            let offset=i*GENERATION_CHUNK_BYTES;
            assert_eq!(file.append(offset as u64,&STANDARD.encode(chunk)).unwrap(),offset+chunk.len());
            assert!(file.append(offset as u64,&STANDARD.encode(chunk)).is_err());
        }
        assert!(file.finish().is_ok());
        assert_eq!(std::fs::read(dir.path().join(format!("{}.motion",manifest.id))).unwrap(),bytes);
        let incomplete_dir=tempfile::tempdir().unwrap();
        let incomplete=UploadFile::new(incomplete_dir.path(),manifest.clone()).unwrap();
        assert!(incomplete.finish().is_err());
        let mut changed=bytes;changed[0]=0;
        let corrupt_dir=tempfile::tempdir().unwrap();
        let mut corrupt=UploadFile::new(corrupt_dir.path(),manifest).unwrap();
        for (i,chunk) in changed.chunks(GENERATION_CHUNK_BYTES).enumerate(){
            corrupt.append((i*GENERATION_CHUNK_BYTES) as u64,&STANDARD.encode(chunk)).unwrap();
        }
        assert!(corrupt.finish().is_err());
    }
    #[tokio::test]
    async fn expired_or_aborted_upload_releases_slot_without_reusing_identity(){
        let sem=Arc::new(tokio::sync::Semaphore::new(1));
        let identity=Identity{project:"a".repeat(32),chat:"b".repeat(32),job:"c".repeat(32)};
        let mut jobs=Jobs::default();jobs.seen.insert(identity.job.clone());
        let submission=||GenerationSubmission::Registered{operation_id:"test".into(),revision:"d".repeat(64),values:Default::default()};
        jobs.upload=Some(Upload{identity:identity.clone(),submission:submission(),files:vec![],directory:tempfile::tempdir().unwrap(),last_activity:Instant::now()-UPLOAD_IDLE,permit:Arc::new(sem.clone().try_acquire_owned().unwrap())});
        let path=jobs.upload.as_ref().unwrap().directory.path().to_owned();
        std::fs::write(path.join("partial"),b"temporary").unwrap();
        jobs.expire_upload();assert!(jobs.upload.is_none());assert_eq!(sem.available_permits(),1);assert!(jobs.seen.contains(&identity.job));assert!(!path.exists());
        jobs.upload=Some(Upload{identity:identity.clone(),submission:submission(),files:vec![],directory:tempfile::tempdir().unwrap(),last_activity:Instant::now(),permit:Arc::new(sem.clone().try_acquire_owned().unwrap())});
        let other=Identity{chat:"e".repeat(32),..identity.clone()};
        assert!(jobs.upload_abort(&other).is_err());assert_eq!(sem.available_permits(),0);
        let path=jobs.upload.as_ref().unwrap().directory.path().to_owned();
        std::fs::write(path.join("partial"),b"temporary").unwrap();
        assert!(jobs.upload_abort(&identity).is_ok());assert_eq!(sem.available_permits(),1);assert!(jobs.seen.contains(&identity.job));assert!(!path.exists());
    }
    #[test]
    fn artifact_chunks_are_bounded_and_reassemble_exact_bytes(){
        let bytes=vec![42;GENERATION_CHUNK_BYTES+7];
        let mut file=tempfile::tempfile().unwrap();file.write_all(&bytes).unwrap();
        let sha256=ring::digest::digest(&ring::digest::SHA256,&bytes).as_ref().iter().map(|b|format!("{b:02x}")).collect::<Vec<_>>().join("");
        let artifact=Artifact::new(GeneratedImage{filename:"x.png".into(),media_type:"image/png".into(),file,byte_size:bytes.len(),sha256});
        let first=artifact.read(0,0).unwrap();
        let last=artifact.read(0,GENERATION_CHUNK_BYTES as u64).unwrap();
        assert_eq!(first["eof"],false);assert_eq!(last["eof"],true);
        let mut restored=STANDARD.decode(first["data"].as_str().unwrap()).unwrap();
        restored.extend(STANDARD.decode(last["data"].as_str().unwrap()).unwrap());
        assert_eq!(restored,bytes);
        assert_eq!(artifact.manifest(0)["byte_size"],bytes.len());
        assert_eq!(artifact.manifest(0)["sha256"].as_str().unwrap().len(),64);
        assert!(artifact.read(0,1).is_err());
        assert!(artifact.read(0,(2*GENERATION_CHUNK_BYTES) as u64).is_err());
        assert_eq!(artifact.read(0,0).unwrap(),first);
        artifact.image.file.set_len(1).unwrap();
        assert!(artifact.read(0,0).is_err());
    }
    #[tokio::test]
    async fn staged_outputs_remain_available_until_scoped_release(){
        let identity=Identity{project:"p".into(),chat:"c".into(),job:"j".into()};
        let (cancel,_rx)=watch::channel(false);
        let (_progress_tx,progress)=watch::channel(Progress::Waiting);
        let (tx,result)=oneshot::channel();
        let sem=Arc::new(tokio::sync::Semaphore::new(1));
        let permit=Arc::new(sem.clone().try_acquire_owned().unwrap());
        let mut jobs=Jobs::default();jobs.seen.insert(identity.job.clone());
        jobs.job=Some(Job{identity:identity.clone(),cancel,progress,result,terminal:None,_permit:permit});
        let mut file=tempfile::tempfile().unwrap();file.write_all(b"motion").unwrap();
        let sha256=ring::digest::digest(&ring::digest::SHA256,b"motion").as_ref().iter().map(|b|format!("{b:02x}")).collect::<Vec<_>>().join("");
        tx.send(Terminal::Completed(vec![Artifact::new(GeneratedImage{filename:"x.motion".into(),media_type:"application/x-motion".into(),file,byte_size:6,sha256})])).ok().unwrap();
        let mut other=identity.clone();other.project="other".into();
        assert!(jobs.read(&other,0,0).is_err());
        assert_eq!(jobs.status(&identity).unwrap()["state"],"succeeded");
        let chunk=jobs.read(&identity,0,0).unwrap();
        assert_eq!(STANDARD.decode(chunk["data"].as_str().unwrap()).unwrap(),b"motion");
        assert_eq!(sem.available_permits(),0);
        assert!(jobs.release(&identity).is_ok());
        assert!(jobs.read(&identity,0,0).is_err());assert_eq!(sem.available_permits(),1);
    }
    #[tokio::test]
    async fn job_identity_and_release_require_terminal_result(){
        let identity=Identity{project:"p".into(),chat:"c".into(),job:"j".into()};
        let (cancel,_rx)=watch::channel(false);
        let (_progress_tx,progress)=watch::channel(Progress::Waiting);
        let (tx,result)=oneshot::channel();
        let permit=Arc::new(Arc::new(tokio::sync::Semaphore::new(1)).try_acquire_owned().unwrap());
        let mut jobs=Jobs::default();
        jobs.seen.insert(identity.job.clone());
        jobs.job=Some(Job{identity:identity.clone(),cancel,progress,result,terminal:None,_permit:permit});
        let mut other=identity.clone();other.chat="other".into();
        assert!(jobs.status(&other).is_err());
        assert!(jobs.release(&identity).is_err());
        assert_eq!(jobs.cancel(&identity).unwrap()["cancel_requested"],true);
        tx.send(Terminal::Cancelled).ok().unwrap();
        assert_eq!(jobs.status(&identity).unwrap()["state"],"cancelled");
        assert!(jobs.release(&identity).is_ok());
        assert!(jobs.status(&identity).is_err());
        assert!(jobs.seen.contains("j"));
    }
}
