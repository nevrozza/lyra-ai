//! Owner-managed local ComfyUI process. No remote execution/configuration.
//! Starting a server is not permission to submit generation jobs.
use std::{fs, io::{self, Read, Seek, SeekFrom}, net::{Ipv4Addr, SocketAddr, TcpListener}, path::{Path, PathBuf}, process::Stdio,
    sync::{Arc, Mutex}, time::{Duration, Instant}};
use axum::{Json, Router, extract::State as ExtractState, http::StatusCode, routing::get};
use serde::{Deserialize, Serialize};
use tokio::process::Command;
use lyra_workspace::process_tree::ManagedChild;
use crate::comfyui::ComfyUi;
use super::App;

const STARTUP_GRACE: Duration = Duration::from_secs(120);
const LOG_TAIL_BYTES: u64 = 64 * 1024;

#[derive(Debug, Serialize)]
struct LogTail {
    text: String,
    truncated: bool,
    exists: bool,
}

impl LogTail {
    fn missing() -> Self {
        Self { text: String::new(), truncated: false, exists: false }
    }
}

// Read only the fixed managed log under a pinned owner-selected storage root.
// This never starts ComfyUI, follows arbitrary supplied paths, or reads the whole log.
fn read_log_tail(base: &Path) -> io::Result<LogTail> {
    let result: io::Result<LogTail> = (|| {
        let root = lyra_workspace::remote_fs::Root::capture(&base.canonicalize()?)?;
        let (_, mut file) = root.open_read(Path::new("logs/comfyui.log"))?;
        let end = file.metadata()?.len();
        let start = end.saturating_sub(LOG_TAIL_BYTES);
        file.seek(SeekFrom::Start(start))?;
        let mut bytes = Vec::new();
        file.take(end - start).read_to_end(&mut bytes)?;
        root.check()?;
        // Python can emit escapes or carriage returns with progress updates.
        // Show plain text, skipping a partial first line when a newline exists.
        let visible = if start > 0 {
            bytes.iter().position(|&b| b == b'\n')
                .filter(|&i| i + 1 < bytes.len())
                .map_or(bytes.as_slice(), |i| &bytes[i + 1..])
        } else {
            bytes.as_slice()
        };
        let text = String::from_utf8_lossy(visible).replace("\r\n", "\n").replace('\r', "\n")
            .chars().filter(|&c| !c.is_control() || matches!(c, '\n' | '\t')).collect();
        Ok(LogTail { text, truncated: start > 0, exists: true })
    })();
    match result {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(LogTail::missing()),
        other => other,
    }
}

const MIB:usize=1024*1024;
#[derive(Clone,Debug,PartialEq,Eq,Deserialize,Serialize)]
#[serde(default,deny_unknown_fields)]
struct ReferenceLimits{
    max_count:usize,
    max_file_mib:usize,
    max_total_mib:usize,
}
impl Default for ReferenceLimits{
    fn default()->Self{
        use lyra_protocol::client_link::*;
        Self{max_count:GENERATION_UPLOAD_MAX_COUNT,max_file_mib:32,max_total_mib:64}
    }
}
impl ReferenceLimits{
    fn validate(&self)->Result<(),String>{
        use lyra_protocol::client_link::*;
        let ceiling=Self{max_count:GENERATION_UPLOAD_MAX_COUNT,max_file_mib:GENERATION_UPLOAD_MAX_FILE/MIB,max_total_mib:GENERATION_UPLOAD_MAX_BYTES/MIB};
        if self.max_count==0||self.max_count>ceiling.max_count||self.max_file_mib==0||self.max_file_mib>ceiling.max_file_mib||
            self.max_total_mib<self.max_file_mib||self.max_total_mib>ceiling.max_total_mib{
            return Err("Некорректные лимиты входных артефактов Compute.".into());
        }
        Ok(())
    }
    fn check(&self,sizes:impl IntoIterator<Item=usize>)->Result<(),String>{
        self.validate()?;
        let mut count=0usize;let mut total=0usize;
        for size in sizes{
            count+=1;
            if count>self.max_count||size==0||size>self.max_file_mib*MIB{return Err("Compute reference count or file limit exceeded".into());}
            total=total.checked_add(size).filter(|n|*n<=self.max_total_mib*MIB).ok_or("Compute reference total limit exceeded")?;
        }
        Ok(())
    }
}
type HttpError = (StatusCode, String);

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct Settings {
    python: Option<PathBuf>,
    directory: Option<PathBuf>,
    generation_directory: Option<PathBuf>,
    allow_paired_generation: bool,
    allow_installed_node_graphs: bool,
    reference_limits:ReferenceLimits,
    output_limits:OutputLimits,
}
#[derive(Clone,Debug,PartialEq,Eq,Deserialize,Serialize)]
#[serde(default,deny_unknown_fields)]
struct OutputLimits{max_file_mib:usize,max_total_mib:usize}
impl Default for OutputLimits{
    fn default()->Self{Self{max_file_mib:32,max_total_mib:64}}
}
impl OutputLimits{
    fn validate(&self)->Result<(),String>{
        use lyra_protocol::generation::*;
        if self.max_file_mib==0||self.max_file_mib>ARTIFACT_MAX_FILE/MIB||self.max_total_mib<self.max_file_mib||self.max_total_mib>ARTIFACT_MAX_BATCH/MIB{
            return Err("Некорректные лимиты выходных артефактов Compute.".into());
        }
        Ok(())
    }
}

