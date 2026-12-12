//! First local image execution path. Only trusted, already approved workflow
//! graphs may enter here. Do not expose this as a raw graph RPC. The future
//! chat-bound coordinator owns registration, artifact persistence and job IDs.
use std::{collections::BTreeMap,fs::File,io::{Read,Seek,SeekFrom,Write},sync::Arc,time::{Duration,Instant}};
use base64::{Engine as _,engine::general_purpose::STANDARD};
use lyra_protocol::client_link::{GenerationReference,ReferenceFormat,GENERATION_REFERENCE_MAX_BYTES,valid_generation_references};
use serde_json::{Map, Value};
use lyra_protocol::generation::{Failure,public_failure_message};
use tokio::sync::watch;
use crate::{comfyui::{ComfyUi, JobState}, context, ollama};
use super::{App, inference_admission,comfyui_service::GenerationScope};

const STARTUP_TIMEOUT: Duration = Duration::from_secs(120);
const JOB_TIMEOUT: Duration = Duration::from_secs(1800);
#[cfg(test)]
const TEST_OUTPUT_LIMITS:(usize,usize)=(32*1024*1024,64*1024*1024);

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all="snake_case")]
pub(super) enum Progress {
    Waiting,
    ReleasingTextModels,
    Starting,
    Queued,
    Running,
    Downloading,
    ReleasingGenerator,
}

#[derive(Debug)]
pub(super) struct GeneratedImage {
    pub filename: String,
    pub media_type: String,
    pub file:File,
    pub byte_size:usize,
    pub sha256:String,
}

#[derive(Debug)]
pub(super) enum Outcome {
    Completed(Vec<GeneratedImage>),
    Cancelled,
}

fn public_error(stage:Failure,error:String)->String{
    // Keep details on the machine that owns the process. Across the paired
    // link only exact, fixed messages are permitted.
    if public_failure_message(&error).is_some(){return error}
    eprintln!("Generation {:?}: {error}",stage);
    let code=match error.as_str(){
        "Stop the manually started ComfyUI before a Lyra generation job"=>Failure::ManualComfyUi,
        "Unload external or pinned Ollama runners before generation"=>Failure::PinnedOllama,
        "Unpin RustingStrata before generation"=>Failure::PinnedStrata,
        "Managed ComfyUI exited"=>Failure::ProcessExited,
        "ComfyUI HTTP 400"|"ComfyUI HTTP 422" if stage==Failure::Submit=>Failure::PromptRejected,
        _=>stage,
    };
    code.message().into()
}
fn at<T>(stage:Failure,result:Result<T,String>)->Result<T,String>{result.map_err(|error|public_error(stage,error))}

fn stopped(app: &App, cancel: &watch::Receiver<bool>) -> bool {
    app.task.borrow().closed() || *cancel.borrow() || cancel.has_changed().is_err()
}

/// Do not evict arbitrary Ollama models or explicitly pinned runners.
/// The configured text-retention preference is not an explicit pin.
fn releasable_ollama(loaded: &[ollama::Model]) -> bool {
    loaded.iter().all(|model| context::is_alias(&model.name) && !model.is_pinned())
}

/// Same physical isolation checks as the benchmark paths. A failed
/// residency query is not proof of empty VRAM. No active Lyra text task
/// can start while the generation reservation exists.
fn release_text_models(app: &App) -> Result<(), String> {
    let loaded = at(Failure::OllamaState,app.ollama_service.benchmark_runners())?;
    if !releasable_ollama(&loaded) {
        return Err(Failure::PinnedOllama.message().into());
    }
    if app.strata_models.pinned() {
        return Err(Failure::PinnedStrata.message().into());
    }
    if app.task.borrow().closed() { return Err(Failure::Admission.message().into()); }
    // Generation is not a cold benchmark: keep a healthy idle RS process
    // and its configuration, unloading only resident weights via its API.
    app.strata_models.release_for_generation(app).map_err(|(reason,error)|public_error(reason,error))?;
    if app.task.borrow().closed() { return Err(Failure::Admission.message().into()); }
    for model in &loaded { at(Failure::OllamaUnload,ollama::unload_profile(&model.name))?; }
    if !loaded.is_empty() { at(Failure::OllamaUnload,ollama::wait_unloaded(|_| true))?; }
    if !at(Failure::OllamaState,app.ollama_service.benchmark_runners())?.is_empty(){
        return Err(Failure::OllamaUnload.message().into());
    }
    if at(Failure::StrataVerify,app.strata_models.benchmark_resident(app))?.is_some(){
        return Err(Failure::StrataVerify.message().into());
    }
    Ok(())
}

