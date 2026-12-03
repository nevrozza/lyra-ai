//! Windows worker bootstrap. Uses an ephemeral, capability-free AppContainer
//! and a kill-on-close job with one active process and bounded committed memory. No loopback
//! exception, firewall changes, credentials, shell, or unrestricted retry.
use std::{
    ffi::{OsStr, c_void},
    io, fs,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::Stdio,
    ptr::{null, null_mut},
};

use serde::{Deserialize, Serialize};
use tokio::process::Command;
use windows_sys::Win32::{
    Foundation::{CloseHandle, FILETIME, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, LocalFree, SetHandleInformation, WAIT_OBJECT_0, WAIT_TIMEOUT},
    Security::{
        SECURITY_CAPABILITIES, PSID, FreeSid, EqualSid, GetTokenInformation, TOKEN_QUERY, TokenIsAppContainer,
        TOKEN_APPCONTAINER_INFORMATION, TokenAppContainerSid, TokenCapabilities,
        Authorization::ConvertSidToStringSidW,
        Isolation::{CreateAppContainerProfile, DeleteAppContainerProfile},
    },
    Storage::FileSystem::{GetFileType, FILE_TYPE_PIPE},
    System::{
        Console::{GetStdHandle, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE},
        JobObjects::{
            CreateJobObjectW, IsProcessInJob, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOB_OBJECT_LIMIT_JOB_MEMORY, SetInformationJobObject,
        },
        Threading::{
            CreateProcessW, CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT,
            DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess, GetExitCodeProcess, GetProcessTimes, OpenProcess,
            InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST, OpenProcessToken,
            PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST,
            PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, ResumeThread, STARTF_USESTDHANDLES,
            STARTUPINFOEXW, UpdateProcThreadAttribute, WaitForSingleObject, WaitForMultipleObjects, TerminateProcess, INFINITE,
            PROCESS_QUERY_LIMITED_INFORMATION, SYNCHRONIZATION_SYNCHRONIZE,
        },
    },
};

use super::denied;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    parent_pid: u32,
    parent_created: u64,
    executable: PathBuf,
    args: Vec<String>,
    env: Vec<(String, String)>,
    cwd: PathBuf,
}

pub(super) fn wrap(stage: &Path, command: &Command) -> io::Result<Command> {
    let source = command.as_std();
    let string = |value: &OsStr| value.to_str().map(str::to_owned)
        .ok_or_else(|| denied("Windows protected worker requires Unicode arguments"));
    let plan = Plan {
        parent_pid: std::process::id(),
        parent_created: creation_time(unsafe { GetCurrentProcess() })?,
        executable: PathBuf::from(source.get_program()),
        args: source.get_args().map(string).collect::<io::Result<_>>()?,
        env: source.get_envs().filter_map(|(name, value)| value.map(|value| (name, value)))
            .map(|(name, value)| Ok((string(name)?, string(value)?))).collect::<io::Result<_>>()?,
        cwd: source.get_current_dir().ok_or_else(|| denied("Missing protected worker cwd"))?.to_path_buf(),
    };
    let path = stage.join("launch.json");
    fs::write(&path, serde_json::to_vec(&plan)?)?;
    let mut wrapped = Command::new(std::env::current_exe()?);
    wrapped.arg("--internal-compute-worker").arg(path).current_dir(stage).env_clear();
    for name in ["SystemRoot", "WINDIR", "SystemDrive", "USERPROFILE", "APPDATA", "LOCALAPPDATA"] {
        if let Some(value) = std::env::var_os(name) { wrapped.env(name, value); }
    }
    let parent = stage.parent().ok_or_else(|| denied("Missing stage parent"))?;
    wrapped.env("TEMP", parent).env("TMP", parent).creation_flags(CREATE_NO_WINDOW);
    Ok(wrapped)
}

struct Handle(HANDLE);
impl Handle {
    fn new(raw: HANDLE) -> io::Result<Self> {
        if raw.is_null() || raw == INVALID_HANDLE_VALUE { return Err(io::Error::last_os_error()); }
        Ok(Self(raw))
    }
}
impl Drop for Handle {
    fn drop(&mut self) { unsafe { CloseHandle(self.0); } }
}