impl Settings {
    fn load(path: &Path) -> io::Result<Self> {
        match fs::File::open(path) {
            Ok(file) => serde_json::from_reader(file).map_err(io::Error::other),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    fn validate(&self) -> Result<(), String> {
        self.reference_limits.validate()?;self.output_limits.validate()?;
        if let Some(path)=&self.generation_directory{
            if !path.is_absolute()||path.exists()&&!path.is_dir(){return Err("Укажи абсолютный путь к папке данных генерации.".into())}
        }
        if let Some(python) = &self.python {
            if !python.is_absolute() || !python.is_file() {
                return Err("Укажи абсолютный путь к установленному Python.".into());
            }
            #[cfg(windows)]
            if !python.extension().and_then(|v| v.to_str()).is_some_and(|v| v.eq_ignore_ascii_case("exe")) {
                return Err("Выбери python.exe, а не BAT или CMD.".into());
            }
        }
        if let Some(directory) = &self.directory {
            if !directory.is_absolute() || !directory.is_dir() || !directory.join("main.py").is_file() {
                return Err("Укажи папку ComfyUI, содержащую main.py.".into());
            }
        }
        Ok(())
    }

    fn storage_subdir(&self,name:&str)->Result<Option<PathBuf>,String>{
        let Some(base)=&self.generation_directory else{return Ok(None)};
        if !base.is_absolute(){return Err("Generation storage must be an absolute directory".into())}
        let path=base.join(name);
        fs::create_dir_all(&path).map_err(|e|format!("Cannot create generation storage: {e}"))?;
        Ok(Some(path.canonicalize().map_err(|e|e.to_string())?))
    }

    fn log_path(&self,default:&Path)->PathBuf{
        self.generation_directory.as_ref().map(|base|base.join("logs/comfyui.log")).unwrap_or_else(||default.to_path_buf())
    }

    fn configure_storage(&self,command:&mut Command,input:Option<&Path>,output:Option<&Path>)->Result<Option<tempfile::TempDir>,String>{
        if let Some(dir)=input{command.arg("--input-directory").arg(dir);}
        else if let Some(dir)=self.storage_subdir("input")?{command.arg("--input-directory").arg(dir);}
        if let Some(dir)=output{command.arg("--output-directory").arg(dir);}
        else if let Some(dir)=self.storage_subdir("output")?{command.arg("--output-directory").arg(dir);}
        // Never mutate the parent process environment or global Windows TEMP.
        // Keep Python/ComfyUI scratch space owned by the managed process.
        let process_temp=if let Some(base)=self.storage_subdir("temp")?{
            let dir=tempfile::Builder::new().prefix("lyra-comfy-").tempdir_in(base).map_err(|e|e.to_string())?;
            let scratch=dir.path().join("scratch");
            fs::create_dir(&scratch).map_err(|e|e.to_string())?;
            command.arg("--temp-directory").arg(dir.path());
            let scratch_for_child=child_scratch_path(&scratch);
            for key in ["TEMP","TMP","TMPDIR"]{command.env(key,&scratch_for_child);}
            let cache=self.storage_subdir("cache")?.expect("configured storage");
            command.env("PYTHONPYCACHEPREFIX",cache.join("pycache"));
            // Honor explicit model cache locations; otherwise keep common
            // implicit library caches off the system volume as well.
            for (key,folder) in [("XDG_CACHE_HOME","xdg"),("HF_HOME","huggingface"),("TORCH_HOME","torch"),("TRITON_CACHE_DIR","triton"),("CUDA_CACHE_PATH","cuda"),("TORCHINDUCTOR_CACHE_DIR","torchinductor")]{
                if std::env::var_os(key).is_none(){
                    let path=cache.join(folder);
                    fs::create_dir_all(&path).map_err(|e|e.to_string())?;
                    command.env(key,path);
                }
            }
            Some(dir)
        }else{None};
        Ok(process_temp)
    }

    fn command(&self, port: u16) -> Result<Command, String> {
        self.validate()?;
        let python = self.python.as_ref().ok_or("Укажи Python для ComfyUI.")?;
        let directory = self.directory.as_ref().ok_or("Укажи папку ComfyUI.")?;
        let mut command = Command::new(python);
        // Match the UTF-8 log reader even when redirected Python streams inherit a Windows ANSI locale.
        command.env("PYTHONIOENCODING", "utf-8");
        command.current_dir(directory).arg("-u").arg(directory.join("main.py"))
            .args(["--listen", "127.0.0.1", "--port"])
            .arg(port.to_string()).arg("--disable-auto-launch").stdin(Stdio::null());
        Ok(command)
    }
}

// Pixi runs Windows activation scripts through cmd.exe, which rejects
// extended-length drive paths in TEMP. Only use an ordinary spelling when
// it resolves to the same existing scratch directory.
fn child_scratch_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        use std::{os::windows::ffi::OsStrExt, path::{Component, Prefix}};
        let mut parts = path.components();
        if let Some(Component::Prefix(prefix)) = parts.next() {
            if let Prefix::VerbatimDisk(drive) = prefix.kind() {
                if parts.next() == Some(Component::RootDir) {
                    let mut ordinary = PathBuf::from(format!("{}:\\", char::from(drive)));
                    for part in parts {
                        let Component::Normal(name) = part else { return path.to_owned(); };
                        ordinary.push(name);
                    }
                    if ordinary.as_os_str().encode_wide().count() < 240
                        && ordinary.canonicalize().is_ok_and(|resolved| resolved == path)
                    {
                        return ordinary;
                    }
                }
            }
        }
    }
    path.to_owned()
}

// Materialize only release-embedded code in a fresh private directory. The
// extra-path config is relative to that directory, so no user ComfyUI files
// or custom-node installations are overwritten or permanently modified.
const MANAGED_MEDIA_SOURCE:&str=include_str!("comfy_media_nodes.py");
fn configure_managed_media(command:&mut Command,base:&Path,enabled:bool,input:Option<&Path>)->Result<Option<tempfile::TempDir>,String>{
    command.env_remove("LYRA_STAGED_INPUT_DIRECTORY");
    if !enabled{return Ok(None)}
    let owned=tempfile::Builder::new().prefix("lyra-media-nodes-").tempdir_in(base).map_err(|e|e.to_string())?;
    let package=owned.path().join("custom_nodes").join("lyra_managed_media");
    fs::create_dir_all(&package).map_err(|e|e.to_string())?;
    fs::write(package.join("__init__.py"),MANAGED_MEDIA_SOURCE).map_err(|e|e.to_string())?;
    let config=owned.path().join("paths.yaml");
    fs::write(&config,"lyra_managed_media:\n  custom_nodes: custom_nodes\n").map_err(|e|e.to_string())?;
    command.arg("--extra-model-paths-config").arg(&config);
    if let Some(input)=input{command.env("LYRA_STAGED_INPUT_DIRECTORY",input);}
    Ok(Some(owned))
}