#[cfg(test)]
fn execute_images(client:&ComfyUi,graph:Value,cancelled:impl FnMut()->bool,progress:impl FnMut(Progress),deadline:Instant)->Result<Outcome,String>{
    execute_outputs(client,graph,&[super::generation_workflows::OutputSpec::legacy_png()],TEST_OUTPUT_LIMITS,None,&std::env::temp_dir(),cancelled,progress,deadline)
}
fn execute_outputs(
    client: &ComfyUi, graph: Value, output_specs:&[super::generation_workflows::OutputSpec], limits:(usize,usize), output_root:Option<&lyra_workspace::remote_fs::Root>, staging:&std::path::Path, mut cancelled: impl FnMut() -> bool,
    mut progress: impl FnMut(Progress), deadline: Instant,
) -> Result<Outcome, String> {
    let (max_file,max_total)=limits;
    if cancelled() { return Ok(Outcome::Cancelled); }
    // Fail before dispatch if the configured staging volume cannot hold the
    // maximum staged result. This is a preflight, not a disk reservation.
    at(Failure::DiskSpace,check_reference_disk_space(staging,max_total))?;
    let id = at(Failure::Submit,client.submit_approved(graph))?;
    let mut unknown_since = None;
    loop {
        if cancelled() { return Ok(Outcome::Cancelled); }
        if Instant::now() >= deadline { return Err(Failure::Deadline.message().into()); }
        let (state,diagnostic)=at(Failure::Poll,client.state_diagnostic(&id))?;
        match state {
            JobState::Queued => { unknown_since = None; progress(Progress::Queued); }
            JobState::Running => { unknown_since = None; progress(Progress::Running); }
            JobState::Succeeded => break,
            JobState::Failed => return Err(diagnostic.unwrap_or(Failure::Execution).message().into()),
            JobState::Cancelled => return Ok(Outcome::Cancelled),
            JobState::Unknown => {
                let since = unknown_since.get_or_insert_with(Instant::now);
                if since.elapsed() >= Duration::from_secs(10) {
                    return Err(Failure::UnknownHistory.message().into());
                }
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    progress(Progress::Downloading);
    // Outputs use anonymous files on the configured staging volume.
    // Free space is a preflight check, not an atomic disk reservation.
    at(Failure::DiskSpace,check_reference_disk_space(staging,max_total))?;
    let mut images = Vec::new();
    let mut bytes = 0usize;
    for output_spec in output_specs{
        if cancelled(){return Ok(Outcome::Cancelled);}
        if Instant::now()>=deadline{return Err(Failure::Deadline.message().into());}
        let outputs=at(Failure::OutputInvalid,client.saved_outputs(&id,output_spec.node.as_deref(),&output_spec.history_key,&output_spec.extension,output_root))?;
        if outputs.is_empty(){return Err(Failure::OutputMissing.message().into());}
        if images.len()+outputs.len()>64{return Err("Too many generated artifacts".into());}
        for output in outputs {
        if cancelled() { return Ok(Outcome::Cancelled); }
        let timeout=deadline.saturating_duration_since(Instant::now()).min(Duration::from_secs(120));
        if timeout.is_zero(){return Err(Failure::Deadline.message().into());}
        let remaining=(max_total-bytes).min(max_file);
        let interrupted=||cancelled()||Instant::now()>=deadline;
        let result=if let Some(root)=output_root{
            output.stage_local(root,&output_spec.media_type,remaining,staging,interrupted)
        }else{
            client.download_artifact(&output,&output_spec.media_type,remaining,timeout,staging,interrupted)
        };
        if cancelled(){return Ok(Outcome::Cancelled);}
        if Instant::now()>=deadline{return Err(Failure::Deadline.message().into());}
        let image=at(Failure::OutputTransfer,result)?;
        if image.media_type != output_spec.media_type { return Err("Registered workflow returned an unexpected media type".into()); }
        bytes=bytes.checked_add(image.byte_size).filter(|n|*n<=max_total).ok_or("Output batch exceeds staging limit")?;
        images.push(GeneratedImage{filename:output.filename().into(),media_type:image.media_type,file:image.file,byte_size:image.byte_size,sha256:image.sha256});
        }
    }
    Ok(Outcome::Completed(images))
}

/// The verified reference upload is private to the admitted generation. A
/// successful job may retain its dedicated process; failure/cancellation
/// still requires confirmed process termination.
#[derive(Default)]
pub(super) struct StagedReferences{
    pub(super) formats:BTreeMap<String,ReferenceFormat>,
    pub(super) directory:Option<tempfile::TempDir>,
}
impl StagedReferences{
    pub(super) fn is_empty(&self)->bool{self.formats.is_empty()}
    pub(super) fn sizes(&self)->Result<Vec<usize>,String>{
        if self.is_empty(){return Ok(vec![]);}
        let dir=self.directory.as_ref().ok_or("Missing staged reference directory")?;
        self.formats.iter().map(|(id,format)|{
            let len=std::fs::metadata(dir.path().join(format!("{id}.{}",format.extension))).map_err(|e|e.to_string())?.len();
            usize::try_from(len).map_err(|_|"Invalid staged file length".to_owned())
        }).collect()
    }
}
/// A directory is owned by exactly one upload or managed process, and
/// disappears on cancellation, failure or release of the process.
pub(super) fn reference_directory(base:&std::path::Path)->Result<tempfile::TempDir,String>{
    tempfile::Builder::new().prefix("lyra-generation-").tempdir_in(base).map_err(|e|e.to_string())
}
#[cfg(unix)]
fn available_reference_space(path:&std::path::Path)->std::io::Result<u64>{
    use std::{ffi::CString,os::unix::ffi::OsStrExt,mem::MaybeUninit};
    let path=CString::new(path.as_os_str().as_bytes()).map_err(std::io::Error::other)?;
    let mut stat=MaybeUninit::<libc::statvfs>::uninit();
    if unsafe{libc::statvfs(path.as_ptr(),stat.as_mut_ptr())}!=0{return Err(std::io::Error::last_os_error());}
    let stat=unsafe{stat.assume_init()};
    Ok((stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64))
}
#[cfg(windows)]
fn available_reference_space(path:&std::path::Path)->std::io::Result<u64>{
    use std::os::windows::ffi::OsStrExt;
    let path:Vec<u16>=path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut available=0u64;
    let ok=unsafe{windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(path.as_ptr(),&mut available,std::ptr::null_mut(),std::ptr::null_mut())};
    if ok==0{return Err(std::io::Error::last_os_error());}
    Ok(available)
}
#[cfg(not(any(unix,windows)))]
fn available_reference_space(_path:&std::path::Path)->std::io::Result<u64>{
    Err(std::io::Error::other("Reference disk space check unavailable"))
}
pub(super) fn check_reference_disk_space(path:&std::path::Path,bytes:usize)->Result<(),String>{
    let available=available_reference_space(path).map_err(|e|format!("Cannot check reference staging disk space: {e}"))?;
    if available<bytes as u64{return Err("Not enough free disk space for generation inputs".into());}
    Ok(())
}
pub(super) fn reference_file(directory:&std::path::Path,id:&str,format:&ReferenceFormat)->Result<File,String>{
    if id.len()!=64||!id.bytes().all(|b|b.is_ascii_digit()||(b'a'..=b'f').contains(&b))||!format.valid(){
        return Err("Invalid reference identity or format".into());
    }
    std::fs::OpenOptions::new().read(true).write(true).create_new(true).open(directory.join(format!("{id}.{}",format.extension))).map_err(|e|e.to_string())
}
/// The native 3D upload inventory enumerates input/3d, while other
/// loaders still consume the root-relative staged name. Keep both names in
/// the same job-owned directory (hard links avoid duplicating large GLBs).
fn stage_3d_upload_aliases(directory:&std::path::Path,formats:&BTreeMap<String,ReferenceFormat>)->Result<(),String>{
    for (id,format) in formats{
        // ComfyUI's 3D input folder convention, independent of node class.
        if !matches!(format.extension.as_str(),"glb"|"gltf"|"obj"|"fbx"|"stl"|"ply"|"spz"|"splat"|"ksplat"){continue}
        if id.len()!=64||!id.bytes().all(|b|b.is_ascii_digit()||(b'a'..=b'f').contains(&b))||!format.valid(){
            return Err("Invalid 3D reference identity or format".into());
        }
        let filename=format!("{id}.{}",format.extension);
        let source=directory.join(&filename);
        let folder=directory.join("3d");
        std::fs::create_dir_all(&folder).map_err(|e|e.to_string())?;
        let target=folder.join(&filename);
        if std::fs::hard_link(&source,&target).is_err(){
            // Some staging volumes do not support hard links. Copy only
            // inside the same private directory, never overwrite a file.
            let mut input=File::open(&source).map_err(|e|e.to_string())?;
            let size=input.metadata().map_err(|e|e.to_string())?.len();
            check_reference_disk_space(directory,usize::try_from(size).map_err(|_|"Invalid staged file length")?)?;
            let mut output=std::fs::OpenOptions::new().write(true).create_new(true).open(&target).map_err(|e|e.to_string())?;
            if std::io::copy(&mut input,&mut output).map_err(|e|e.to_string())?!=size{
                return Err("Incomplete 3D staging copy".into());
            }
        }
    }
    Ok(())
}
/// Find only an owner-installed executable in absolute PATH directories.
fn media_ffmpeg()->Result<std::path::PathBuf,String>{
    let name=if cfg!(windows){"ffmpeg.exe"}else{"ffmpeg"};
    std::env::var_os("PATH").into_iter().flat_map(|p|std::env::split_paths(&p).collect::<Vec<_>>())
        .filter(|p|p.is_absolute()).map(|p|p.join(name)).find(|p|p.is_file())
        .ok_or_else(||"FFmpeg is required on Compute for audio/video normalization".into())
}
fn media_demuxer(format:&ReferenceFormat)->Option<&'static str>{
    match (format.media_type.as_str(),format.extension.as_str()){
        ("audio/wav"|"audio/x-wav","wav")=>Some("wav"),
        ("audio/mpeg","mp3")=>Some("mp3"),
        ("audio/flac","flac")=>Some("flac"),
        ("audio/aac","aac")=>Some("aac"),
        ("audio/ogg"|"audio/opus","ogg"|"opus")=>Some("ogg"),
        ("audio/mp4","m4a"|"mp4")|("video/mp4","mp4")|("video/quicktime","mov")=>Some("mov"),
        ("audio/webm","webm")|("video/webm","webm")|("video/x-matroska","mkv")=>Some("matroska"),
        ("video/x-msvideo","avi")=>Some("avi"),
        _=>None,
    }
}
const IMAGE_NORMALIZER:&str=r#"
import os, sys
from PIL import Image, ImageOps
Image.MAX_IMAGE_PIXELS = 4096 * 4096
with Image.open(sys.argv[1], formats=["PNG","JPEG","WEBP","BMP","TIFF","GIF","AVIF"]) as im:
    if im.width > 4096 or im.height > 4096:
        raise ValueError("Reference image dimensions exceed 4096")
    im.seek(0)
    im = ImageOps.exif_transpose(im)
    im = im.convert("RGBA" if "A" in im.getbands() or "transparency" in im.info else "RGB")
    im.save(sys.argv[2], format="PNG")
"#;
/// Convert only private, already verified staged files, under the same
/// cancellation, disk and byte budgets as generation. No agent commands,
/// URLs, codec arguments, or paths are accepted.
fn normalize_references(app:&App,graph:&Value,directory:&std::path::Path,formats:&BTreeMap<String,ReferenceFormat>,cancel:&watch::Receiver<bool>)->Result<(),String>{
    use std::process::{Command,Stdio};
    let targets=lyra_protocol::client_link::graph_asset_normalizations(graph)?;
    let mut sizes=Vec::new();
    let limits=app.comfyui_service.reference_upload_capability()?;
    let max_file=limits["max_file_bytes"].as_u64().and_then(|v|usize::try_from(v).ok()).ok_or("Missing media file budget")?;
    let max_total=limits["max_total_bytes"].as_u64().and_then(|v|usize::try_from(v).ok()).ok_or("Missing media batch budget")?;
    for (id,format) in formats{
        if stopped(app,cancel){return Err("Media conversion cancelled".into())}
        let input=directory.join(format!("{id}.{}",format.extension));
        let target=targets.get(id).map(String::as_str);
        let name=lyra_protocol::client_link::normalized_reference_name(id,format,target)?;
        let output=directory.join(name);
        let size=if output==input{
            usize::try_from(std::fs::metadata(&input).map_err(|e|e.to_string())?.len()).map_err(|_|"Invalid staged file size")?
        }else{
            let target=target.ok_or("Missing normalization target")?;
            let remaining=max_total.saturating_sub(sizes.iter().copied().sum::<usize>());
            let limit=lyra_protocol::generation::artifact_file_limit(target).min(max_file).min(remaining);
            if limit==0{return Err("Normalized media exceeds remaining transfer budget".into())}
            check_reference_disk_space(directory,limit)?;
            let mut command=if target=="image/png"{
                let mut cmd=Command::new(app.comfyui_service.generation_python()?);
                cmd.args(["-I","-c",IMAGE_NORMALIZER]).arg(&input).arg(&output).stdin(Stdio::null()).stdout(Stdio::null());
                cmd
            }else{
                let demuxer=media_demuxer(format).ok_or("Unsupported audio/video input format for normalization")?;
                let mut cmd=Command::new(media_ffmpeg()?);
                // Only stdin is readable by FFmpeg. Disallow network, playlists,
                // external references, and arbitrary demuxer probing.
                cmd.args(["-hide_banner","-loglevel","error","-nostdin","-xerror","-max_alloc","268435456","-protocol_whitelist","pipe","-f",demuxer,"-i","pipe:0","-map_metadata","-1","-map_chapters","-1","-threads","2"]);
                if target=="audio/wav"{
                    cmd.args(["-map","0:a:0","-vn","-sn","-dn","-c:a","pcm_s16le","-f","wav"]);
                }else if target=="video/mp4"{
                    cmd.args(["-map","0:v:0","-map","0:a:0?","-sn","-dn","-c:v","libx264","-pix_fmt","yuv420p","-c:a","aac","-movflags","+faststart","-f","mp4"]);
                }else{return Err("Unsupported normalization target".into())}
                // Input is a restricted pipe; output is our private, derived
                // path and can be seeked to finalize WAV/MP4 headers.
                cmd.args(["-n","-fs",&limit.to_string()]).arg(&output).stdin(Stdio::from(File::open(&input).map_err(|e|e.to_string())?)).stdout(Stdio::null());
                cmd
            };
            command.current_dir(directory).env("TMP",directory).env("TEMP",directory).env("TMPDIR",directory).stderr(Stdio::null());
            let mut child=command.spawn().map_err(|e|format!("Cannot start media converter: {e}"))?;
            let deadline=Instant::now()+Duration::from_secs(180);
            loop{
                let too_large=std::fs::metadata(&output).is_ok_and(|m|m.len()>=limit as u64);
                if stopped(app,cancel)||Instant::now()>=deadline||too_large{
                    let _=child.kill();let _=child.wait();
                    return Err("Media conversion cancelled or exceeded its time/byte budget".into())
                }
                match child.try_wait(){
                    Ok(Some(status)) if status.success()=>break,
                    Ok(Some(_))=>return Err("Media converter failed; check installed codecs and source format".into()),
                    Ok(None)=>std::thread::sleep(Duration::from_millis(100)),
                    Err(e)=>{let _=child.kill();let _=child.wait();return Err(e.to_string())}
                }
            }
            let size=usize::try_from(std::fs::metadata(&output).map_err(|e|e.to_string())?.len()).map_err(|_|"Invalid converted file size")?;
            if size==0||size>=limit{return Err("Converted media exceeds byte budget".into())}
            if target=="image/png"{
                let mut header=[0u8;24];File::open(&output).and_then(|mut f|f.read_exact(&mut header)).map_err(|_|"Invalid normalized PNG")?;
                if !header.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")||u32::from_be_bytes(header[16..20].try_into().unwrap())>4096||u32::from_be_bytes(header[20..24].try_into().unwrap())>4096{
                    return Err("Invalid normalized PNG dimensions".into())
                }
            }
            size
        };
        sizes.push(size);
        app.comfyui_service.check_reference_sizes(sizes.iter().copied())?;
    }
    Ok(())
}
fn run_reserved(app: &App, scope:GenerationScope, graph: Value, output_specs:Vec<super::generation_workflows::OutputSpec>, restricted: bool, installed_revision:Option<String>, references:StagedReferences, cancel: &watch::Receiver<bool>, progress: &watch::Sender<Progress>) -> (Result<Outcome, String>, bool) {
    let has_references=!references.is_empty();
    let formats=references.formats.clone();
    let mut output_root=None;
    let mut lifecycle_touched=false;
    let prepared = (|| {
        if stopped(app, cancel) { return Ok(false); }
        at(Failure::Settings,app.comfyui_service.check_generation_start())?;
        progress.send_replace(Progress::ReleasingTextModels);
        at(Failure::TextIsolation,release_text_models(app))?;
        if stopped(app, cancel) { return Ok(false); }
        progress.send_replace(Progress::Starting);
        let input=if installed_revision.is_some()&&references.directory.is_none(){Some(reference_directory(&app.comfyui_service.generation_temp_base()?)?)}else{references.directory};
        if installed_revision.is_some()&&!formats.is_empty(){
            let directory=input.as_ref().ok_or("Missing staged reference directory")?;
            at(Failure::ReferenceBinding,stage_3d_upload_aliases(directory.path(),&formats))?;
            if graph.get("normalizations").is_some(){
                let result=normalize_references(app,&graph,directory.path(),&formats,cancel);
                if stopped(app,cancel){return Ok(false)}
                at(Failure::ReferenceBinding,result)?;
            }
        }
        lifecycle_touched=true;
        output_root=Some(at(Failure::Startup,app.comfyui_service.start_generation_job(scope,restricted,installed_revision.is_some(),input,|| !stopped(app,cancel)))?);
        Ok::<_, String>(true)
    })();
    match prepared {
        Ok(false) => return (Ok(Outcome::Cancelled), true),
        Err(error) => {
            if lifecycle_touched {
                match app.comfyui_service.release_generation_for_text(){
                    Ok(_)=>return (Err(error),true),
                    Err(cleanup)=>return (Err(format!("{error}; ComfyUI cleanup: {cleanup}")),false)
                }
            }
            return (Err(error),true)
        },
        Ok(true) => {}
    }
    let result = (|| {
        let deadline = Instant::now() + STARTUP_TIMEOUT;
        let client = loop {
            if stopped(app, cancel) { return Ok(Outcome::Cancelled); }
            if Instant::now() >= deadline { return Err(Failure::StartupTimeout.message().into()); }
            let client = at(Failure::Startup,app.comfyui_service.generation_client())?;
            if client.health().is_ok() { break client; }
            std::thread::sleep(Duration::from_millis(400));
        };
        let inventory=at(Failure::Inventory,client.object_info())?;
        if !restricted&&!has_references { at(Failure::Inventory,app.generation_workflows.observe_inventory(&inventory))?; }
        let graph=if let Some(revision)=&installed_revision{
            if !at(Failure::Permission,app.comfyui_service.autonomous_enabled())?{return Err(Failure::Permission.message().into())}
            let checked=at(Failure::LiveGraph,super::generation_workflows::Store::check_live_installed(&graph,&inventory))?;
            if &checked.revision!=revision{return Err(Failure::LiveGraph.message().into())}
            let bound=at(Failure::ReferenceBinding,checked.bind(&formats,&inventory))?;
            // Validate actual staged filenames and the selected dynamic input
            // schemas with the same validator used for the original graph.
            let mut bound_envelope=checked.graph.clone();
            bound_envelope["nodes"]=bound.clone();
            bound_envelope.as_object_mut().ok_or("Missing installed graph envelope")?.remove("assets");
            bound_envelope.as_object_mut().ok_or("Missing installed graph envelope")?.remove("normalizations");
            at(Failure::LiveGraph,super::generation_workflows::Store::check_live_installed(&bound_envelope,&inventory))?;
            bound
        }else if restricted {
            at(Failure::LiveGraph,super::client_workflows::validate(&graph,&super::client_workflows::Inventory::observe(&inventory)))?.into_graph()
        } else {
            if let Some((id,revision))=output_specs.first().and_then(|s|s.registered.as_ref()){
                at(Failure::LiveGraph,app.generation_workflows.check_live_registration(id,revision,&inventory))?;
            }
            at(Failure::LiveGraph,super::generation_workflows::validate_inventory(&graph,&inventory))?;
            graph
        };
        execute_outputs(&client, graph, &output_specs, at(Failure::Settings,app.comfyui_service.output_limits())?, output_root.as_ref(), &at(Failure::DiskSpace,app.comfyui_service.generation_temp_base())?, || stopped(app, cancel),
            |phase| { progress.send_replace(phase); }, Instant::now() + JOB_TIMEOUT)
    })();
    // Success with a verified idle queue is a safe admission boundary.
    // Keep the last generator resident; never retain an uncertain or failed job.
    if matches!(&result,Ok(Outcome::Completed(_)))&&!stopped(app,cancel)
        &&app.comfyui_service.generation_idle().unwrap_or(false){
        return (result,true)
    }
    progress.send_replace(Progress::ReleasingGenerator);
    match app.comfyui_service.stop() {
        Ok(()) => (result, true),
        Err(cleanup) => {
            let message = match result {
                Ok(_) => format!("ComfyUI cleanup: {cleanup}"),
                Err(error) => format!("{error}; ComfyUI cleanup: {cleanup}"),
            };
            (Err(message), false)
        }
    }
}

/// Discover inventory without evicting any resident text model. The independent
/// task owns physical admission and verifies cleanup of its discovery process.
pub(super) async fn ensure_inventory(app:Arc<App>)->Result<(),String>{
    if app.generation_workflows.has_inventory()?{return Ok(())}
    tokio::spawn(async move{
        let admission=app.context_admission.try_lock().map_err(|_|"Compute busy; retry inventory discovery when idle")?;
        if app.generation_workflows.has_inventory()?{return Ok(())}
        {
            let state=app.task.borrow();
            if state.closed()||state.busy()||state.active_delegation_count()!=0||app.other_scope_busy(){return Err("Compute busy; retry inventory discovery when idle".into())}
        }
        if let Some(client)=app.comfyui_service.inventory_client()?{
            let store=app.clone();
            let result=tokio::task::spawn_blocking(move||store.generation_workflows.observe_inventory(&client.object_info()?)).await.map_err(|e|e.to_string())?;
            drop(admission);
            return result
        }
        if !app.comfyui_service.autonomous_enabled()?{return Err("Start ComfyUI on Compute or enable autonomous generation".into())}
        if !app.task.send_if_modified(|state|state.begin_generation()){return Err("Compute busy".into())}
        drop(admission);
        let store=app.clone();
        let worker=tokio::task::spawn_blocking(move||{
            let mut started=false;
            let result=(||{
                store.comfyui_service.check_generation_start()?;
                let cpu_only=!store.ollama_service.benchmark_runners()?.is_empty()||store.strata_models.benchmark_resident(&store)?.is_some();
                store.comfyui_service.start_inventory(cpu_only,reference_directory(&store.comfyui_service.generation_temp_base()?)?,||!store.task.borrow().closed())?;
                started=true;
                let deadline=Instant::now()+STARTUP_TIMEOUT;
                loop{
                    if store.task.borrow().closed(){return Err("Compute is stopping".into())}
                    if Instant::now()>=deadline{return Err("ComfyUI inventory startup timed out".into())}
                    let client=store.comfyui_service.generation_client()?;
                    if client.health().is_ok(){return store.generation_workflows.observe_inventory(&client.object_info()?)}
                    std::thread::sleep(Duration::from_millis(400));
                }
            })();
            if !started{return (result,true)}
            match store.comfyui_service.stop(){Ok(())=>(result,true),Err(e)=>(Err(format!("Inventory cleanup: {e}")),false)}
        }).await;
        let (result,clean)=worker.unwrap_or_else(|e|(Err(format!("Inventory worker failed: {e}")),false));
        app.metrics.lock().await.invalidate();
        app.task.send_modify(|state|state.finish_generation(clean));
        result
    }).await.map_err(|e|e.to_string())?
}

/// Spawn a supervised operation so dropping the caller's future cannot
/// release admission while the blocking provider request is in flight.
/// The caller must retain the cancellation sender for the life of the job.
/// No production submit route is wired until registered workflow and
/// chat ownership checks are implemented.
enum Submission {
    Registered { operation:String, revision:String, values:Map<String,Value>,references:StagedReferences },
    Client { graph:Value, revision:String, references:StagedReferences },
}
impl Submission {
    fn prepare(&self,app:&App)->Result<Value,String>{
        match self {
            Self::Registered{operation,revision,values,references}=>{
                if references.is_empty(){app.generation_workflows.prepare(operation,revision,values)}else{app.generation_workflows.prepare_references(operation,revision,values,&references.formats)}
            },
            Self::Client{graph,revision,references}=>{
                if lyra_protocol::client_link::installed_graph(graph){
                    let checked=validate_installed_submission(app,graph,revision,&references.formats)?;
                    return Ok(checked);
                }
                if !references.is_empty(){return Err("Restricted client graphs cannot receive references".into())}
                let checked=app.generation_workflows.validate_client(graph)?;
                if checked.revision()?!=*revision {return Err("Client workflow changed after validation".into());}
                Ok(checked.into_graph())
            }
        }
    }
}

pub(super) fn spawn_registered_images(
    app: Arc<App>, scope:GenerationScope, operation: String, revision: String, values: Map<String, Value>,
    cancel: watch::Receiver<bool>, progress: watch::Sender<Progress>,
) -> Result<tokio::task::JoinHandle<Result<Outcome, String>>, String> {
    spawn_images(app,scope,Submission::Registered{operation,revision,values,references:StagedReferences::default()},cancel,progress)
}

pub(super) fn decode_references(items:Vec<GenerationReference>,base:&std::path::Path)->Result<StagedReferences,String>{
    if !valid_generation_references(&items){return Err("Invalid reference manifest".into());}
    let directory=reference_directory(base)?;
    check_reference_disk_space(directory.path(),items.iter().map(|r|r.data.len()/4*3).sum())?;
    let mut total=0usize;let mut formats=BTreeMap::new();
    for item in items{
        let format=item.effective_format();
        let bytes=STANDARD.decode(item.data).map_err(|_|"Invalid reference encoding")?;
        total=total.checked_add(bytes.len()).filter(|n|*n<=GENERATION_REFERENCE_MAX_BYTES).ok_or("Reference byte budget exceeded")?;
        let mut file=reference_file(directory.path(),&item.id,&format)?;
        file.write_all(&bytes).map_err(|e|e.to_string())?;
        verified_reference_file(&item.id,&format,bytes.len(),&mut file)?;
        formats.insert(item.id,format);
    }
    Ok(StagedReferences{formats,directory:Some(directory)})
}
/// Re-read private staged files in bounded blocks, verifying actual bytes
/// rather than trusting client-provided hashes or chunk metadata.
pub(super) fn verified_reference_file(id:&str,format:&ReferenceFormat,len:usize,file:&mut File)->Result<(),String>{
    if !format.valid()||!lyra_protocol::generation::artifact_size_valid(&format.media_type,len)||file.metadata().map_err(|e|e.to_string())?.len()!=len as u64{
        return Err("Invalid reference format or length".into());
    }
    if format.media_type=="image/png"{
        let mut header=[0u8;33];
        file.seek(SeekFrom::Start(0)).and_then(|_|file.read_exact(&mut header)).map_err(|_|"Invalid reference PNG header")?;
        if !header.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"){return Err("Reference must be PNG".into());}
        let width=u32::from_be_bytes(header[16..20].try_into().unwrap());
        let height=u32::from_be_bytes(header[20..24].try_into().unwrap());
        if width==0||height==0||width>4096||height>4096||width as u64*height as u64>16*1024*1024{return Err("Reference PNG dimensions exceed limit".into());}
    }else if format.media_type==lyra_protocol::generation::GLB_MEDIA_TYPE&&!lyra_protocol::generation::valid_glb_reader(&mut *file,len as u64){
        return Err("Invalid reference GLB container".into());
    }
    file.seek(SeekFrom::Start(0)).map_err(|e|e.to_string())?;
    let mut digest=ring::digest::Context::new(&ring::digest::SHA256);
    let mut buf=vec![0u8;lyra_protocol::client_link::GENERATION_CHUNK_BYTES];
    let mut count=0usize;
    loop{
        let n=file.read(&mut buf).map_err(|e|e.to_string())?;
        if n==0{break;}
        count=count.checked_add(n).filter(|n|*n<=len).ok_or("Reference length changed")?;
        digest.update(&buf[..n]);
    }
    let hash=digest.finish().as_ref().iter().map(|b|format!("{b:02x}")).collect::<Vec<_>>().join("");
    if count!=len||hash!=id{return Err("Reference digest mismatch".into());}
    Ok(())
}
pub(super) fn spawn_staged_references(app:Arc<App>,scope:GenerationScope,operation:String,revision:String,values:Map<String,Value>,references:StagedReferences,
    cancel:watch::Receiver<bool>,progress:watch::Sender<Progress>)->Result<tokio::task::JoinHandle<Result<Outcome,String>>,String>{
    spawn_images(app,scope,Submission::Registered{operation,revision,values,references},cancel,progress)
}

/// Internal execution entry point only; chat-bound authenticated job routing
/// must call this after project/user policy checks. No registration required.
pub(super) fn spawn_client_images(
    app:Arc<App>,scope:GenerationScope,graph:Value,revision:String,cancel:watch::Receiver<bool>,progress:watch::Sender<Progress>,
)->Result<tokio::task::JoinHandle<Result<Outcome,String>>,String>{
    spawn_client_references(app,scope,graph,revision,StagedReferences::default(),cancel,progress)
}
pub(super) fn validate_installed_submission(app:&App,graph:&Value,revision:&str,formats:&BTreeMap<String,ReferenceFormat>)->Result<Value,String>{
    if !app.comfyui_service.autonomous_enabled()?{return Err("Enable autonomous installed-node generation on Compute".into())}
    let checked=app.generation_workflows.validate_installed(graph)?;
    if checked.revision!=revision||&checked.assets!=formats{return Err("Installed graph revision or staged reference manifest changed".into())}
    Ok(checked.graph)
}
pub(super) fn spawn_client_references(app:Arc<App>,scope:GenerationScope,graph:Value,revision:String,references:StagedReferences,cancel:watch::Receiver<bool>,progress:watch::Sender<Progress>)->Result<tokio::task::JoinHandle<Result<Outcome,String>>,String>{
    spawn_images(app,scope,Submission::Client{graph,revision,references},cancel,progress)
}

fn spawn_images(app:Arc<App>,scope:GenerationScope,submission:Submission,mut cancel:watch::Receiver<bool>,progress:watch::Sender<Progress>)
    ->Result<tokio::task::JoinHandle<Result<Outcome,String>>,String>{
    if !app.comfyui_service.paired_generation_enabled()? {return Err("Paired generation is disabled in Compute settings".into());}
    submission.prepare(&app)?;
    Ok(tokio::spawn(async move {
        progress.send_replace(Progress::Waiting);
        if stopped(&app, &cancel) { return Ok(Outcome::Cancelled); }
        let admission = tokio::select! {
            guard = inference_admission::acquire(&app) => at(Failure::Admission,guard)?,
            _ = cancel.wait_for(|value| *value) => return Ok(Outcome::Cancelled),
        };
        if stopped(&app, &cancel) { return Ok(Outcome::Cancelled); }
        // Resolve again under admission: an owner may have replaced/removed
        // the workflow while this job was waiting.
        if !at(Failure::Permission,app.comfyui_service.paired_generation_enabled())? {return Err(Failure::Permission.message().into());}
        let graph = at(Failure::LiveGraph,submission.prepare(&app))?;
        let output_specs=match &submission{
            Submission::Registered{operation,revision,..}=>app.generation_workflows.output_specs(operation,revision)?,
            Submission::Client{graph,..} if lyra_protocol::client_link::installed_graph(graph)=>app.generation_workflows.validate_installed(graph)?.outputs,
            Submission::Client{..}=>vec![super::generation_workflows::OutputSpec::legacy_png()],
        };
        let installed_revision=match &submission{Submission::Client{graph,revision,..} if lyra_protocol::client_link::installed_graph(graph)=>Some(revision.clone()),_=>None};
        let restricted=matches!(&submission,Submission::Client{..})&&installed_revision.is_none();
        let references=match submission{Submission::Registered{references,..}|Submission::Client{references,..}=>references};
        if !app.task.send_if_modified(|state| state.begin_generation()) {
            return Err(Failure::Admission.message().into());
        }
        drop(admission);
        let store = app.clone();
        let result = tokio::task::spawn_blocking(move || run_reserved(&store, scope, graph, output_specs, restricted, installed_revision, references, &cancel, &progress)).await;
        // A panic/failed worker does not prove process cleanup. Keep the
        // physical reservation fail-closed until local owner recovery.
        let (outcome, clean) = match result {
            Ok(result) => result,
            Err(error) => (Err(format!("Generation worker failed: {error}")), false),
        };
        app.metrics.lock().await.invalidate();
        app.task.send_modify(|state| state.finish_generation(clean));
        outcome
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{io::{Read, Write}, net::TcpListener};

    const ID: &str = "01234567-89ab-cdef-0123-456789abcdef";
    fn graph() -> Value { json!({"1":{"class_type":"SaveImage","inputs":{}}}) }
    fn mock(responses: Vec<(&'static str, Vec<u8>)>) -> (ComfyUi, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = ComfyUi::with_timeout(listener.local_addr().unwrap(), Duration::from_secs(3)).unwrap();
        let thread = std::thread::spawn(move || {
            for (route, body) in responses {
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
                assert!(header.starts_with(route), "{header}");
                let size = header.lines().find_map(|line| {
                    let (key, value) = line.split_once(':')?;
                    key.eq_ignore_ascii_case("content-length").then(|| value.trim().parse::<usize>().unwrap())
                }).unwrap_or(0);
                let mut request_body = vec![0; size];
                stream.read_exact(&mut request_body).unwrap();
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
                stream.write_all(&body).unwrap();
            }
        });
        (client, thread)
    }

    fn bytes(value: Value) -> Vec<u8> { serde_json::to_vec(&value).unwrap() }

    #[test]
    fn generation_reuse_requires_verified_idle_queue(){
        let (client,thread)=mock(vec![
            ("GET /queue ",bytes(json!({"queue_running":[],"queue_pending":[]}))),
            ("GET /queue ",bytes(json!({"queue_running":[],"queue_pending":[[1,ID]]}))),
            ("GET /queue ",bytes(json!({"queue_running":[[1,ID]],"queue_pending":[]}))),
            ("GET /queue ",bytes(json!({"queue_running":[]}))),
        ]);
        assert!(client.queue_idle().unwrap());
        assert!(!client.queue_idle().unwrap());
        assert!(!client.queue_idle().unwrap());
        assert!(client.queue_idle().is_err());
        thread.join().unwrap();
    }

    #[test]
    fn public_generation_errors_keep_specific_known_cause_without_local_data(){
        assert_eq!(public_error(Failure::Settings,"Stop the manually started ComfyUI before a Lyra generation job".into()),Failure::ManualComfyUi.message());
        assert_eq!(public_error(Failure::TextIsolation,"Unpin RustingStrata before generation".into()),Failure::PinnedStrata.message());
        assert_eq!(public_error(Failure::LiveGraph,"private file path".into()),Failure::LiveGraph.message());
        assert_eq!(public_error(Failure::Submit,"ComfyUI HTTP 400".into()),Failure::PromptRejected.message());
    }
    #[test]
    fn failed_execution_returns_native_error_category(){
        let entry=bytes(json!({(ID):{"status":{"status_str":"error","messages":[["execution_error",{"exception_type":"torch.OutOfMemoryError","exception_message":"private data"}]]}}}));
        let (client,thread)=mock(vec![
            ("POST /prompt ",bytes(json!({"prompt_id":ID}))),
            ("GET /queue ",bytes(json!({"queue_running":[],"queue_pending":[]}))),
            ("GET /history/",entry),
        ]);
        assert_eq!(execute_images(&client,graph(),||false,|_|{},Instant::now()+Duration::from_secs(10)).unwrap_err(),Failure::OutOfMemory.message());
        thread.join().unwrap();
    }
    #[test]
    fn native_3d_upload_aliases_keep_original_staged_names(){
        let base=tempfile::tempdir().unwrap();
        let dir=reference_directory(base.path()).unwrap();
        let id="a".repeat(64);
        let image="b".repeat(64);
        let mesh=ReferenceFormat{media_type:"model/gltf-binary".into(),extension:"glb".into()};
        let formats=BTreeMap::from([(id.clone(),mesh),(image.clone(),ReferenceFormat::png())]);
        let filename=format!("{id}.glb");
        std::fs::write(dir.path().join(&filename),b"staged mesh").unwrap();
        std::fs::write(dir.path().join(format!("{image}.png")),b"staged image").unwrap();
        stage_3d_upload_aliases(dir.path(),&formats).unwrap();
        assert_eq!(std::fs::read(dir.path().join(&filename)).unwrap(),b"staged mesh");
        assert_eq!(std::fs::read(dir.path().join("3d").join(&filename)).unwrap(),b"staged mesh");
        assert!(!dir.path().join("3d").join(format!("{image}.png")).exists());
        assert!(stage_3d_upload_aliases(dir.path(),&formats).is_err());
    }
    #[test]
    fn staged_directory_is_private_owned_and_disk_check_fails_closed(){
        let base=tempfile::tempdir().unwrap();
        let dir=reference_directory(base.path()).unwrap();
        assert!(dir.path().starts_with(base.path()));
        assert!(check_reference_disk_space(dir.path(),0).is_ok());
        assert!(check_reference_disk_space(&dir.path().join("missing"),0).is_err());
        let path=dir.path().to_owned();
        assert!(reference_file(&path,"../escape",&ReferenceFormat::png()).is_err());
        let id="a".repeat(64);
        let file=reference_file(&path,&id,&ReferenceFormat::png()).unwrap();
        assert!(reference_file(&path,&id,&ReferenceFormat::png()).is_err());
        drop(file);drop(dir);assert!(!path.exists());
    }
    #[test]
    fn reference_transport_verifies_content_identity_and_bounded_dimensions(){
        let png=STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jR9sAAAAASUVORK5CYII=").unwrap();
        let make=|bytes:&[u8]|GenerationReference{id:ring::digest::digest(&ring::digest::SHA256,bytes).as_ref().iter().map(|b|format!("{b:02x}")).collect::<Vec<_>>().join(""),data:STANDARD.encode(bytes),format:None};
        let item=make(&png);
        let staged=decode_references(vec![item.clone()],&std::env::temp_dir()).unwrap();
        assert_eq!(std::fs::read(staged.directory.as_ref().unwrap().path().join(format!("{}.png",item.id))).unwrap(),png);
        let mut bad=item.clone();bad.id="f".repeat(64);assert!(decode_references(vec![bad],&std::env::temp_dir()).is_err());
        let mut bad=item.clone();bad.id="../test.png".into();assert!(decode_references(vec![bad],&std::env::temp_dir()).is_err());
        assert!(decode_references(vec![item.clone(),item],&std::env::temp_dir()).is_err());
        let mut huge=png.clone();huge[16..20].copy_from_slice(&4097u32.to_be_bytes());
        assert!(decode_references(vec![make(&huge)],&std::env::temp_dir()).is_err());
        assert!(decode_references(vec![make(b"not png")],&std::env::temp_dir()).is_err());
        let mut custom=make(b"opaque custom data");custom.format=Some(ReferenceFormat{media_type:"application/x-motion".into(),extension:"motion".into()});
        let staged=decode_references(vec![custom.clone()],&std::env::temp_dir()).unwrap();
        assert_eq!(std::fs::read(staged.directory.as_ref().unwrap().path().join(format!("{}.motion",custom.id))).unwrap(),b"opaque custom data");
        custom.format.as_mut().unwrap().extension="../bad".into();assert!(decode_references(vec![custom],&std::env::temp_dir()).is_err());
    }

    #[test]
    fn image_job_submits_once_polls_and_downloads_saved_output() {
        let entry = bytes(json!({(ID):{"status":{"status_str":"success","completed":true},"outputs":{"1":{"images":[{"filename":"out.png","subfolder":"","type":"output"}]}}}}));
        let png = b"\x89PNG\r\n\x1a\nmock".to_vec();
        let (client, thread) = mock(vec![
            ("POST /prompt ", bytes(json!({"prompt_id":ID}))),
            ("GET /queue ", bytes(json!({"queue_running":[[1,ID]],"queue_pending":[]}))),
            ("GET /queue ", bytes(json!({"queue_running":[],"queue_pending":[]}))),
            ("GET /history/", entry.clone()),
            ("GET /history/", entry),
            ("GET /view?", png.clone()),
        ]);
        let mut phases = Vec::new();
        let result = execute_images(&client, graph(), || false, |p| phases.push(p), Instant::now() + Duration::from_secs(10)).unwrap();
        let Outcome::Completed(images) = result else { panic!("expected images"); };
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].filename, "out.png");
        assert_eq!(images[0].media_type, "image/png");
        let mut actual=Vec::new();(&images[0].file).read_to_end(&mut actual).unwrap();assert_eq!(actual,png);
        assert_eq!(images[0].byte_size,png.len());
        assert_eq!(phases, vec![Progress::Running, Progress::Downloading]);
        thread.join().unwrap();
    }

    #[test]
    fn one_execution_retrieves_multiple_declared_output_lists(){
        use super::super::generation_workflows::OutputSpec;
        let entry=bytes(json!({(ID):{"status":{"status_str":"success","completed":true},"outputs":{"1":{"images":[{"filename":"out.png","subfolder":"","type":"output"}],"motions":[{"filename":"walk.motion","subfolder":"","type":"output"}]}}}}));
        let png=b"\x89PNG\r\n\x1a\nmock".to_vec();let motion=b"opaque motion".to_vec();
        let (client,thread)=mock(vec![
            ("POST /prompt ",bytes(json!({"prompt_id":ID}))),
            ("GET /queue ",bytes(json!({"queue_running":[],"queue_pending":[]}))),
            ("GET /history/",entry.clone()),
            ("GET /history/",entry.clone()),("GET /view?",png.clone()),
            ("GET /history/",entry),("GET /view?",motion.clone())
        ]);
        let specs=vec![OutputSpec{media_type:"image/png".into(),node:Some("1".into()),history_key:"images".into(),registered:None,extension:"png".into()},
            OutputSpec{media_type:"application/x-motion".into(),node:Some("1".into()),history_key:"motions".into(),registered:None,extension:"motion".into()}];
        let Outcome::Completed(files)=execute_outputs(&client,graph(),&specs,TEST_OUTPUT_LIMITS,None,&std::env::temp_dir(),||false,|_|{},Instant::now()+Duration::from_secs(10)).unwrap() else{panic!("expected artifacts")};
        assert_eq!(files.len(),2);
        let mut actual=Vec::new();(&files[0].file).read_to_end(&mut actual).unwrap();assert_eq!(actual,png);
        actual.clear();(&files[1].file).read_to_end(&mut actual).unwrap();assert_eq!(actual,motion);
        assert_eq!(files[1].media_type,"application/x-motion");
        thread.join().unwrap();
    }
    #[test]
    fn cancellation_after_submission_never_resubmits_or_claims_provider_stopped() {
        let (client, thread) = mock(vec![("POST /prompt ", bytes(json!({"prompt_id":ID})))]);
        let mut checks = 0;
        let result = execute_images(&client, graph(), || { checks += 1; checks > 1 },
            |_| {}, Instant::now() + Duration::from_secs(10)).unwrap();
        // Internal cancellation outcome is returned to the caller only after
        // run_reserved has confirmed termination of its dedicated process.
        assert!(matches!(result, Outcome::Cancelled));
        thread.join().unwrap();
    }
}