fn creation_time(process: HANDLE) -> io::Result<u64> {
    let (mut created, mut exited, mut kernel, mut user) = (
        FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default()
    );
    if unsafe { GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

fn ensure_parent_alive(parent: &Handle) -> io::Result<()> {
    match unsafe { WaitForSingleObject(parent.0, 0) } {
        WAIT_TIMEOUT => Ok(()),
        WAIT_OBJECT_0 => Err(denied("Compute server exited before protected worker startup")),
        _ => Err(io::Error::last_os_error()),
    }
}

struct Profile {
    name: Vec<u16>,
    sid: PSID,
}
impl Profile {
    fn new(name: &str) -> io::Result<Self> {
        let name = wide(OsStr::new(name))?;
        let description = wide(OsStr::new("Ephemeral Lyra compute worker"))?;
        let mut sid = null_mut();
        let result = unsafe {
            CreateAppContainerProfile(name.as_ptr(), description.as_ptr(), description.as_ptr(),
                null(), 0, &mut sid)
        };
        // Never reuse a previous identity: it could have old grants or
        // network exemptions. Creation must succeed for this fresh run.
        if result < 0 || sid.is_null() {
            return Err(denied(format!("CreateAppContainerProfile failed: {result:#x}")));
        }
        Ok(Self { name, sid })
    }

    fn sid_string(&self) -> io::Result<String> {
        let mut text = null_mut();
        if unsafe { ConvertSidToStringSidW(self.sid, &mut text) } == 0 || text.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut length = 0;
        unsafe {
            while *text.add(length) != 0 { length += 1; }
            let result = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
            LocalFree(text.cast());
            Ok(result)
        }
    }
}
impl Drop for Profile {
    fn drop(&mut self) {
        unsafe {
            FreeSid(self.sid);
            DeleteAppContainerProfile(self.name.as_ptr());
        }
    }
}

struct Attributes {
    pointer: LPPROC_THREAD_ATTRIBUTE_LIST,
    _storage: Vec<usize>,
}
impl Attributes {
    fn new(count: u32) -> io::Result<Self> {
        let mut size = 0usize;
        unsafe { InitializeProcThreadAttributeList(null_mut(), count, 0, &mut size); }
        if size == 0 { return Err(io::Error::last_os_error()); }
        let mut storage = vec![0usize; size.div_ceil(size_of::<usize>())];
        let pointer = storage.as_mut_ptr().cast();
        if unsafe { InitializeProcThreadAttributeList(pointer, count, 0, &mut size) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { pointer, _storage: storage })
    }

    fn set<T>(&mut self, attribute: usize, value: &T) -> io::Result<()> {
        if unsafe {
            UpdateProcThreadAttribute(self.pointer, 0, attribute,
                (value as *const T).cast::<c_void>(), size_of::<T>(), null_mut(), null_mut())
        } == 0 { return Err(io::Error::last_os_error()); }
        Ok(())
    }
}
impl Drop for Attributes {
    fn drop(&mut self) { unsafe { DeleteProcThreadAttributeList(self.pointer); } }
}

pub(super) fn run(plan_path: &Path) -> io::Result<i32> {
    let stage = plan_path.parent().ok_or_else(|| denied("Missing worker stage"))?.canonicalize()?;
    if plan_path.file_name() != Some(OsStr::new("launch.json"))
        || stage.parent() != Some(std::env::temp_dir().canonicalize()?.as_path())
        || !stage.file_name().and_then(OsStr::to_str).is_some_and(|name| name.starts_with("lyra-pi-project-")) {
        return Err(denied("Unexpected protected worker launch plan location"));
    }
    let path = stage.join("launch.json");
    let plan: Plan = serde_json::from_slice(&fs::read(&path)?)?;
    fs::remove_file(&path)?;
    // A real process handle remains bound to the original parent even if
    // its PID is reused. Check creation time before launching any worker.
    let parent = Handle::new(unsafe {
        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZATION_SYNCHRONIZE, 0, plan.parent_pid)
    })?;
    if creation_time(parent.0)? != plan.parent_created {
        return Err(denied("Compute server process identity changed"));
    }
    ensure_parent_alive(&parent)?;
    let executable = plan.executable.canonicalize()?;
    let cwd = plan.cwd.canonicalize()?;
    if !executable.is_file() || executable.starts_with(&stage) || !cwd.starts_with(&stage) || !cwd.is_dir() {
        return Err(denied("Invalid protected worker executable/cwd"));
    }
    // Tempfile chooses a fresh name; profile creation rejects collisions.
    let name = format!("LyraAI.ComputePi.{}.{}", std::process::id(),
        stage.file_name().and_then(OsStr::to_str).ok_or_else(|| denied("Invalid stage name"))?);
    let profile = Profile::new(&name)?;
    grant_stage(&stage, &profile.sid_string()?)?;

    let job = Handle::new(unsafe { CreateJobObjectW(null(), null()) })?;
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    // Cap committed memory for the entire dedicated job, not the desktop
    // launcher job or model engines. Windows denies further commitment
    // above this limit; this is not a working-set or VRAM limit.
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        | JOB_OBJECT_LIMIT_ACTIVE_PROCESS | JOB_OBJECT_LIMIT_JOB_MEMORY;
    limits.BasicLimitInformation.ActiveProcessLimit = 1;
    limits.JobMemoryLimit = usize::try_from(super::WINDOWS_JOB_MEMORY_LIMIT)
        .map_err(|_| denied("Protected Pi requires a 64-bit Windows worker for its memory policy"))?;
    if unsafe {
        SetInformationJobObject(job.0, JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32)
    } == 0 {
        return Err(denied(format!("Could not enforce protected Pi job limits: {}", io::Error::last_os_error())));
    }

    let handles = unsafe { [GetStdHandle(STD_INPUT_HANDLE), GetStdHandle(STD_OUTPUT_HANDLE), GetStdHandle(STD_ERROR_HANDLE)] };
    for handle in handles {
        if handle.is_null() || handle == INVALID_HANDLE_VALUE || unsafe { GetFileType(handle) } != FILE_TYPE_PIPE
            || unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) } == 0 {
            return Err(denied("Protected worker requires three inheritable stdio pipes"));
        }
    }

    let capabilities = SECURITY_CAPABILITIES {
        AppContainerSid: profile.sid,
        Capabilities: null_mut(),
        CapabilityCount: 0,
        Reserved: 0,
    };
    let jobs = [job.0];
    let mut attributes = Attributes::new(3)?;
    attributes.set(PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize, &capabilities)?;
    attributes.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize, &handles)?;
    // Atomic membership at process creation avoids a runnable or orphaned
    // untracked child if the helper is killed during startup.
    attributes.set(PROC_THREAD_ATTRIBUTE_JOB_LIST as usize, &jobs)?;
    let mut startup = STARTUPINFOEXW::default();
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.StartupInfo.hStdInput = handles[0];
    startup.StartupInfo.hStdOutput = handles[1];
    startup.StartupInfo.hStdError = handles[2];
    startup.lpAttributeList = attributes.pointer;
    ensure_parent_alive(&parent)?;
    let mut process = PROCESS_INFORMATION::default();
    let application = wide(executable.as_os_str())?;
    let cwd = wide(cwd.as_os_str())?;
    let mut args = Vec::new();
    quote(&mut args, executable.as_os_str())?;
    for arg in &plan.args {
        args.push(b' ' as u16);
        quote(&mut args, OsStr::new(arg))?;
    }
    args.push(0);
    let mut environment = environment(&plan.env)?;
    if unsafe {
        CreateProcessW(application.as_ptr(), args.as_mut_ptr(), null(), null(), 1,
            CREATE_NO_WINDOW | CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT,
            environment.as_mut_ptr().cast(), cwd.as_ptr(), &startup.StartupInfo, &mut process)
    } == 0 { return Err(io::Error::last_os_error()); }
    let child = Handle::new(process.hProcess)?;
    let thread = Handle::new(process.hThread)?;
    // Do not resume a process merely because it has some AppContainer token.
    // Verify the exact fresh SID, absence of capabilities, and our job.
    let verified = (|| {
        verify_container(child.0, profile.sid)?;
        let mut in_job = 0;
        if unsafe { IsProcessInJob(child.0, job.0, &mut in_job) } == 0 || in_job != 1 {
            return Err(denied("Worker is not in its dedicated job"));
        }
        ensure_parent_alive(&parent)?;
        if unsafe { ResumeThread(thread.0) } == u32::MAX { return Err(io::Error::last_os_error()); }
        Ok(())
    })();
    if let Err(error) = verified {
        // If membership itself failed, dropping the job might not kill this
        // suspended process. Terminate it explicitly as well.
        unsafe { TerminateProcess(child.0, 1); }
        return Err(error);
    }
    // The helper may be launched without the tray's outer Job Object.
    // Wait on both process handles so abrupt server death also tears down
    // the confined child. The private kill-on-close job is the fallback
    // for every error path, including failure to confirm termination.
    let wait = [parent.0, child.0];
    match unsafe { WaitForMultipleObjects(wait.len() as u32, wait.as_ptr(), 0, INFINITE) } {
        WAIT_OBJECT_0 => {
            if unsafe { WaitForSingleObject(child.0, 0) } != WAIT_OBJECT_0 {
                if unsafe { TerminateProcess(child.0, 1) } == 0
                    && unsafe { WaitForSingleObject(child.0, 0) } != WAIT_OBJECT_0 {
                    return Err(io::Error::last_os_error());
                }
                if unsafe { WaitForSingleObject(child.0, 5000) } != WAIT_OBJECT_0 {
                    return Err(denied("Could not confirm protected child termination after server exit"));
                }
            }
            return Err(denied("Compute server exited; protected worker stopped"));
        }
        result if result == WAIT_OBJECT_0 + 1 => {}
        _ => return Err(io::Error::last_os_error()),
    }
    let mut code = 0u32;
    if unsafe { GetExitCodeProcess(child.0, &mut code) } == 0 { return Err(io::Error::last_os_error()); }
    Ok(code as i32)
}