/// An opaque connection epoch prevents reusing cached project inputs across
/// different Clients or reconnects, even if they reuse the same project IDs.
#[derive(Clone,Debug)]
pub(super) struct GenerationScope{
    pub epoch:Arc<()>,pub project:String,pub chat:String,
}
impl GenerationScope{
    fn same(&self,other:&Self)->bool{Arc::ptr_eq(&self.epoch,&other.epoch)&&self.project==other.project&&self.chat==other.chat}
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
enum ReuseMode{OutputRerun,NoCache,Cold}
impl ReuseMode{
    fn from_cli(text:&str)->Self{
        if text.contains("--force-output-rerun"){Self::OutputRerun}
        else if text.contains("--cache-none"){Self::NoCache}
        else{Self::Cold}
    }
    fn argument(self)->Option<&'static str>{
        match self{Self::OutputRerun=>Some("--force-output-rerun"),Self::NoCache=>Some("--cache-none"),Self::Cold=>None}
    }
}
struct GenerationProcess{
    scope:GenerationScope,restricted:bool,installed:bool,reuse:ReuseMode,
    output:PathBuf,root:Option<lyra_workspace::remote_fs::Root>,
}
fn can_reuse(old:&GenerationProcess,scope:&GenerationScope,restricted:bool,installed:bool,same_input_mode:bool)->bool{
    old.reuse!=ReuseMode::Cold&&old.scope.same(scope)&&old.restricted==restricted&&old.installed==installed&&same_input_mode
}
fn rotate_output_slot(slot:&Path,archive:&Path)->Result<(),String>{
    // Archive is a fresh empty directory under the same output base.
    fs::remove_dir(archive).map_err(|e|e.to_string())?;
    fs::rename(slot,archive).map_err(|e|e.to_string())?;
    let mut builder=fs::DirBuilder::new();
    #[cfg(unix)] {use std::os::unix::fs::DirBuilderExt;builder.mode(0o700);}
    builder.create(slot).map_err(|e|e.to_string())?;
    Ok(())
}
fn rotate_input_slot(previous:&Path,next:&Path)->Result<(),String>{
    fs::remove_dir_all(previous).map_err(|e|e.to_string())?;
    fs::rename(next,previous).map_err(|e|e.to_string())
}
struct Running {
    inventory_cpu: bool,
    generation:Option<GenerationProcess>,
    child: ManagedChild,
    address: SocketAddr,
    started: Instant,
    // Keep the private input directory alive until the owned process stops.
    _input:Option<tempfile::TempDir>,
    _process_temp:Option<tempfile::TempDir>,
    _managed_media:Option<tempfile::TempDir>,
}

#[derive(Default)]
struct State {
    running: Option<Running>,
    error: Option<String>,
    generation_used:bool,
}

impl State {
    fn reap(&mut self) -> Result<(), String> {
        if let Some(run) = &mut self.running {
            if let Some(exit) = run.child.try_wait().map_err(|e| e.to_string())? {
                self.running = None;
                self.error = Some(format!("ComfyUI завершился ({exit})."));
            }
        }
        Ok(())
    }
}

#[derive(Serialize)]
struct DeviceView {
    name: String,
    kind: String,
}

fn reported_devices(stats: &serde_json::Value) -> Vec<DeviceView> {
    stats["devices"].as_array().into_iter().flatten().filter_map(|device| {
        let kind = device["type"].as_str()?.to_owned();
        let name = device["name"].as_str().unwrap_or(&kind).to_owned();
        Some(DeviceView { name, kind })
    }).collect()
}

#[derive(Serialize)]
struct View {
    settings: Settings,
    settings_error: Option<String>,
    status: &'static str,
    error: Option<String>,
    log: PathBuf,
    devices: Vec<DeviceView>,
    inventory_cpu: bool,
}

pub(super) struct Service {
    settings: PathBuf,
    log: PathBuf,
    state: Mutex<State>,
}

impl Service {
    pub(super) fn new(data: &Path) -> Self {
        Self {
            settings: data.join("settings/comfyui.json"),
            log: data.join("logs/comfyui.log"),
            state: Mutex::default(),
        }
    }

    pub(super) fn shutdown(&self) {
        if let Ok(mut state) = self.state.lock() { state.running = None; }
    }

