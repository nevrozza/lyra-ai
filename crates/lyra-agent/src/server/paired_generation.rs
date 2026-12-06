//! One generation job per authenticated connection epoch. Physical
//! admission stays in generation_runtime. No project paths or editor actions
//! cross the Compute link. The Client owns durable chat/asset persistence.
use std::{collections::BTreeSet,sync::Arc};
use base64::{Engine as _,engine::general_purpose::STANDARD};
use lyra_protocol::client_link::{GenerationSubmission,GenerationReference,GENERATION_CHUNK_BYTES};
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
    sha256:String,
}
impl Artifact{
    fn new(image:GeneratedImage)->Self{
        let sha256=ring::digest::digest(&ring::digest::SHA256,&image.bytes).as_ref().iter()
            .map(|b|format!("{b:02x}")).collect::<Vec<_>>().join("");
        Self{image,sha256}
    }
    fn manifest(&self,index:usize)->Value{
        json!({"artifact":index,"filename":self.image.filename,"media_type":self.image.media_type,
            "byte_size":self.image.bytes.len(),"sha256":self.sha256})
    }
    fn read(&self,index:u32,offset:u64)->Result<Value,String>{
        let start=usize::try_from(offset).map_err(|_|"Invalid artifact offset")?;
        if start>=self.image.bytes.len()||start%GENERATION_CHUNK_BYTES!=0{return Err("Invalid artifact offset".into());}
        let end=(start+GENERATION_CHUNK_BYTES).min(self.image.bytes.len());
        Ok(json!({"artifact":index,"offset":offset,"byte_size":end-start,
            "data":STANDARD.encode(&self.image.bytes[start..end]),"eof":end==self.image.bytes.len()}))
    }
}
enum Terminal{
    Completed(Vec<Artifact>),
    Cancelled,
    Failed,
    Unknown,
}
impl Terminal{
    fn view(&self)->Value{
        match self{
            Self::Completed(artifacts)=>json!({"state":"succeeded","artifacts":artifacts.iter().enumerate()
                .map(|(i,a)|a.manifest(i)).collect::<Vec<_>>()}),
            Self::Cancelled=>json!({"state":"cancelled"}),
            Self::Failed=>json!({"state":"failed","error":"Generation failed; inspect Compute diagnostics"}),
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
    // Retained output memory stays bounded across authenticated clients.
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

#[derive(Default)]
pub(super) struct Jobs{
    job:Option<Job>,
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
        if self.job.is_some(){return Err("Release the previous generation job first".into());}
        if self.seen.len()>=MAX_EPOCH_JOBS{return Err("Generation epoch job limit reached; reconnect".into());}
        if !app.comfyui_service.paired_generation_enabled()?{return Err("Paired generation is disabled in Compute settings".into());}
        let permit=Arc::new(app.generation_slots.clone().try_acquire_owned()
            .map_err(|_|"Compute generation transfer capacity is full; release completed jobs".to_owned())?);
        let (cancel,rx)=watch::channel(false);
        let (progress_tx,progress)=watch::channel(Progress::Waiting);
        let worker=match submission{
            GenerationSubmission::Registered{operation_id,revision,values} if !references.is_empty()=>
                generation_runtime::spawn_registered_references(app.clone(),operation_id,revision,values,references,rx,progress_tx)?,
            GenerationSubmission::Registered{operation_id,revision,values}=>
                generation_runtime::spawn_registered_images(app.clone(),operation_id,revision,values,rx,progress_tx)?,
            GenerationSubmission::Client{graph,revision} if references.is_empty()=>
                generation_runtime::spawn_client_images(app.clone(),graph,revision,rx,progress_tx)?,
            _=>return Err("Client graphs cannot receive references".into()),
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
                    if app.task.borrow().generation_cleanup_required(){Terminal::Unknown}else{Terminal::Failed}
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
    fn artifact_chunks_are_bounded_and_reassemble_exact_bytes(){
        let bytes=vec![42;GENERATION_CHUNK_BYTES+7];
        let artifact=Artifact::new(GeneratedImage{filename:"x.png".into(),media_type:"image/png".into(),bytes:bytes.clone()});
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