fn verify_container(process: HANDLE, expected_sid: PSID) -> io::Result<()> {
    let mut token = null_mut();
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let token = Handle::new(token)?;
    let mut is_container = 0u32;
    let mut size = 0u32;
    if unsafe {
        GetTokenInformation(token.0, TokenIsAppContainer,
            (&mut is_container as *mut u32).cast(), size_of::<u32>() as u32, &mut size)
    } == 0 || is_container != 1 {
        return Err(denied("Worker did not receive an AppContainer token"));
    }
    let sid = token_info(token.0, TokenAppContainerSid)?;
    if sid.len() * size_of::<usize>() < size_of::<TOKEN_APPCONTAINER_INFORMATION>() {
        return Err(denied("Missing worker AppContainer SID"));
    }
    let info = unsafe { &*sid.as_ptr().cast::<TOKEN_APPCONTAINER_INFORMATION>() };
    if info.TokenAppContainer.is_null() || unsafe { EqualSid(info.TokenAppContainer, expected_sid) } == 0 {
        return Err(denied("Worker AppContainer SID mismatch"));
    }
    let capabilities = token_info(token.0, TokenCapabilities)?;
    // TOKEN_GROUPS has a variable-length trailing array, and an empty
    // capability list can be shorter than size_of::<TOKEN_GROUPS>().
    if capabilities.is_empty() || unsafe { *capabilities.as_ptr().cast::<u32>() } != 0 {
        return Err(denied("Worker has unexpected AppContainer capabilities"));
    }
    Ok(())
}