    fn log_tail(&self) -> io::Result<LogTail> {
        let settings = Settings::load(&self.settings)?;
        if let Some(base) = &settings.generation_directory {
            if !base.is_absolute() {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "Expected absolute generation storage"));
            }
            return read_log_tail(base);
        }
        let base = self.log.parent().and_then(Path::parent)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Expected Compute data directory"))?;
        read_log_tail(base)
    }

    fn view(&self) -> Result<View, String> {
        let mut state = self.state.lock().map_err(|e| e.to_string())?;
        state.reap()?;
        let (settings, settings_error) = match Settings::load(&self.settings) {
            Ok(settings) => {
                let error = settings.validate().err();
                (settings, error)
            }
            Err(error) => (Settings::default(), Some(format!("Не удалось прочитать настройки: {error}"))),
        };
        let mut status = "stopped";
        let mut error = state.error.clone();
        let mut devices = Vec::new();
        let mut inventory_cpu = false;
        if let Some(run) = &state.running {
            inventory_cpu = run.inventory_cpu;
            if let Ok(stats) = ComfyUi::with_timeout(run.address, Duration::from_secs(2))?.system_stats() {
                devices = reported_devices(&stats);
                status = "running";
            } else if run.started.elapsed() < STARTUP_GRACE {
                status = "starting";
            } else {
                status = "unavailable";
                error = Some("API ComfyUI не отвечает. Проверь журнал; процесс можно остановить.".into());
            }
            // Do not report a healthy endpoint for an exited managed process.
            state.reap()?;
            if state.running.is_none() {
                status = "stopped";
                error = state.error.clone();
                devices.clear();
                inventory_cpu = false;
            }
        }
        let log=settings.log_path(&self.log);
        Ok(View { settings, settings_error, status, error, log, devices, inventory_cpu })
    }

    fn save(&self, settings: Settings) -> Result<(), String> {
        let mut state = self.state.lock().map_err(|e| e.to_string())?;
        state.reap()?;
        if state.running.is_some() { return Err("Останови ComfyUI перед изменением настроек.".into()); }
        settings.validate()?;
        if settings.generation_directory.is_some(){
            for name in ["output","input","temp","cache","logs"]{settings.storage_subdir(name)?;}
            let base=settings.storage_subdir("temp")?.expect("configured storage");
            tempfile::tempfile_in(base).map_err(|e|format!("Cannot write generation storage: {e}"))?;
        }
        lyra_workspace::storage::write_json(&self.settings, &settings).map_err(|e| e.to_string())?;
        state.error = None;
        Ok(())
    }

    /// Check before evicting any text model. The first generation runtime
    /// uses a fresh dedicated process, never an externally used instance.
    pub(super) fn paired_generation_enabled(&self) -> Result<bool,String> {
        Ok(Settings::load(&self.settings).map_err(|e|e.to_string())?.allow_paired_generation)
    }

    pub(super) fn autonomous_enabled(&self)->Result<bool,String>{
        let settings=Settings::load(&self.settings).map_err(|e|e.to_string())?;
        Ok(settings.allow_paired_generation&&settings.allow_installed_node_graphs)
    }

    pub(super) fn check_reference_sizes(&self,sizes:impl IntoIterator<Item=usize>)->Result<(),String>{
        Settings::load(&self.settings).map_err(|e|e.to_string())?.reference_limits.check(sizes)
    }
    pub(super) fn reference_upload_capability(&self)->Result<serde_json::Value,String>{
        let limits=Settings::load(&self.settings).map_err(|e|e.to_string())?.reference_limits;
        limits.validate()?;
        Ok(serde_json::json!({"version":1,"chunk_bytes":lyra_protocol::client_link::GENERATION_CHUNK_BYTES,
            "max_count":limits.max_count,"max_file_bytes":limits.max_file_mib*MIB,"max_total_bytes":limits.max_total_mib*MIB}))
    }

    pub(super) fn output_capability(&self)->Result<serde_json::Value,String>{
        let (file,total)=self.output_limits()?;
        Ok(serde_json::json!({"max_file_bytes":file,"max_total_bytes":total,
            "max_png_bytes":file.min(lyra_protocol::generation::ARTIFACT_MAX_PREVIEW),
            "download_timeout_seconds":120}))
    }
    pub(super) fn output_limits(&self)->Result<(usize,usize),String>{
        let limits=Settings::load(&self.settings).map_err(|e|e.to_string())?.output_limits;
        limits.validate()?;
        Ok((limits.max_file_mib*MIB,limits.max_total_mib*MIB))
    }
    pub(super) fn check_generation_start(&self) -> Result<(), String> {
        let mut state = self.state.lock().map_err(|e| e.to_string())?;
        state.reap()?;
        if state.running.as_ref().is_some_and(|run|run.generation.is_none()) {
            return Err("Stop the manually started ComfyUI before a Lyra generation job".into());
        }
        let settings = Settings::load(&self.settings).map_err(|e| e.to_string())?;
        settings.command(8188)?;
        Ok(())
    }

    pub(super) fn generation_client(&self) -> Result<ComfyUi, String> {
        let mut state = self.state.lock().map_err(|e| e.to_string())?;
        state.reap()?;
        let running = state.running.as_ref().ok_or("Managed ComfyUI exited")?;
        ComfyUi::with_timeout(running.address, Duration::from_secs(5))
    }

    /// Never publish an inventory containing another job's private staged
    /// filenames or a restricted process's incomplete node catalog.
    pub(super) fn inventory_client(&self)->Result<Option<ComfyUi>,String>{
        let mut state=self.state.lock().map_err(|e|e.to_string())?;
        state.reap()?;
        let Some(run)=state.running.as_ref() else{return Ok(None)};
        if run.generation.as_ref().is_some_and(|g|g.restricted||run._input.is_some()){
            return Err("Use the last observed inventory or refresh after stopping the private generator".into())
        }
        Ok(Some(ComfyUi::with_timeout(run.address,Duration::from_secs(5))?))
    }

    pub(super) fn start(&self, allowed: impl Fn() -> bool) -> Result<(), String> {
        self.start_mode(false,allowed)
    }

    pub(super) fn start_mode(&self, restricted: bool, allowed: impl Fn() -> bool) -> Result<(), String> {self.start_with_input(restricted,None,allowed)}
    pub(super) fn start_with_input(&self,restricted:bool,input:Option<tempfile::TempDir>,allowed:impl Fn()->bool)->Result<(),String>{
        self.start_with_policy(restricted,false,input,allowed)
    }
    /// Each generation owns a fresh output directory, retained in the ordinary
    /// ComfyUI output tree for local inspection even after a transfer failure.
    pub(super) fn generation_python(&self)->Result<PathBuf,String>{
        let settings=Settings::load(&self.settings).map_err(|e|e.to_string())?;
        settings.validate()?;
        settings.python.ok_or_else(||"Configured ComfyUI Python is unavailable".into())
    }
    pub(super) fn generation_temp_base(&self)->Result<PathBuf,String>{
        let settings=Settings::load(&self.settings).map_err(|e|e.to_string())?;
        Ok(settings.storage_subdir("temp")?.unwrap_or_else(std::env::temp_dir))
    }
    pub(super) fn generation_output_root(&self)->Result<(PathBuf,lyra_workspace::remote_fs::Root),String>{
        let settings=Settings::load(&self.settings).map_err(|e|e.to_string())?;
        let directory=settings.directory.as_ref().ok_or("ComfyUI directory not configured")?;
        let base=settings.storage_subdir("output")?.unwrap_or_else(||directory.join("output"));
        fs::create_dir_all(&base).map_err(|e|e.to_string())?;
        let base=base.canonicalize().map_err(|e|e.to_string())?;
        let dir=tempfile::Builder::new().prefix("lyra-job-").tempdir_in(&base).map_err(|e|e.to_string())?;
        let path=dir.path().canonicalize().map_err(|e|e.to_string())?;
        let root=lyra_workspace::remote_fs::Root::capture(&path).map_err(|e|e.to_string())?;
        let _retained=dir.keep();
        Ok((path,root))
    }
    pub(super) fn start_with_policy(&self,restricted:bool,installed:bool,input:Option<tempfile::TempDir>,allowed:impl Fn()->bool)->Result<(),String>{
        self.start_with_directories(restricted,installed,input,None,allowed)
    }
    /// Called only with the physical generation reservation. Keep a process
    /// warm in its original connection/chat and policy; never reuse an owner
    /// started server or a previous job's output directory contents.
    pub(super) fn start_generation_job(&self,scope:GenerationScope,restricted:bool,installed:bool,input:Option<tempfile::TempDir>,allowed:impl Fn()->bool)->Result<lyra_workspace::remote_fs::Root,String>{
        let (output,root)=self.generation_output_root()?;
        let mut state=self.state.lock().map_err(|e|e.to_string())?;
        state.reap()?;
        if !allowed(){return Err("Compute завершает работу.".into())}
        state.generation_used=true;
        if let Some(run)=state.running.as_mut(){
            let old=run.generation.as_ref().ok_or("Stop the manually started ComfyUI before a Lyra generation job")?;
            if can_reuse(old,&scope,restricted,installed,run._input.is_some()==input.is_some())
                &&ComfyUi::with_timeout(run.address,Duration::from_secs(5))?.queue_idle().unwrap_or(false){
                // Rotate only the dedicated, pinned output slot. Old outputs
                // remain on the configured volume in a separate retained job dir.
                // ComfyUI is idle and the physical reservation excludes peers.
                old.root.as_ref().ok_or("Missing pinned output directory")?.check().map_err(|e|e.to_string())?;
                let slot=old.output.clone();let reuse=old.reuse;
                drop(run.generation.as_mut().expect("managed process").root.take());
                // Keep the managed marker on every error path, so the caller
                // can still terminate the process and verify cleanup.
                drop(root);
                rotate_output_slot(&slot,&output)?;
                if let (Some(previous),Some(next))=(&run._input,&input){
                    // Staged filenames are content-addressed. Replace all
                    // previous input files, including normalized variants.
                    rotate_input_slot(previous.path(),next.path())?;
                }
                let root=lyra_workspace::remote_fs::Root::capture(&slot).map_err(|e|e.to_string())?;
                let retained=root.duplicate(&slot).map_err(|e|e.to_string())?;
                run.generation=Some(GenerationProcess{scope,restricted,installed,reuse,output:slot,root:Some(retained)});
                return Ok(root)
            }
            run.child.terminate_and_wait().map_err(|e|e.to_string())?;
            state.running=None;
        }
        drop(state);
        let settings=Settings::load(&self.settings).map_err(|e|e.to_string())?;
        // Prefer re-executing output nodes only. On older releases, disabling
        // the execution cache still allows process reuse without returning
        // old output paths. Unknown CLI support uses cold jobs.
        let reuse=settings.directory.as_ref().and_then(|dir|fs::read_to_string(dir.join("comfy/cli_args.py")).ok())
            .map_or(ReuseMode::Cold,|text|ReuseMode::from_cli(&text));
        let retained=root.duplicate(&output).map_err(|e|e.to_string())?;
        self.start_process(restricted,installed,input,Some(&output),Some(GenerationProcess{scope,restricted,installed,reuse,output:output.clone(),root:Some(retained)}),false,allowed)?;
        Ok(root)
    }
    /// Called while admission is exclusive, before actual text model loading.
    /// Never stop a manually started owner process.
    pub(super) fn release_generation_for_text(&self)->Result<bool,String>{
        let mut state=self.state.lock().map_err(|e|e.to_string())?;
        state.reap()?;
        let Some(run)=state.running.as_mut().filter(|run|run.generation.is_some()) else{return Ok(false)};
        run.child.terminate_and_wait().map_err(|e|e.to_string())?;
        state.running=None;state.error=None;Ok(true)
    }
    pub(super) fn generation_used(&self)->bool{self.state.lock().map(|state|state.generation_used).unwrap_or(true)}
    pub(super) fn generation_idle(&self)->Result<bool,String>{
        let mut state=self.state.lock().map_err(|e|e.to_string())?;
        state.reap()?;
        let Some(run)=state.running.as_ref().filter(|run|run.generation.is_some()) else{return Ok(false)};
        ComfyUi::with_timeout(run.address,Duration::from_secs(5))?.queue_idle()
    }
    pub(super) fn start_with_directories(&self,restricted:bool,installed:bool,input:Option<tempfile::TempDir>,output:Option<&Path>,allowed:impl Fn()->bool)->Result<(),String>{
        self.start_process(restricted,installed,input,output,None,false,allowed)
    }
    pub(super) fn start_inventory(&self,cpu_only:bool,input:tempfile::TempDir,allowed:impl Fn()->bool)->Result<(),String>{
        self.start_process(false,true,Some(input),None,None,cpu_only,allowed)
    }
    fn start_process(&self,restricted:bool,installed:bool,input:Option<tempfile::TempDir>,output:Option<&Path>,generation:Option<GenerationProcess>,inventory_cpu:bool,allowed:impl Fn()->bool)->Result<(),String>{
        let mut state = self.state.lock().map_err(|e| e.to_string())?;
        state.reap()?;
        if !allowed() { return Err("Compute завершает работу.".into()); }
        if state.running.is_some() { return if generation.is_some(){Err("ComfyUI already running".into())}else{Ok(())}; }
        let settings = Settings::load(&self.settings).map_err(|e| e.to_string())?;
        let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| e.to_string())?;
        let address = socket.local_addr().map_err(|e| e.to_string())?;
        let mut command = settings.command(address.port())?;
        if let Some(arg)=generation.as_ref().and_then(|g|g.reuse.argument()){command.arg(arg);}
        if inventory_cpu{
            command.arg("--cpu");
            // Discovery is never a reason to unload a text model. Avoid
            // exposing CUDA/ROCm devices to the metadata-only process.
            for key in ["CUDA_VISIBLE_DEVICES","HIP_VISIBLE_DEVICES","ROCR_VISIBLE_DEVICES"]{command.env(key,"");}
        }
        if restricted { command.args(["--disable-all-custom-nodes", "--disable-api-nodes"]); }
        else if installed { command.arg("--disable-api-nodes"); }
        let process_temp=settings.configure_storage(&mut command,input.as_ref().map(|dir|dir.path()),output)?;
        let managed_base=settings.storage_subdir("temp")?.unwrap_or_else(std::env::temp_dir);
        let managed_media=configure_managed_media(&mut command,&managed_base,!restricted,if installed{input.as_ref().map(|dir|dir.path())}else{None})?;
        let log=settings.log_path(&self.log);
        if settings.generation_directory.is_some(){settings.storage_subdir("logs")?;}
        let stdout = fs::File::create(log).map_err(|e| e.to_string())?;
        let stderr = stdout.try_clone().map_err(|e| e.to_string())?;
        command.stdout(stdout).stderr(stderr);
        if !allowed() { return Err("Compute завершает работу.".into()); }
        // Like the existing RS lifecycle, the OS chooses a free loopback port.
        // The socket has to be released before Python binds it.
        drop(socket);
        let child = ManagedChild::spawn(&mut command).map_err(|e| format!("Не удалось запустить ComfyUI: {e}"))?;
        state.running = Some(Running { inventory_cpu,generation,child, address, started: Instant::now(), _input:input, _process_temp:process_temp, _managed_media:managed_media });
        state.error = None;
        Ok(())
    }

    pub(super) fn stop(&self) -> Result<(), String> {
        let mut state = self.state.lock().map_err(|e| e.to_string())?;
        state.reap()?;
        if let Some(run) = &mut state.running {
            run.child.terminate_and_wait().map_err(|e| e.to_string())?;
        }
        state.running = None;
        state.error = None;
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Change {
    Save { settings: Settings },
    Start,
    Stop,
}

pub(super) fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/local/comfyui", get(read).post(change))
        .route("/local/comfyui/log", get(read_log))
}