fn token_info(token: HANDLE, class: windows_sys::Win32::Security::TOKEN_INFORMATION_CLASS) -> io::Result<Vec<usize>> {
    let mut length = 0u32;
    unsafe { GetTokenInformation(token, class, null_mut(), 0, &mut length); }
    if length == 0 || length > 65536 { return Err(denied("Unexpected worker token information size")); }
    let mut data = vec![0usize; (length as usize).div_ceil(size_of::<usize>())];
    if unsafe { GetTokenInformation(token, class, data.as_mut_ptr().cast(), length, &mut length) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(data)
}

fn grant_stage(stage: &Path, sid: &str) -> io::Result<()> {
    let system = std::env::var_os("SystemRoot").map(PathBuf::from)
        .ok_or_else(|| denied("Missing Windows SystemRoot"))?;
    if !system.is_absolute() { return Err(denied("Invalid SystemRoot")); }
    let icacls = system.join(r"System32\icacls.exe");
    // All staged inputs were produced by the trusted server, before the
    // child starts. Only this ephemeral tree receives the new package SID.
    let grant = format!("*{sid}:(OI)(CI)M");
    for args in [vec!["/grant", grant.as_str(), "/T", "/Q"], vec!["/setintegritylevel", "(OI)(CI)L", "/T", "/Q"]] {
        let status = std::process::Command::new(&icacls).arg(stage).args(args)
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::inherit()).status()?;
        if !status.success() { return Err(denied("Could not provision isolated worker stage ACL")); }
    }
    Ok(())
}

fn wide(value: &OsStr) -> io::Result<Vec<u16>> {
    let mut out: Vec<_> = value.encode_wide().collect();
    if out.contains(&0) { return Err(denied("NUL in Windows process argument")); }
    out.push(0);
    Ok(out)
}

fn quote(out: &mut Vec<u16>, value: &OsStr) -> io::Result<()> {
    // Windows CRT command-line quoting, not shell interpolation.
    let units = wide(value)?;
    let slash = b'\\' as u16;
    let double = b'"' as u16;
    out.push(double);
    let mut slashes = 0;
    for &unit in &units[..units.len() - 1] {
        if unit == slash { slashes += 1; continue; }
        if unit == double {
            out.extend(std::iter::repeat_n(slash, slashes * 2 + 1));
        } else {
            out.extend(std::iter::repeat_n(slash, slashes));
        }
        slashes = 0;
        out.push(unit);
    }
    out.extend(std::iter::repeat_n(slash, slashes * 2));
    out.push(double);
    Ok(())
}

fn environment(values: &[(String, String)]) -> io::Result<Vec<u16>> {
    let mut values = values.to_vec();
    values.sort_by_key(|(name, _)| name.to_ascii_uppercase());
    let mut result = Vec::new();
    for (name, value) in values {
        if name.is_empty() || name.contains('=') { return Err(denied("Invalid environment key")); }
        result.extend(wide(OsStr::new(&format!("{name}={value}")))?);
    }
    if result.is_empty() { result.push(0); }
    result.push(0);
    Ok(result)
}