fn internal(error: impl std::fmt::Display) -> HttpError {
    (StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
}

async fn read_log(ExtractState(app): ExtractState<Arc<App>>) -> Result<Json<LogTail>, HttpError> {
    // The dashboard router is guarded by the existing loopback/Host checks.
    tokio::task::spawn_blocking(move || app.comfyui_service.log_tail()).await
        .map_err(internal)?.map(Json)
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Не удалось прочитать журнал ComfyUI.".into()))
}

async fn read(ExtractState(app): ExtractState<Arc<App>>) -> Result<Json<View>, HttpError> {
    tokio::task::spawn_blocking(move || {
        let mut view = app.comfyui_service.view()?;
        if app.task.borrow().generation_cleanup_required() {
            view.error = Some("Не удалось подтвердить остановку генератора. Останови ComfyUI для восстановления допуска задач.".into());
            // Even if the process has now exited, the owner must explicitly
            // acknowledge the verified stop via the recovery action.
            view.status = "recovery_required";
        }
        Ok::<_, String>(view)
    }).await.map_err(internal)?.map(Json).map_err(internal)
}

async fn change(ExtractState(app): ExtractState<Arc<App>>, Json(change): Json<Change>) -> Result<StatusCode, HttpError> {
    // The local_only middleware checks loopback peer, Host and POST Origin.
    // Keep the shared admission guard in an independent task so an HTTP
    // disconnect cannot release it while a blocking lifecycle action runs.
    tokio::spawn(async move {
        let _admission = app.context_admission.try_lock()
            .map_err(|_| (StatusCode::CONFLICT, "Дождись завершения текущей операции Lyra.".into()))?;
        let recovery = {
            let task = app.task.borrow();
            if task.closed() { return Err((StatusCode::SERVICE_UNAVAILABLE, "Compute завершает работу.".into())); }
            let recovery = task.generation_cleanup_required() && matches!(&change, Change::Stop);
            if !recovery && (app.other_scope_busy() || task.busy() || task.active_delegation_count() != 0 || task.benchmark_model().is_some()) {
                return Err((StatusCode::CONFLICT, "Дождись завершения активных задач и бенчмарков.".into()));
            }
            recovery
        };
        let store = app.clone();
        let result = tokio::task::spawn_blocking(move || {
            if store.task.borrow().closed() { return Err("Compute завершает работу.".into()); }
            match change {
                Change::Save { settings } => {
                    store.comfyui_service.save(settings)?;
                    store.generation_workflows.clear_inventory();
                    Ok(())
                },
                Change::Start => store.comfyui_service.start(|| !store.task.borrow().closed()),
                Change::Stop => store.comfyui_service.stop(),
            }
        }).await.map_err(internal)?;
        app.metrics.lock().await.invalidate();
        result.map_err(|error| (StatusCode::CONFLICT, error))?;
        if recovery { app.task.send_modify(crate::run::Snapshot::recover_generation); }
        Ok(StatusCode::NO_CONTENT)
    }).await.map_err(internal)?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn comfyui_log_view_reads_only_bounded_tail_from_configured_storage() {
        let data = tempfile::tempdir().unwrap();
        let custom = tempfile::tempdir().unwrap();
        let service = Service::new(data.path());
        assert!(!service.log_tail().unwrap().exists);
        fs::create_dir(data.path().join("logs")).unwrap();
        fs::write(&service.log, "default\r\nlog").unwrap();
        assert_eq!(service.log_tail().unwrap().text, "default\nlog");
        fs::create_dir(data.path().join("settings")).unwrap();
        let settings = Settings { generation_directory: Some(custom.path().into()), ..Settings::default() };
        fs::write(&service.settings, serde_json::to_vec(&settings).unwrap()).unwrap();
        assert!(!service.log_tail().unwrap().exists);
        fs::create_dir(custom.path().join("logs")).unwrap();
        let mut log = vec![b'x'; LOG_TAIL_BYTES as usize + 1];
        log.extend_from_slice(b"\r\nfirst\rsecond\x1b third\n");
        fs::write(custom.path().join("logs/comfyui.log"), log).unwrap();
        let tail = service.log_tail().unwrap();
        assert!(tail.exists && tail.truncated);
        assert_eq!(tail.text, "first\nsecond third\n");
    }

    #[cfg(unix)]
    #[test]
    fn comfyui_log_view_rejects_replaced_file_and_directory() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let logs = root.path().join("logs");
        let secret = outside.path().join("comfyui.log");
        fs::write(&secret, "must not be read").unwrap();
        fs::create_dir(&logs).unwrap();
        std::os::unix::fs::symlink(&secret, logs.join("comfyui.log")).unwrap();
        assert!(read_log_tail(root.path()).is_err());
        fs::remove_dir_all(&logs).unwrap();
        std::os::unix::fs::symlink(outside.path(), &logs).unwrap();
        assert!(read_log_tail(root.path()).is_err());
    }

    #[test]
    fn reports_actual_comfyui_devices_without_assuming_cuda() {
        let cpu = reported_devices(&serde_json::json!({"devices":[{"type":"cpu","name":"cpu"}]}));
        assert_eq!(cpu.len(), 1);
        assert_eq!(cpu[0].kind, "cpu");
        let cuda = reported_devices(&serde_json::json!({"devices":[{"type":"cuda","name":"cuda:0 NVIDIA GeForce RTX 3060"}]}));
        assert_eq!(cuda.len(), 1);
        assert_eq!(cuda[0].kind, "cuda");
        assert_eq!(cuda[0].name, "cuda:0 NVIDIA GeForce RTX 3060");
        assert!(reported_devices(&serde_json::json!({"devices":[{}]})).is_empty());
    }
    #[test]
    fn generation_reuse_rotates_private_files_without_losing_previous_outputs(){
        let base=tempfile::tempdir().unwrap();
        let slot=base.path().join("slot");let archive=base.path().join("archive");
        fs::create_dir(&slot).unwrap();fs::create_dir(&archive).unwrap();
        fs::write(slot.join("old.png"),b"old").unwrap();
        rotate_output_slot(&slot,&archive).unwrap();
        assert_eq!(fs::read(archive.join("old.png")).unwrap(),b"old");
        assert_eq!(fs::read_dir(&slot).unwrap().count(),0);
        let previous=tempfile::tempdir_in(base.path()).unwrap();
        let next=tempfile::tempdir_in(base.path()).unwrap();
        fs::write(previous.path().join("old-ref.png"),b"old").unwrap();
        fs::write(next.path().join("new-ref.png"),b"new").unwrap();
        rotate_input_slot(previous.path(),next.path()).unwrap();
        assert!(!previous.path().join("old-ref.png").exists());
        assert_eq!(fs::read(previous.path().join("new-ref.png")).unwrap(),b"new");
        drop(next);assert!(previous.path().join("new-ref.png").exists());
    }
    #[test]
    fn generation_reuse_requires_same_epoch_chat_policy_and_safe_cache_mode(){
        let scope=GenerationScope{epoch:Arc::new(()),project:"project".into(),chat:"chat".into()};
        let mut old=GenerationProcess{scope:scope.clone(),restricted:false,installed:true,reuse:ReuseMode::OutputRerun,output:PathBuf::new(),root:None};
        assert!(can_reuse(&old,&scope,false,true,true));
        assert!(!can_reuse(&old,&scope,true,true,true));
        assert!(!can_reuse(&old,&scope,false,false,true));
        assert!(!can_reuse(&old,&scope,false,true,false));
        assert!(!can_reuse(&old,&GenerationScope{epoch:Arc::new(()),..scope.clone()},false,true,true));
        assert!(!can_reuse(&old,&GenerationScope{chat:"other".into(),..scope.clone()},false,true,true));
        assert!(!can_reuse(&old,&GenerationScope{project:"other".into(),..scope.clone()},false,true,true));
        old.reuse=ReuseMode::NoCache;assert!(can_reuse(&old,&scope,false,true,true));
        old.reuse=ReuseMode::Cold;assert!(!can_reuse(&old,&scope,false,true,true));
        assert_eq!(ReuseMode::from_cli("--cache-none --force-output-rerun"),ReuseMode::OutputRerun);
        assert_eq!(ReuseMode::from_cli("--cache-none"),ReuseMode::NoCache);
        assert_eq!(ReuseMode::from_cli("unknown"),ReuseMode::Cold);
    }
    #[test]
    fn reference_limits_are_backward_compatible_and_enforced(){
        let old:Settings=serde_json::from_str(r#"{"allow_paired_generation":true}"#).unwrap();
        assert_eq!(old.reference_limits,ReferenceLimits::default());
        assert!(!old.allow_installed_node_graphs);
        let limits=ReferenceLimits{max_count:2,max_file_mib:3,max_total_mib:4};
        assert!(limits.check([MIB,3*MIB]).is_ok());
        assert!(limits.check([MIB,MIB,MIB]).is_err());
        assert!(limits.check([4*MIB]).is_err());
        assert!(limits.check([3*MIB,2*MIB]).is_err());
        assert!(ReferenceLimits{max_count:0,..limits.clone()}.validate().is_err());
        assert!(ReferenceLimits{max_file_mib:5,..limits.clone()}.validate().is_err());
        let dir=tempfile::tempdir().unwrap();
        let service=Service::new(dir.path());
        let mut settings=Settings::default();settings.reference_limits=limits;
        service.save(settings).unwrap();
        let cap=service.reference_upload_capability().unwrap();
        assert_eq!(cap["max_count"],2);assert_eq!(cap["max_file_bytes"],3*MIB);assert_eq!(cap["max_total_bytes"],4*MIB);
        assert!(service.check_reference_sizes([3*MIB,2*MIB]).is_err());
    }

    #[test]
    fn managed_media_bundle_is_private_ephemeral_and_disabled_in_restricted_mode(){
        let base=tempfile::tempdir().unwrap();
        let settings=setup(base.path());
        let input=tempfile::tempdir_in(base.path()).unwrap();
        let mut command=settings.command(12345).unwrap();
        let bundle=configure_managed_media(&mut command,base.path(),true,Some(input.path())).unwrap().unwrap();
        let path=bundle.path().to_owned();
        assert_eq!(fs::read_to_string(path.join("custom_nodes/lyra_managed_media/__init__.py")).unwrap(),MANAGED_MEDIA_SOURCE);
        assert!(fs::read_to_string(path.join("paths.yaml")).unwrap().contains("custom_nodes: custom_nodes"));
        let args:Vec<_>=command.as_std().get_args().collect();
        let index=args.iter().position(|v|*v==std::ffi::OsStr::new("--extra-model-paths-config")).unwrap();
        assert_eq!(args[index+1],path.join("paths.yaml").as_os_str());
        assert!(command.as_std().get_envs().any(|(key,value)|key=="LYRA_STAGED_INPUT_DIRECTORY"&&value==Some(input.path().as_os_str())));
        drop(bundle);assert!(!path.exists());
        let mut restricted=settings.command(12345).unwrap();
        assert!(configure_managed_media(&mut restricted,base.path(),false,Some(input.path())).unwrap().is_none());
        assert!(!restricted.as_std().get_args().any(|a|a=="--extra-model-paths-config"));
        assert!(restricted.as_std().get_envs().any(|(key,value)|key=="LYRA_STAGED_INPUT_DIRECTORY"&&value.is_none()));
    }

    #[test]
    fn generation_storage_uses_configured_directory_and_keeps_outputs(){
        let dir=tempfile::tempdir().unwrap();
        let base=dir.path().join("data");
        let service=Service::new(dir.path());
        let mut settings=setup(dir.path());
        settings.generation_directory=Some(base.clone());
        service.save(settings.clone()).unwrap();
        assert_eq!(service.generation_temp_base().unwrap(),base.join("temp").canonicalize().unwrap());
        let (output,root)=service.generation_output_root().unwrap();
        assert!(output.starts_with(base.join("output").canonicalize().unwrap()));
        drop(root);assert!(output.is_dir());
        assert!(base.join("input").is_dir());
        assert_eq!(service.view().unwrap().log,base.join("logs/comfyui.log"));
        assert!(base.join("cache").is_dir());
        settings.generation_directory=Some(PathBuf::from("relative"));
        assert!(service.save(settings).is_err());
    }
    #[test]
    fn configured_storage_redirects_child_scratch_without_changing_model_directory(){
        let dir=tempfile::tempdir().unwrap();
        let mut settings=setup(dir.path());
        let base=dir.path().join("generation data");
        settings.generation_directory=Some(base.clone());
        let mut command=settings.command(12345).unwrap();
        let owned=settings.configure_storage(&mut command,None,None).unwrap().unwrap();
        let base=base.canonicalize().unwrap();
        assert!(owned.path().starts_with(base.join("temp")));
        let args:Vec<_>=command.as_std().get_args().collect();
        for (flag,path) in [("--input-directory",base.join("input")),("--output-directory",base.join("output")),("--temp-directory",owned.path().to_owned())]{
            let i=args.iter().position(|v|*v==std::ffi::OsStr::new(flag)).unwrap();
            assert_eq!(args[i+1],path.as_os_str());
        }
        let env:std::collections::BTreeMap<_,_>=command.as_std().get_envs().collect();
        let scratch=owned.path().join("scratch");
        for key in ["TEMP","TMP","TMPDIR"]{
            let value=env.get(std::ffi::OsStr::new(key)).copied().flatten().unwrap();
            assert_eq!(Path::new(value).canonicalize().unwrap(),scratch.canonicalize().unwrap());
            #[cfg(windows)]
            if scratch.as_os_str().to_string_lossy().starts_with(r"\\?\") && scratch.as_os_str().to_string_lossy().len()<240 {
                assert!(!value.to_string_lossy().starts_with(r"\\?\"));
            }
        }
        assert_eq!(command.as_std().get_current_dir(),Some(dir.path()));
        let path=owned.path().to_owned();drop(owned);assert!(!path.exists());
        let mut command=settings.command(12345).unwrap();
        let input=base.join("input").join("private");
        let output=base.join("output").join("job");
        let _owned=settings.configure_storage(&mut command,Some(&input),Some(&output)).unwrap();
        let args:Vec<_>=command.as_std().get_args().collect();
        assert!(args.contains(&input.as_os_str())&&args.contains(&output.as_os_str()));
    }

    #[test]
    fn large_artifact_budgets_are_opt_in_and_bounded(){
        let mut settings=Settings::default();
        assert_eq!(settings.output_limits,OutputLimits{max_file_mib:32,max_total_mib:64});
        assert_eq!(settings.reference_limits.max_file_mib,32);
        settings.reference_limits.max_file_mib=256;
        settings.reference_limits.max_total_mib=512;
        settings.output_limits=OutputLimits{max_file_mib:256,max_total_mib:512};
        assert!(settings.reference_limits.validate().is_ok());
        assert!(settings.output_limits.validate().is_ok());
        assert!(settings.reference_limits.check([256*MIB,256*MIB]).is_ok());
        assert!(settings.reference_limits.check([256*MIB,256*MIB,1]).is_err());
        let dir=tempfile::tempdir().unwrap();
        let service=Service::new(dir.path());
        service.save(settings.clone()).unwrap();
        assert_eq!(service.output_limits().unwrap(),(256*MIB,512*MIB));
        let cap=service.reference_upload_capability().unwrap();
        assert_eq!(cap["max_file_bytes"],256*MIB);
        settings.output_limits.max_total_mib=513;
        assert!(service.save(settings).is_err());
    }

    fn setup(dir: &Path) -> Settings {
        let python = dir.join(if cfg!(windows) { "python.exe" } else { "python" });
        fs::write(&python, "").unwrap();
        fs::write(dir.join("main.py"), "").unwrap();
        Settings { python: Some(python), directory: Some(dir.to_path_buf()), generation_directory:None, allow_paired_generation:false,allow_installed_node_graphs:false,reference_limits:ReferenceLimits::default(),output_limits:OutputLimits::default() }
    }

    #[test]
    fn configuration_is_opt_in_and_launch_uses_fixed_arguments() {
        let dir = tempfile::tempdir().unwrap();
        let defaults = Settings::default();
        assert!(defaults.command(8188).is_err());
        let settings = setup(dir.path());
        let command = settings.command(12345).unwrap();
        let args: Vec<_> = command.as_std().get_args().map(|arg| arg.to_string_lossy().into_owned()).collect();
        assert_eq!(args[0], "-u");
        assert_eq!(args[1], dir.path().join("main.py").to_string_lossy());
        assert_eq!(&args[2..], ["--listen", "127.0.0.1", "--port", "12345", "--disable-auto-launch"]);
        assert_eq!(command.as_std().get_current_dir(), Some(dir.path()));
        assert!(command.as_std().get_envs().any(|(key, value)| {
            key == std::ffi::OsStr::new("PYTHONIOENCODING")
                && value == Some(std::ffi::OsStr::new("utf-8"))
        }));
        let mut bad = settings.clone();
        bad.python = Some("python".into());
        assert!(bad.validate().is_err());
        bad = settings;
        bad.directory = Some(dir.path().join("missing"));
        assert!(bad.validate().is_err());
    }

    #[test]
    fn invalid_config_does_not_replace_saved_settings_and_stop_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("settings")).unwrap();
        let service = Service::new(dir.path());
        assert_eq!(service.view().unwrap().status, "stopped");
        let settings = setup(dir.path());
        service.save(settings.clone()).unwrap();
        assert!(service.save(Settings { python: Some("relative".into()), directory: None, generation_directory:None, allow_paired_generation:false,allow_installed_node_graphs:false,reference_limits:ReferenceLimits::default(),output_limits:OutputLimits::default() }).is_err());
        assert_eq!(service.view().unwrap().settings, settings);
        assert!(service.start(|| false).is_err());
        service.stop().unwrap();
        assert_eq!(service.view().unwrap().status, "stopped");
    }
}
