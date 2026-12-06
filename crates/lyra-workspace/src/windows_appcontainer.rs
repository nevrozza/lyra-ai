//! Windows native sandbox foundation. Test-only until project grants,
 //! restricted I/O and terminal lifecycle have been audited and integrated.
use std::{ffi::OsStr,io,os::windows::{ffi::OsStrExt,io::AsRawHandle},path::Path,ptr};
use windows_sys::Win32::{
    Foundation::{CloseHandle, SetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT, LocalFree, WAIT_OBJECT_0},
    Security::{EqualSid, FreeSid, GetTokenInformation, PSID, SECURITY_CAPABILITIES, TokenIsAppContainer, TokenAppContainerSid, TOKEN_APPCONTAINER_INFORMATION, TOKEN_QUERY,
        Authorization::ConvertSidToStringSidW,
        Isolation::{CreateAppContainerProfile,DeleteAppContainerProfile}},
    System::{
        JobObjects::{IsProcessInJob,CreateJobObjectW,SetInformationJobObject,QueryInformationJobObject,TerminateJobObject,JobObjectBasicAccountingInformation,JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
            JobObjectExtendedLimitInformation,JOBOBJECT_EXTENDED_LIMIT_INFORMATION,JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE},
        Threading::{CreateProcessW,DeleteProcThreadAttributeList,InitializeProcThreadAttributeList,
            UpdateProcThreadAttribute,GetExitCodeProcess,OpenProcessToken,ResumeThread,TerminateProcess,
            WaitForSingleObject,CREATE_NO_WINDOW,CREATE_SUSPENDED,CREATE_UNICODE_ENVIRONMENT,
            EXTENDED_STARTUPINFO_PRESENT,PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,PROC_THREAD_ATTRIBUTE_HANDLE_LIST,PROC_THREAD_ATTRIBUTE_JOB_LIST,STARTF_USESTDHANDLES,
            PROCESS_INFORMATION,STARTUPINFOEXW,LPPROC_THREAD_ATTRIBUTE_LIST},
    },
};

fn wide(s:impl AsRef<OsStr>)->io::Result<Vec<u16>>{
    let mut value=s.as_ref().encode_wide().collect::<Vec<_>>();
    if value.contains(&0){return Err(io::Error::other("Embedded NUL in Windows parameter"))}
    value.push(0);Ok(value)
}
fn check(ok:i32)->io::Result<()>{
    if ok==0{Err(io::Error::last_os_error())}else{Ok(())}
}
fn stage(ok:i32,name:&str)->io::Result<()>{
    check(ok).map_err(|e|io::Error::new(e.kind(),format!("{name}: {e}")))
}
fn environment(entries:&[(&str,&OsStr)])->io::Result<Vec<u16>>{
    // Windows expects a case-insensitively sorted UTF-16 environment.
    // Only the explicit allowlist is serialized, not the parent environment.
    let mut entries=entries.to_vec();
    entries.sort_by_key(|(name,_)|name.to_ascii_uppercase());
    let mut block=Vec::new();
    let mut previous=String::new();
    for (name,value) in entries{
        let key=name.to_ascii_uppercase();
        if key.is_empty()||key==previous||key.contains('=')||key.contains('\0'){
            return Err(io::Error::other("Invalid or duplicate environment name"))
        }
        previous=key;
        let value=wide(value)?;
        block.extend(name.encode_utf16());
        block.push('=' as u16);
        block.extend(value);
    }
    block.push(0);
    Ok(block)
}
struct Handle(HANDLE);
impl Drop for Handle{fn drop(&mut self){unsafe{CloseHandle(self.0);}}}
struct Profile{ name:Vec<u16>,sid:PSID }
impl Profile{
    fn new(name:&str)->io::Result<Self>{
        let name=wide(name)?;
        let mut sid=ptr::null_mut();
        let hr=unsafe{CreateAppContainerProfile(name.as_ptr(),name.as_ptr(),name.as_ptr(),ptr::null(),0,&mut sid)};
        // Do not open an existing profile: it may have previous grants.
        if hr!=0{return Err(io::Error::other(format!("CreateAppContainerProfile HRESULT {hr:#x}")))}
        let profile=Self{name,sid};
        if profile.sid.is_null(){return Err(io::Error::other("Missing AppContainer SID"))}
        Ok(profile)
    }
    fn sid_string(&self)->io::Result<String>{
        let mut text=ptr::null_mut();
        check(unsafe{ConvertSidToStringSidW(self.sid,&mut text)})?;
        let mut len=0;
        unsafe{
            while *text.add(len)!=0{len+=1}
            let value=String::from_utf16(std::slice::from_raw_parts(text,len));
            LocalFree(text.cast());
            value.map_err(io::Error::other)
        }
    }
}
impl Drop for Profile{
    fn drop(&mut self){
        unsafe{
            if !self.sid.is_null(){FreeSid(self.sid);}
            let hr=DeleteAppContainerProfile(self.name.as_ptr());
            if hr!=0{eprintln!("AppContainer profile cleanup failed: {hr:#x}");}
        }
    }
}
struct Attributes{
    // usize storage ensures native alignment; the pointer stays stable.
    _storage:Vec<usize>, list:LPPROC_THREAD_ATTRIBUTE_LIST,
}
impl Attributes{
    fn new(count:u32)->io::Result<Self>{
        let mut bytes=0;
        unsafe{InitializeProcThreadAttributeList(ptr::null_mut(),count,0,&mut bytes);}
        if bytes==0||bytes>65536{return Err(io::Error::other("Invalid process attribute size"))}
        let mut storage=vec![0usize;bytes.div_ceil(size_of::<usize>())];
        let list=storage.as_mut_ptr().cast();
        check(unsafe{InitializeProcThreadAttributeList(list,count,0,&mut bytes)})?;
        Ok(Self{_storage:storage,list})
    }
}
impl Drop for Attributes{fn drop(&mut self){unsafe{DeleteProcThreadAttributeList(self.list);}}}
fn verify_appcontainer(process:HANDLE)->io::Result<()>{
    let mut token=ptr::null_mut();
    check(unsafe{OpenProcessToken(process,TOKEN_QUERY,&mut token)})?;
    let token=Handle(token);
    let mut actual=0u32;
    let mut bytes=0u32;
    check(unsafe{GetTokenInformation(token.0,TokenIsAppContainer,ptr::from_mut(&mut actual).cast(),size_of::<u32>() as u32,&mut bytes)})?;
    if actual!=1||bytes!=size_of::<u32>() as u32{return Err(io::Error::other("Process was not created in AppContainer"))}
    Ok(())
}
// Check the specific fresh container SID, not merely the token's boolean
// AppContainer bit. An unrelated container must never inherit these grants.
fn verify_profile_sid(process:HANDLE,expected:PSID)->io::Result<()>{
    let mut token=ptr::null_mut();
    check(unsafe{OpenProcessToken(process,TOKEN_QUERY,&mut token)})?;
    let token=Handle(token);
    let mut bytes=0u32;
    unsafe{GetTokenInformation(token.0,TokenAppContainerSid,ptr::null_mut(),0,&mut bytes);}
    if (bytes as usize)<size_of::<TOKEN_APPCONTAINER_INFORMATION>()||bytes>65536{
        return Err(io::Error::other("Invalid AppContainer token SID size"))
    }
    let mut storage=vec![0usize;(bytes as usize).div_ceil(size_of::<usize>())];
    check(unsafe{GetTokenInformation(token.0,TokenAppContainerSid,storage.as_mut_ptr().cast(),bytes,&mut bytes)})?;
    let info=unsafe{&*storage.as_ptr().cast::<TOKEN_APPCONTAINER_INFORMATION>()};
    if info.TokenAppContainer.is_null()||unsafe{EqualSid(info.TokenAppContainer,expected)}==0{
        return Err(io::Error::other("AppContainer token SID does not match the fresh profile"))
    }
    Ok(())
}
// Child ends only: the parent retains the other ends, non-inheritable.
// HANDLE_LIST is the entire inheritance allowlist, not a supplement to
// ambient process handles. All objects are anonymous pipes.
struct ChildStdio{
    input:io::PipeReader,
    output:io::PipeWriter,
    error:io::PipeWriter,
}
struct HostStdio{
    input:io::PipeWriter,
    output:io::PipeReader,
    error:io::PipeReader,
}
fn inheritable(handle:HANDLE,yes:bool)->io::Result<()>{
    check(unsafe{SetHandleInformation(handle,HANDLE_FLAG_INHERIT,if yes{HANDLE_FLAG_INHERIT}else{0})})
}
fn pipes()->io::Result<(HostStdio,ChildStdio)>{
    let (input,host_input)=io::pipe()?;
    let (host_output,output)=io::pipe()?;
    let (host_error,error)=io::pipe()?;
    for handle in [host_input.as_raw_handle(),host_output.as_raw_handle(),host_error.as_raw_handle()]{
        inheritable(handle,false)?;
    }
    for handle in [input.as_raw_handle(),output.as_raw_handle(),error.as_raw_handle()]{
        inheritable(handle,true)?;
    }
    Ok((HostStdio{input:host_input,output:host_output,error:host_error},ChildStdio{input,output,error}))
}
impl ChildStdio{
    fn handles(&self)->[HANDLE;3]{[self.input.as_raw_handle(),self.output.as_raw_handle(),self.error.as_raw_handle()]}
}
// Test-only session: field order drops the child/job before releasing the
// journal lease on error. Normal completion explicitly drains the job and
// verifies restoration; Drop never tries to restore ACLs. A surviving
// journal after abnormal termination still needs confirmed job death.
struct JobTreeSession{
    child:Child,
    lease:crate::windows_acl_recovery::TreeLease,
}
impl JobTreeSession{
    fn start(profile:&Profile,exe:&Path,line:&OsStr,cwd:&Path,env:&[u16],stdio:Option<ChildStdio>,
        roots:&[std::path::PathBuf],journal:&Path,inherited:bool)->io::Result<Self>{
        let lease=crate::windows_acl_recovery::TreeLease::acquire(roots,journal,&profile.sid_string()?,inherited)?;
        // A failed launch leaves the write-ahead record available; do not
        // discard it or guess whether cleanup completed in an error path.
        let child=launch_scoped(profile,exe,line,cwd,env,stdio)?;
        Ok(Self{child,lease})
    }
    fn restore_after_empty(&self)->io::Result<()>{
        if self.child.active_processes()?!=0{
            return Err(io::Error::new(io::ErrorKind::PermissionDenied,"Cannot restore tree ACLs while the job is active"))
        }
        self.lease.restore()
    }
    fn finish(mut self,timeout:std::time::Duration)->io::Result<u32>{
        let status=self.child.stop_and_wait(timeout)?;
        self.restore_after_empty()?;
        Ok(status)
    }
}
fn job_accounting(job:&Handle)->io::Result<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>{
    let mut info=JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
    check(unsafe{QueryInformationJobObject(job.0,JobObjectBasicAccountingInformation,
        ptr::from_mut(&mut info).cast(),size_of_val(&info) as u32,ptr::null_mut())})?;
    Ok(info)
}
fn job_active(job:&Handle)->io::Result<u32>{Ok(job_accounting(job)?.ActiveProcesses)}
struct Child{job:Handle,process:Option<Handle>}
impl Child{
    fn wait(&self,timeout_ms:u32)->io::Result<u32>{
        let process=self.process.as_ref().ok_or_else(||io::Error::other("Process handle already released"))?;
        if unsafe{WaitForSingleObject(process.0,timeout_ms)}!=WAIT_OBJECT_0{
            return Err(io::Error::other("AppContainer child did not exit within deadline"))
        }
        let mut status=0;
        check(unsafe{GetExitCodeProcess(process.0,&mut status)})?;
        Ok(status)
    }
    fn active_processes(&self)->io::Result<u32>{job_active(&self.job)}
    fn stop_and_wait(&mut self,timeout:std::time::Duration)->io::Result<u32>{
        let deadline=std::time::Instant::now()+timeout;
        if self.active_processes()?!=0{
            stage(unsafe{TerminateJobObject(self.job.0,1)},"TerminateJobObject")?;
        }
        // A terminated process can remain in job accounting until its
        // outstanding handles are closed. Observe exit, then release ours.
        let status=self.wait(timeout.as_millis().min(u32::MAX as u128-1) as u32)?;
        drop(self.process.take());
        while self.active_processes()?!=0{
            if std::time::Instant::now()>=deadline{return Err(io::Error::other("Job did not drain before deadline"))}
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        Ok(status)
    }
}
impl Drop for Child{
    fn drop(&mut self){
        // Kill the entire job on handle close; explicitly terminate the
        // main process first and wait briefly to bound profile cleanup.
        if let Some(process)=self.process.as_ref(){unsafe{TerminateProcess(process.0,1);WaitForSingleObject(process.0,5000);}}
        let _=&self.job;
    }
}
// Only the fixed, test-owned executable and arguments are used in this
// foundation. No caller-supplied project script or inherited host handles.
fn launch(profile:&Profile,exe:&Path,command_line:&OsStr,cwd:&Path,environment:&[u16])->io::Result<Child>{
    launch_scoped(profile,exe,command_line,cwd,environment,None)
}
fn launch_scoped(profile:&Profile,exe:&Path,command_line:&OsStr,cwd:&Path,environment:&[u16],stdio:Option<ChildStdio>)->io::Result<Child>{
    launch_checked(profile,exe,command_line,cwd,environment,stdio,|_|Ok(()))
}
fn create_job()->io::Result<Handle>{
    let job=unsafe{CreateJobObjectW(ptr::null(),ptr::null())};
    if job.is_null(){return Err(io::Error::last_os_error())}
    let job=Handle(job);
    let mut limits=JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags=JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    check(unsafe{SetInformationJobObject(job.0,JobObjectExtendedLimitInformation,ptr::from_ref(&limits).cast(),size_of_val(&limits) as u32)})?;
    // Never inherit the job handle: the creator must own its lifetime.
    inheritable(job.0,false)?;
    Ok(job)
}
fn launch_checked(profile:&Profile,exe:&Path,command_line:&OsStr,cwd:&Path,environment:&[u16],stdio:Option<ChildStdio>,before_resume:impl FnOnce(u32)->io::Result<()>)->io::Result<Child>{
    launch_in_job(profile.sid,create_job()?,exe,command_line,cwd,environment,stdio,before_resume)
}
// Only used by trusted, fixed test supervisors. Never pass a job handle
// to the sandbox itself or accept one from an untrusted request.
fn launch_in_job(sid:PSID,job:Handle,exe:&Path,command_line:&OsStr,cwd:&Path,environment:&[u16],stdio:Option<ChildStdio>,before_resume:impl FnOnce(u32)->io::Result<()>)->io::Result<Child>{
    if environment.len()<2||!environment.ends_with(&[0,0]){
        return Err(io::Error::other("Expected explicit double-NUL environment"))
    }
    let exe=wide(exe)?;
    let cwd=wide(cwd)?;
    let mut line=wide(command_line)?;
    let mut caps=SECURITY_CAPABILITIES{AppContainerSid:sid,Capabilities:ptr::null_mut(),CapabilityCount:0,Reserved:0};
    let mut inherited=stdio.as_ref().map(ChildStdio::handles);
    // The kernel assigns this single job during CreateProcessW. No
    // post-creation AssignProcessToJobObject fallback is allowed.
    let mut jobs=[job.0];
    let attrs=Attributes::new(if stdio.is_some(){3}else{2})?;
    stage(unsafe{UpdateProcThreadAttribute(attrs.list,0,PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
        jobs.as_mut_ptr().cast(),size_of_val(&jobs),ptr::null_mut(),ptr::null_mut())},"UpdateProcThreadAttribute(JOB_LIST)")?;
    check(unsafe{UpdateProcThreadAttribute(attrs.list,0,PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize,
        ptr::from_mut(&mut caps).cast(),size_of::<SECURITY_CAPABILITIES>(),ptr::null_mut(),ptr::null())})?;
    let mut startup=STARTUPINFOEXW::default();
    startup.StartupInfo.cb=size_of::<STARTUPINFOEXW>() as u32;
    startup.lpAttributeList=attrs.list;
    if let Some(handles)=inherited.as_mut(){
        check(unsafe{UpdateProcThreadAttribute(attrs.list,0,PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
            handles.as_mut_ptr().cast(),size_of_val(handles),ptr::null_mut(),ptr::null_mut())})?;
        startup.StartupInfo.dwFlags=STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput=handles[0];startup.StartupInfo.hStdOutput=handles[1];startup.StartupInfo.hStdError=handles[2];
    }

    let mut info=PROCESS_INFORMATION::default();
    stage(unsafe{CreateProcessW(exe.as_ptr(),line.as_mut_ptr(),ptr::null(),ptr::null(),i32::from(stdio.is_some()),
        CREATE_SUSPENDED|CREATE_NO_WINDOW|CREATE_UNICODE_ENVIRONMENT|EXTENDED_STARTUPINFO_PRESENT,
        environment.as_ptr().cast(),cwd.as_ptr(),&startup.StartupInfo,&mut info)},"CreateProcessW(AppContainer)")?;
    // Close host copies of the child endpoints immediately; otherwise
    // EOF cannot be observed by the parent or the payload.
    drop(attrs);
    drop(stdio);
    let child=Child{job,process:Some(Handle(info.hProcess))};
    let thread=Handle(info.hThread);
    // Verify both the token and membership in our exact job before resume.
    let process=child.process.as_ref().unwrap().0;
    verify_appcontainer(process).map_err(|e|io::Error::other(format!("Verify AppContainer token: {e}")))?;
    verify_profile_sid(process,sid)?;
    let mut member=0;
    stage(unsafe{IsProcessInJob(process,child.job.0,&mut member)},"IsProcessInJob")?;
    if member==0{return Err(io::Error::other("Process was not assigned to its job at creation"))}
    before_resume(info.dwProcessId)?;
    if unsafe{ResumeThread(thread.0)}!=1{return Err(io::Error::other("Unexpected suspended-thread state"))}
    Ok(child)
}

#[test]
fn windows_appcontainer_foundation_environment_is_sorted_and_explicit(){
    let block=environment(&[("z",OsStr::new("last")),("LOCALAPPDATA",OsStr::new(r"C:\Users\Test\AppData\Local")),("A",OsStr::new("first"))]).unwrap();
    let decoded=String::from_utf16(&block).unwrap();
    assert_eq!(decoded,"A=first\0LOCALAPPDATA=C:\\Users\\Test\\AppData\\Local\0z=last\0\0");
    assert!(environment(&[("a",OsStr::new("one")),("A",OsStr::new("two"))]).is_err());
}
#[test]
#[ignore="fixed child payload, launched only by windows_appcontainer_foundation"]
fn windows_appcontainer_child_fixture(){
    let root=std::env::var_os("LYRA_TEST_ROOT").expect("fixture root");
    let outside=std::env::var_os("LYRA_TEST_OUTSIDE").expect("outside sentinel");
    let root=Path::new(&root);
    assert!(std::env::var_os("LOCALAPPDATA").is_some(),"Windows did not provide AppContainer LOCALAPPDATA");
    verify_appcontainer(unsafe{windows_sys::Win32::System::Threading::GetCurrentProcess()}).unwrap();
    assert_eq!(std::fs::read(root.join("allowed.txt")).unwrap(),b"allowed");
    assert!(std::fs::write(root.join("allowed.txt"),b"unexpected").is_err());
    assert!(std::fs::write(root.join("new.txt"),b"unexpected").is_err());
    assert!(std::fs::read(&outside).is_err());
    assert!(std::fs::write(&outside,b"unexpected").is_err());
    let addr=std::env::var("LYRA_TEST_HOST").unwrap().parse().unwrap();
    assert!(std::net::TcpStream::connect_timeout(&addr,std::time::Duration::from_secs(2)).is_err());
    // Distinct success code proves the exact ignored fixture actually ran;
    // a harness invocation matching zero tests cannot accidentally pass.
    std::process::exit(42);
}

#[test]
fn windows_appcontainer_foundation(){
    use std::{fs,net::TcpListener,process::Command};
    let temp=tempfile::Builder::new().prefix("lyra-ac-").tempdir().unwrap();
    let name=format!("Lyra.Test.{}.{}",std::process::id(),temp.path().file_name().unwrap().to_string_lossy());
    let profile=Profile::new(&name).unwrap();
    let granted=temp.path().join("granted");
    fs::create_dir(&granted).unwrap();
    let outside=temp.path().join("outside.txt");
    fs::write(&outside,b"private").unwrap();
    fs::write(granted.join("allowed.txt"),b"allowed").unwrap();
    let exe=granted.join("fixture.exe");
    fs::copy(std::env::current_exe().unwrap(),&exe).unwrap();
    let system=std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap());
    // Test fixture only: never edit ACLs of any real project or parent.
    let grant=format!("*{}:(OI)(CI)RX",profile.sid_string().unwrap());
    let result=Command::new(system.join(r"System32\icacls.exe")).arg(&granted)
        .args(["/grant",&grant]).output().unwrap();
    assert!(result.status.success(),"fixture ACL: {}",String::from_utf8_lossy(&result.stderr));
    let listener=TcpListener::bind("127.0.0.1:0").unwrap();
    let host=listener.local_addr().unwrap().to_string();
    // The Windows AppContainer process creator requires LOCALAPPDATA to
    // locate its package profile. Windows redirects LOCALAPPDATA/TMP/TEMP
    // for the new container. Do not copy arbitrary host variables or secrets.
    let local=std::env::var_os("LOCALAPPDATA").expect("Windows AppContainer launcher requires LOCALAPPDATA");
    assert!(Path::new(&local).is_absolute());
    let env=environment(&[
        ("LOCALAPPDATA",local.as_os_str()),
        ("LYRA_TEST_HOST",OsStr::new(&host)),
        ("LYRA_TEST_OUTSIDE",outside.as_os_str()),
        ("LYRA_TEST_ROOT",granted.as_os_str()),
        ("SystemRoot",system.as_os_str()),
        ("WINDIR",system.as_os_str()),
    ]).unwrap();
    let line=format!("\"{}\" --ignored --exact windows_appcontainer::windows_appcontainer_child_fixture --test-threads=1",exe.display());
    let child=launch(&profile,&exe,OsStr::new(&line),&granted,&env).unwrap();
    assert_eq!(child.wait(30000).unwrap(),42,"native fixture failed or did not run");
    drop(child);
    assert_eq!(fs::read(&outside).unwrap(),b"private");
    assert_eq!(fs::read(granted.join("allowed.txt")).unwrap(),b"allowed");
    assert!(!granted.join("new.txt").exists());
    listener.set_nonblocking(true).unwrap();
    assert!(matches!(listener.accept(),Err(e) if e.kind()==io::ErrorKind::WouldBlock));
}


// All ACL operations below are restricted to disposable fixtures created
// by this test. Never call this helper with an actual registered project.
fn fixture_acl(system:&Path,path:&Path,args:&[&str]){
    let result=std::process::Command::new(system.join(r"System32\icacls.exe"))
        .arg(path).args(args).output().unwrap();
    assert!(result.status.success(),"fixture ACL {args:?} on {path:?}: {}; {}",
        String::from_utf8_lossy(&result.stdout),String::from_utf8_lossy(&result.stderr));
}
#[test]
#[ignore="fixed child payload for the multi-root AppContainer test"]
fn windows_appcontainer_multi_root_child(){
    use std::{fs,path::PathBuf};
    let first=PathBuf::from(std::env::var_os("LYRA_TEST_ROOT").unwrap());
    let second=PathBuf::from(std::env::var_os("LYRA_TEST_SECOND").unwrap());
    let outside=PathBuf::from(std::env::var_os("LYRA_TEST_OUTSIDE").unwrap());
    let mode=std::env::var("LYRA_TEST_MODE").unwrap();
    verify_appcontainer(unsafe{windows_sys::Win32::System::Threading::GetCurrentProcess()}).unwrap();
    assert!(fs::read(&outside).is_err(),"unexpected outside read");
    assert!(fs::write(&outside,b"unexpected").is_err(),"unexpected outside write");
    assert!(fs::remove_file(&outside).is_err(),"unexpected outside deletion");
    let addr=std::env::var("LYRA_TEST_HOST").unwrap().parse().unwrap();
    assert!(std::net::TcpStream::connect_timeout(&addr,std::time::Duration::from_secs(2)).is_err());
    if mode=="revoked"{
        for root in [&first,&second]{
            assert!(fs::read(root.join("allowed.txt")).is_err(),"revoked read succeeded");
            assert!(fs::write(root.join("new-after-revoke.txt"),b"unexpected").is_err(),"revoked create succeeded");
        }
        assert!(fs::read(second.join("protected/nested.txt")).is_err(),"protected child grant survived revocation");
        std::process::exit(42);
    }
    assert_eq!(fs::read(first.join("allowed.txt")).unwrap(),b"first");
    assert_eq!(fs::read(second.join("allowed.txt")).unwrap(),b"second");
    assert_eq!(fs::read(second.join("protected/nested.txt")).unwrap(),b"nested");
    if mode=="read-only"{
        for root in [&first,&second]{
            assert!(fs::write(root.join("allowed.txt"),b"unexpected").is_err());
            assert!(fs::write(root.join("new.txt"),b"unexpected").is_err());
            assert!(fs::remove_file(root.join("allowed.txt")).is_err());
            assert!(fs::create_dir(root.join("new-dir")).is_err());
        }
        assert!(fs::write(second.join("protected/nested.txt"),b"unexpected").is_err());
    }else{
        assert_eq!(mode,"writable");
        // Both roots are usable in one process, including pre-existing
        // protected child ACLs and newly created nested directories/files.
        fs::write(first.join("allowed.txt"),b"edited-first").unwrap();
        fs::write(second.join("allowed.txt"),b"edited-second").unwrap();
        fs::write(second.join("protected/nested.txt"),b"edited-nested").unwrap();
        fs::create_dir(first.join("generated")).unwrap();
        fs::create_dir(second.join("generated")).unwrap();
        fs::copy(first.join("allowed.txt"),second.join("generated/copied.txt")).unwrap();
        fs::rename(second.join("generated/copied.txt"),first.join("generated/moved.txt")).unwrap();
        fs::write(second.join("generated/result.txt"),b"result").unwrap();
        for root in [&first,&second]{
            fs::write(root.join("generated/remove.txt"),b"temporary").unwrap();
            fs::remove_file(root.join("generated/remove.txt")).unwrap();
            fs::create_dir(root.join("generated/empty")).unwrap();
            fs::remove_dir(root.join("generated/empty")).unwrap();
            // The grant is on the selected root, not its parent.
            assert!(fs::rename(root,root.with_extension("moved-root")).is_err(),"root rename unexpectedly succeeded");
        }
    }
    std::process::exit(42);
}

#[test]
fn windows_appcontainer_foundation_multiple_roots(){
    use std::{fs,net::TcpListener,path::PathBuf};
    let temp=tempfile::Builder::new().prefix("lyra-ac-multi-").tempdir().unwrap();
    let name=format!("Lyra.Multi.{}.{}",std::process::id(),temp.path().file_name().unwrap().to_string_lossy());
    let profile=Profile::new(&name).unwrap();
    let fixture=temp.path().join("runner");
    let first=temp.path().join("first");
    let second=temp.path().join("second");
    let protected=second.join("protected");
    for dir in [&fixture,&first,&second,&protected]{fs::create_dir(dir).unwrap();}
    let outside=temp.path().join("outside.txt");
    fs::write(&outside,b"private").unwrap();
    fs::write(first.join("allowed.txt"),b"first").unwrap();
    fs::write(second.join("allowed.txt"),b"second").unwrap();
    fs::write(protected.join("nested.txt"),b"nested").unwrap();
    let exe=fixture.join("fixture.exe");
    fs::copy(std::env::current_exe().unwrap(),&exe).unwrap();
    let system=PathBuf::from(std::env::var_os("SystemRoot").unwrap());
    // Simulate a pre-existing directory with inheritance disabled.
    fixture_acl(&system,&protected,&["/inheritance:d"]);
    // Refuse a linked file before changing any ACL in either project.
    let pinned=crate::remote_fs::Root::capture(&first.canonicalize().unwrap()).unwrap();
    let link=first.join("outside-link.txt");
    fs::hard_link(&outside,&link).unwrap();
    assert!(pinned.inspect_windows_native_tree(&||false).is_err());
    fs::remove_file(&link).unwrap();
    // A real NTFS directory junction to another disposable directory must
    // also be refused. Remove the junction itself, never follow it.
    let ungranted=temp.path().join("ungranted-dir");
    fs::create_dir(&ungranted).unwrap();
    fs::write(ungranted.join("sentinel.txt"),b"private-dir").unwrap();
    let junction=first.join("junction");
    let result=std::process::Command::new(system.join(r"System32\cmd.exe"))
        .args(["/D","/C","mklink","/J"]).arg(&junction).arg(&ungranted).output().unwrap();
    assert!(result.status.success(),"junction fixture: {}; {}",String::from_utf8_lossy(&result.stdout),String::from_utf8_lossy(&result.stderr));
    assert!(pinned.inspect_windows_native_tree(&||false).is_err(),"reparse point accepted");
    fs::remove_dir(&junction).unwrap();
    assert_eq!(fs::read(ungranted.join("sentinel.txt")).unwrap(),b"private-dir");
    assert!(pinned.inspect_windows_native_tree(&||true).is_err());
    pinned.inspect_windows_native_tree(&||false).unwrap();
    crate::remote_fs::Root::capture(&second.canonicalize().unwrap()).unwrap()
        .inspect_windows_native_tree(&||false).unwrap();
    drop(pinned);

    let sid=format!("*{}",profile.sid_string().unwrap());
    let read=format!("{sid}:(OI)(CI)RX");
    let modify=format!("{sid}:(OI)(CI)M");
    let no_root_delete=format!("{sid}:(D)");
    fixture_acl(&system,&fixture,&["/grant",&read]);
    let listener=TcpListener::bind("127.0.0.1:0").unwrap();
    let host=listener.local_addr().unwrap().to_string();
    let local=std::env::var_os("LOCALAPPDATA").unwrap();
    let line=format!("\"{}\" --ignored --exact windows_appcontainer::windows_appcontainer_multi_root_child --test-threads=1",exe.display());
    let run=|mode:&str|{
        let env=environment(&[
            ("LOCALAPPDATA",local.as_os_str()),
            ("LYRA_TEST_HOST",OsStr::new(&host)),
            ("LYRA_TEST_OUTSIDE",outside.as_os_str()),
            ("LYRA_TEST_ROOT",first.as_os_str()),
            ("LYRA_TEST_SECOND",second.as_os_str()),
            ("LYRA_TEST_MODE",OsStr::new(mode)),
            ("SystemRoot",system.as_os_str()),
            ("WINDIR",system.as_os_str()),
        ]).unwrap();
        let child=launch(&profile,&exe,OsStr::new(&line),&fixture,&env)
            .unwrap_or_else(|e|panic!("launch {mode}: {e}"));
        assert_eq!(child.wait(30000).unwrap(),42,"fixture {mode} failed or did not run");
        drop(child);
    };
    for root in [&first,&second]{
        fixture_acl(&system,root,&["/grant",&read,"/T","/L"]);
    }
    run("read-only");
    for root in [&first,&second]{
        // A low-integrity AppContainer needs both DACL and mandatory
        // integrity permission to write. Do NOT lower real project labels.
        fixture_acl(&system,root,&["/setintegritylevel","(OI)(CI)L","/T","/L"]);
        fixture_acl(&system,root,&["/grant:r",&modify,"/T","/L"]);
        // Root-only explicit denial; child deletions remain permitted.
        fixture_acl(&system,root,&["/deny",&no_root_delete,"/L"]);
    }
    run("writable");
    assert_eq!(fs::read(first.join("allowed.txt")).unwrap(),b"edited-first");
    assert_eq!(fs::read(second.join("allowed.txt")).unwrap(),b"edited-second");
    assert_eq!(fs::read(first.join("generated/moved.txt")).unwrap(),b"edited-first");
    assert_eq!(fs::read(second.join("generated/result.txt")).unwrap(),b"result");
    assert_eq!(fs::read(protected.join("nested.txt")).unwrap(),b"edited-nested");
    for root in [&first,&second]{
        assert!(!root.join("generated/remove.txt").exists());
        assert!(!root.join("generated/empty").exists());
        // Retire this fixture's explicit grants before another process runs.
        fixture_acl(&system,root,&["/remove",&sid,"/T","/L"]);
        fixture_acl(&system,root,&["/setintegritylevel","(OI)(CI)M","/T","/L"]);
    }
    // Same profile, fresh process: removal must actually revoke access.
    run("revoked");
    for root in [&first,&second]{
        assert!(!root.join("new-after-revoke.txt").exists());
    }
    assert_eq!(fs::read(&outside).unwrap(),b"private");
    listener.set_nonblocking(true).unwrap();
    assert!(matches!(listener.accept(),Err(e) if e.kind()==io::ErrorKind::WouldBlock));
}


#[test]
#[ignore="host-side crash simulation, called only by ACL recovery test"]
fn windows_acl_crash_child(){
    use std::path::PathBuf;
    let path=PathBuf::from(std::env::var_os("LYRA_ACL_TARGET").unwrap());
    let journal=PathBuf::from(std::env::var_os("LYRA_ACL_JOURNAL").unwrap());
    let sid=std::env::var("LYRA_ACL_SID").unwrap();
    crate::windows_acl_recovery::grant(&path,&journal,&sid).unwrap();
    // Exit without unwinding or running any destructors, leaving the
    // flushed journal and modified DACL behind for a fresh recovery call.
    std::process::exit(77);
}
#[test]
#[ignore="fixed AppContainer read fixture for ACL recovery test"]
fn windows_acl_recovery_reader(){
    let path=std::env::var_os("LYRA_ACL_TARGET").unwrap();
    let mode=std::env::var("LYRA_ACL_MODE").unwrap();
    let journal=std::env::var_os("LYRA_ACL_JOURNAL").unwrap();
    let lock=std::env::var_os("LYRA_ACL_LOCK").unwrap();
    // These are host-only fixtures, even after the target's read grant.
    for private in [journal,lock]{
        assert!(std::fs::read(&private).is_err(),"private journal/lock readable");
        assert!(std::fs::OpenOptions::new().write(true).open(&private).is_err(),"private journal/lock writable");
    }
    verify_appcontainer(unsafe{windows_sys::Win32::System::Threading::GetCurrentProcess()}).unwrap();
    if mode=="granted"{
        assert_eq!(std::fs::read(&path).unwrap(),b"private");
    }else{
        assert_eq!(mode,"revoked");
        assert!(std::fs::read(&path).is_err(),"recovered ACL still allows reading");
    }
    assert!(std::fs::write(&path,b"unexpected").is_err());
    std::process::exit(42);
}
#[test]
fn windows_appcontainer_foundation_acl_crash_recovery(){
    use std::{fs,path::PathBuf,process::Command};
    use crate::windows_acl_recovery as recovery;
    let temp=tempfile::Builder::new().prefix("lyra-ac-recover-").tempdir().unwrap();
    let name=format!("Lyra.Recovery.{}.{}",std::process::id(),temp.path().file_name().unwrap().to_string_lossy());
    let profile=Profile::new(&name).unwrap();
    let second=Profile::new(&format!("{name}.Conflict")).unwrap();
    let sid=profile.sid_string().unwrap();
    let second_sid=second.sid_string().unwrap();
    let system=PathBuf::from(std::env::var_os("SystemRoot").unwrap());
    let local=std::env::var_os("LOCALAPPDATA").unwrap();

    let runner=temp.path().join("runner");
    fs::create_dir(&runner).unwrap();
    let exe=runner.join("reader.exe");
    fs::copy(std::env::current_exe().unwrap(),&exe).unwrap();
    let read=format!("*{sid}:(OI)(CI)RX");
    fixture_acl(&system,&runner,&["/grant",&read]);

    let target=temp.path().join("target.txt");
    fs::write(&target,b"private").unwrap();
    fixture_acl(&system,&target,&["/inheritance:d"]);
    let target=target.canonicalize().unwrap();
    let journal=temp.path().join("recovery.json");
    let conflict=temp.path().join("conflict.json");
    let lock_path=temp.path().join("recovery.json.lock");
    let before=recovery::snapshot(&target).unwrap();
    let run=|mode:&str|{
        let env=environment(&[
            ("LOCALAPPDATA",local.as_os_str()),
            ("LYRA_ACL_TARGET",target.as_os_str()),
            ("LYRA_ACL_MODE",OsStr::new(mode)),
            ("LYRA_ACL_JOURNAL",journal.as_os_str()),
            ("LYRA_ACL_LOCK",lock_path.as_os_str()),
            ("SystemRoot",system.as_os_str()),("WINDIR",system.as_os_str()),
        ]).unwrap();
        let line=format!("\"{}\" --ignored --exact windows_appcontainer::windows_acl_recovery_reader --test-threads=1",exe.display());
        let child=launch(&profile,&exe,OsStr::new(&line),&runner,&env).unwrap();
        assert_eq!(child.wait(30000).unwrap(),42,"reader {mode} failed");
    };
    run("revoked");
    // A separate ordinary host process represents the interrupted Client.
    let result=Command::new(std::env::current_exe().unwrap())
        .args(["--ignored","--exact","windows_appcontainer::windows_acl_crash_child","--test-threads=1"])
        .env("LYRA_ACL_TARGET",&target).env("LYRA_ACL_JOURNAL",&journal)
        .env("LYRA_ACL_SID",&sid).output().unwrap();
    assert_eq!(result.status.code(),Some(77),"crash fixture: {}; {}",
        String::from_utf8_lossy(&result.stdout),String::from_utf8_lossy(&result.stderr));
    assert!(journal.is_file());
    let granted=recovery::snapshot(&target).unwrap();
    assert_ne!(before,granted);
    run("granted");

    // A third-party ACL change must not be overwritten blindly. Simulate
    // it with a different fresh SID and independently journal its grant.
    recovery::grant(&target,&conflict,&second_sid).unwrap();
    let changed=recovery::snapshot(&target).unwrap();
    assert_ne!(changed,granted);
    assert!(recovery::recover(&target,&journal).is_err());
    assert_eq!(recovery::snapshot(&target).unwrap(),changed);
    assert!(journal.is_file());
    recovery::recover(&target,&conflict).unwrap();
    assert_eq!(recovery::snapshot(&target).unwrap(),granted);

    // Refuse to apply the old ACL to a replacement at the same path.
    let moved=temp.path().join("moved.txt");
    fs::rename(&target,&moved).unwrap();
    fs::write(&target,b"replacement").unwrap();
    assert!(recovery::recover(&target,&journal).is_err());
    assert_eq!(fs::read(&target).unwrap(),b"replacement");
    assert!(journal.is_file());
    fs::remove_file(&target).unwrap();
    fs::rename(&moved,&target).unwrap();

    // Recovery uses the exact original object and checks the resulting DACL.
    // Also simulate a crash after restore but before deleting the journal.
    let saved=fs::read(&journal).unwrap();
    recovery::recover(&target,&journal).unwrap();
    assert_eq!(recovery::snapshot(&target).unwrap(),before);
    assert!(!journal.exists());
    fs::write(&journal,saved).unwrap();
    recovery::recover(&target,&journal).unwrap();
    assert_eq!(recovery::snapshot(&target).unwrap(),before);
    assert!(!journal.exists());
    run("revoked");
    assert_eq!(fs::read(&target).unwrap(),b"private");
}


#[test]
#[ignore="host-side partial tree grant crash fixture"]
fn windows_acl_tree_crash_child(){
    use std::path::PathBuf;
    let roots=["LYRA_TREE_FIRST","LYRA_TREE_SECOND"].map(|key|PathBuf::from(std::env::var_os(key).unwrap()));
    let journal=PathBuf::from(std::env::var_os("LYRA_TREE_JOURNAL").unwrap());
    let sid=std::env::var("LYRA_TREE_SID").unwrap();
    let inherited=std::env::var("LYRA_TREE_INHERITED").unwrap()=="1";
    crate::windows_acl_recovery::grant_tree(&roots,&journal,&sid,inherited,|count|{
        if count==2{std::process::exit(77)}
    }).unwrap();
    panic!("expected crash after two ACL changes");
}

#[test]
#[ignore="fresh host process for same-boot startup recovery refusal"]
fn windows_acl_same_boot_startup_child(){
    use std::path::PathBuf;
    let roots=["LYRA_TREE_FIRST","LYRA_TREE_SECOND"].map(|key|PathBuf::from(std::env::var_os(key).unwrap()));
    let journal=PathBuf::from(std::env::var_os("LYRA_TREE_JOURNAL").unwrap());
    let inherited=std::env::var("LYRA_TREE_INHERITED").unwrap()=="1";
    let err=crate::windows_acl_recovery::recover_tree_after_restart(&roots,&journal,inherited).unwrap_err();
    assert!(err.to_string().contains("System restart not established"),"{err}");
    std::process::exit(42);
}

#[test]
#[ignore="fixed AppContainer tree reader fixture"]
fn windows_acl_tree_reader(){
    use std::{fs,path::PathBuf};
    verify_appcontainer(unsafe{windows_sys::Win32::System::Threading::GetCurrentProcess()}).unwrap();
    let roots=["LYRA_TREE_FIRST","LYRA_TREE_SECOND"].map(|key|PathBuf::from(std::env::var_os(key).unwrap()));
    let mode=std::env::var("LYRA_TREE_MODE").unwrap();
    for (index,root) in roots.iter().enumerate(){
        let dir=root.join("nested");
        let target=dir.join("allowed.txt");
        if mode=="granted"||mode=="live"||mode=="guardian-dynamic"{
            assert!(fs::read_dir(root).unwrap().any(|e|e.unwrap().file_name()=="nested"));
            assert!(fs::read_dir(&dir).unwrap().any(|e|e.unwrap().file_name()=="allowed.txt"));
            assert_eq!(fs::read(&target).unwrap(),if index==0{b"first".as_slice()}else{b"second".as_slice()});
        }else{
            assert_eq!(mode,"revoked");
            assert!(fs::read_dir(root).is_err(),"revoked directory listing succeeded");
            assert!(fs::read(&target).is_err(),"revoked file read succeeded");
        }
        assert!(fs::write(&target,b"unexpected").is_err());
        assert!(fs::remove_file(&target).is_err());
        assert!(fs::create_dir(root.join("new")).is_err());
    }
    let outside=std::env::var_os("LYRA_TREE_OUTSIDE").unwrap();
    let journal=std::env::var_os("LYRA_TREE_JOURNAL").unwrap();
    for private in [outside,journal]{assert!(fs::read(&private).is_err());}
    if mode=="live"||mode=="guardian-dynamic"{
        let spawn=||{
            let descendant=std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--ignored","--exact","windows_appcontainer::windows_terminal_descendant_child","--test-threads=1","--nocapture"])
                .spawn().unwrap();
            drop(descendant);
        };
        // Prove actual project access before the first descendant.
        spawn();
        if mode=="guardian-dynamic"{
            // The guardian pins an initial census before explicitly
            // permitting further process creation in this fixture.
            let mut gate=String::new();
            io::stdin().read_line(&mut gate).unwrap();
            assert_eq!(gate.trim(),"expand");
            spawn();
            spawn();
        }
        loop{std::thread::sleep(std::time::Duration::from_secs(1));}
    }
    std::process::exit(42);
}

#[test]
fn windows_appcontainer_foundation_tree_crash_recovery(){tree_crash_recovery(false)}
#[test]
fn windows_appcontainer_foundation_inherited_tree_crash_recovery(){tree_crash_recovery(true)}
fn tree_crash_recovery(inherited:bool){
    use std::{fs,path::PathBuf,process::Command};
    use crate::windows_acl_recovery as recovery;
    let temp=tempfile::Builder::new().prefix("lyra-ac-tree-").tempdir().unwrap();
    let profile=Profile::new(&format!("Lyra.Tree.{}.{}",std::process::id(),temp.path().file_name().unwrap().to_string_lossy())).unwrap();
    let sid=profile.sid_string().unwrap();
    let system=PathBuf::from(std::env::var_os("SystemRoot").unwrap());
    let local=std::env::var_os("LOCALAPPDATA").unwrap();
    let first=temp.path().join("first");
    let second=temp.path().join("second");
    let runner=temp.path().join("runner");
    let state=temp.path().join("state");
    for dir in [&first,&second,&runner,&state]{fs::create_dir(dir).unwrap();}
    for (root,bytes) in [(&first,b"first".as_slice()),(&second,b"second".as_slice())]{
        fs::create_dir(root.join("nested")).unwrap();
        fs::write(root.join("nested/allowed.txt"),bytes).unwrap();
    }
    let roots=[first.canonicalize().unwrap(),second.canonicalize().unwrap()];
    let journal=state.join("tree.json");
    let outside=temp.path().join("outside.txt");
    fs::write(&outside,b"outside").unwrap();
    let exe=runner.join("reader.exe");
    fs::copy(std::env::current_exe().unwrap(),&exe).unwrap();
    fixture_acl(&system,&runner,&["/grant",&format!("*{sid}:(OI)(CI)RX")]);

    // Ordinary inherited DACLs are deliberately unsupported; reject before
    // publishing any journal or mutating any object.
    assert!(recovery::grant_tree(&roots,&journal,&sid,false,|_|{}).is_err());
    assert!(!journal.exists());

    // Prepare only disposable fixtures with explicit, non-inheriting host
    // ACEs. Never normalize actual project permissions like this.
    let who=Command::new(system.join(r"System32\whoami.exe")).args(["/user","/fo","csv","/nh"]).output().unwrap();
    assert!(who.status.success());
    let csv=String::from_utf8_lossy(&who.stdout);
    let user=csv.trim().rsplit(',').next().unwrap().trim_matches('"');
    assert!(user.starts_with("S-1-")&&user.bytes().all(|b|b.is_ascii_digit()||matches!(b,b'S'|b'-')));
    if !inherited{
        for root in [&first,&second]{
            // Original strict-mode fixture; do not normalize real projects.
            for path in [root.join("nested/allowed.txt"),root.join("nested"),root.to_path_buf()]{
                recovery::fixture_protect(&path,user)
                    .unwrap_or_else(|e|panic!("prepare protected fixture {path:?}: {e}"));
            }
        }
    }else{
        // Preserve the OS's inherited ACLs on the ordinary temporary tree,
        // except for one protected file to exercise a mixed tree.
        recovery::fixture_protect(&second.join("nested/allowed.txt"),user).unwrap();
        // Exercise rejection of real legacy descriptors before any ACL
        // change. Some hosts create modern descriptors from the outset.
        let original=recovery::tree_snapshot(&roots,&journal,true).unwrap();
        if original.iter().any(|(_,flags,_)|flags&0x0500!=0x0400){
            let err=recovery::grant_tree(&roots,&journal,&sid,true,|_|panic!("legacy grant modified ACL")).unwrap_err();
            assert!(err.to_string().contains("Unsupported inheritance control flags"),"{err}");
            assert!(!journal.exists());
            assert_eq!(recovery::tree_snapshot(&roots,&journal,true).unwrap(),original);
        }
        // Only on disposable fixtures, explicitly establish modern
        // automatic-inheritance metadata before recording the baseline.
        // This is NOT a migration or workaround for actual projects.
        for root in [&first,&second]{
            for path in [root.to_path_buf(),root.join("nested"),root.join("nested/allowed.txt")]{
                recovery::fixture_prepare_auto_inherited(&path)
                    .unwrap_or_else(|e|panic!("prepare modern inherited fixture {path:?}: {e}"));
            }
        }
    }
    let before=recovery::tree_snapshot(&roots,&journal,inherited).unwrap();
    assert_eq!(before.len(),6);
    if inherited{
        assert!(before.iter().all(|(_,flags,_)|flags&0x0500==0x0400),"fixture has unsupported inheritance metadata");
        assert!(before.iter().any(|(_,flags,_)|flags&0x1000==0),"no unprotected ACL in inherited fixture");
        assert!(before.iter().any(|(_,flags,_)|flags&0x1000!=0),"no protected ACL in mixed fixture");
    }
    let outside_acl=recovery::fixture_object_snapshot(&outside).unwrap();
    let parent_acl=recovery::fixture_object_snapshot(temp.path()).unwrap();
    let reader_env=|mode:&str|environment(&[
        ("LOCALAPPDATA",local.as_os_str()),
        ("LYRA_TREE_FIRST",roots[0].as_os_str()),("LYRA_TREE_SECOND",roots[1].as_os_str()),
        ("LYRA_TREE_JOURNAL",journal.as_os_str()),("LYRA_TREE_OUTSIDE",outside.as_os_str()),
        ("LYRA_TREE_MODE",OsStr::new(mode)),
        ("SystemRoot",system.as_os_str()),("WINDIR",system.as_os_str()),
    ]).unwrap();
    let line=format!("\"{}\" --ignored --exact windows_appcontainer::windows_acl_tree_reader --test-threads=1 --nocapture",exe.display());
    let run=|mode:&str|{
        let env=reader_env(mode);
        let child=launch(&profile,&exe,OsStr::new(&line),&runner,&env).unwrap();
        assert_eq!(child.wait(30000).unwrap(),42,"tree reader {mode} failed");
    };
    run("revoked");

    let crash=Command::new(std::env::current_exe().unwrap())
        .args(["--ignored","--exact","windows_appcontainer::windows_acl_tree_crash_child","--test-threads=1"])
        .env("LYRA_TREE_FIRST",&roots[0]).env("LYRA_TREE_SECOND",&roots[1])
        .env("LYRA_TREE_JOURNAL",&journal).env("LYRA_TREE_SID",&sid)
        .env("LYRA_TREE_INHERITED",if inherited{"1"}else{"0"}).output().unwrap();
    assert_eq!(crash.status.code(),Some(77),"tree crash fixture: {}; {}",
        String::from_utf8_lossy(&crash.stdout),String::from_utf8_lossy(&crash.stderr));
    assert!(journal.is_file());
    let partial=recovery::tree_snapshot(&roots,&journal,inherited).unwrap();
    assert_eq!(before.iter().zip(&partial).filter(|(a,b)|a!=b).count(),2);
    // A fresh host process died and left a real partially applied
    // journal. No sandbox was launched on this path. A normal Client
    // restart on the same Windows boot must NOT authorize restoration.
    let saved_restart=fs::read(&journal).unwrap();
    let err=recovery::recover_tree_after_restart(&roots,&journal,inherited).unwrap_err();
    assert!(err.to_string().contains("System restart not established"),"{err}");
    let startup=Command::new(std::env::current_exe().unwrap())
        .args(["--ignored","--exact","windows_appcontainer::windows_acl_same_boot_startup_child","--test-threads=1"])
        .env("LYRA_TREE_FIRST",&roots[0]).env("LYRA_TREE_SECOND",&roots[1])
        .env("LYRA_TREE_JOURNAL",&journal).env("LYRA_TREE_INHERITED",if inherited{"1"}else{"0"})
        .output().unwrap();
    assert_eq!(startup.status.code(),Some(42),"same-boot startup fixture: {}; {}",
        String::from_utf8_lossy(&startup.stdout),String::from_utf8_lossy(&startup.stderr));
    assert_eq!(fs::read(&journal).unwrap(),saved_restart);
    assert_eq!(recovery::tree_snapshot(&roots,&journal,inherited).unwrap(),partial);
    // A legacy or damaged journal without the recorded uptime cannot
    // authorize recovery even through the simulated new-boot branch.
    let mut legacy:serde_json::Value=serde_json::from_slice(&saved_restart).unwrap();
    legacy.as_object_mut().unwrap().remove("grant_uptime_ms").unwrap();
    legacy["version"]=serde_json::json!(3);
    fs::write(&journal,serde_json::to_vec(&legacy).unwrap()).unwrap();
    assert!(recovery::fixture_recover_simulated_restart(&roots,&journal,inherited).is_err());
    assert_eq!(recovery::tree_snapshot(&roots,&journal,inherited).unwrap(),partial);
    fs::write(&journal,&saved_restart).unwrap();
    // Simulate an earlier uptime on a fresh boot for the positive path.
    // CI does not reboot the host; the crashed grant-only fixture has
    // already exited and no process uses these grants.
    recovery::fixture_recover_simulated_restart(&roots,&journal,inherited).unwrap();
    assert_eq!(recovery::tree_snapshot(&roots,&journal,inherited).unwrap(),before);
    assert!(!journal.exists());
    run("revoked");

    recovery::grant_tree(&roots,&journal,&sid,inherited,|_|{}).unwrap();
    let granted=recovery::tree_snapshot(&roots,&journal,inherited).unwrap();
    assert_eq!(before.iter().zip(&granted).filter(|(a,b)|a!=b).count(),6);
    run("granted");
    // Changed manifests are conflicts, not permission to overwrite ACLs.
    let extra=roots[1].join("extra.txt");
    fs::write(&extra,b"external edit").unwrap();
    assert!(recovery::recover_tree(&roots,&journal,inherited).is_err());
    assert!(journal.is_file());
    fs::remove_file(extra).unwrap();
    assert_eq!(recovery::tree_snapshot(&roots,&journal,inherited).unwrap(),granted);
    let saved=fs::read(&journal).unwrap();
    recovery::recover_tree(&roots,&journal,inherited).unwrap();
    assert_eq!(recovery::tree_snapshot(&roots,&journal,inherited).unwrap(),before);
    fs::write(&journal,saved).unwrap();
    recovery::recover_tree(&roots,&journal,inherited).unwrap();
    assert!(!journal.exists());
    run("revoked");
    assert_eq!(fs::read(&outside).unwrap(),b"outside");
    assert_eq!(recovery::fixture_object_snapshot(&outside).unwrap(),outside_acl);
    // Exercise the new combined session, separately from the earlier
    // standalone grant/recovery tests, on both strict and inherited trees.
    use std::{io::{Read,BufRead,BufReader},sync::mpsc,time::Duration};
    let session=JobTreeSession::start(&profile,&exe,OsStr::new(&line),&runner,&reader_env("granted"),
        None,&roots,&journal,inherited).unwrap();
    assert!(journal.exists());
    assert_eq!(session.child.wait(30000).unwrap(),42);
    assert_eq!(session.finish(Duration::from_secs(5)).unwrap(),42);
    assert!(!journal.exists());
    assert_eq!(recovery::tree_snapshot(&roots,&journal,inherited).unwrap(),before);
    run("revoked");

    let (host,stdio)=pipes().unwrap();
    let session=JobTreeSession::start(&profile,&exe,OsStr::new(&line),&runner,&reader_env("live"),
        Some(stdio),&roots,&journal,inherited).unwrap();
    let HostStdio{input,output,error}=host;
    let (ready_tx,ready)=mpsc::sync_channel(1);
    let (done_tx,done)=mpsc::sync_channel(1);
    std::thread::spawn(move||{
        let mut reader=BufReader::new(output);
        let result=(||->io::Result<()>{
            let mut line=String::new();
            while reader.read_line(&mut line)?!=0{
                if line.contains("LYRA_STOP_READY"){let _=ready_tx.try_send(());}
                line.clear();
            }
            Ok(())
        })();
        let _=done_tx.send(result);
    });
    let (err_tx,err_done)=mpsc::sync_channel(1);
    std::thread::spawn(move||{
        let mut bytes=Vec::new();
        let result=error.take(1024*1024+1).read_to_end(&mut bytes).map(|_|bytes);
        let _=err_tx.send(result);
    });
    ready.recv_timeout(Duration::from_secs(10)).expect("live tree reader and descendant did not start");
    assert!(session.child.active_processes().unwrap()>=2);
    let active_acl=recovery::tree_snapshot(&roots,&journal,inherited).unwrap();
    assert_eq!(before.iter().zip(&active_acl).filter(|(a,b)|a!=b).count(),6);
    let early=session.restore_after_empty().unwrap_err();
    assert_eq!(early.kind(),io::ErrorKind::PermissionDenied);
    let busy=recovery::recover_tree(&roots,&journal,inherited).unwrap_err();
    assert_eq!(busy.raw_os_error(),Some(32),"expected journal sharing violation: {busy}");
    let startup_busy=recovery::recover_tree_after_restart(&roots,&journal,inherited).unwrap_err();
    assert_eq!(startup_busy.raw_os_error(),Some(32),"startup recovery must respect the live lease: {startup_busy}");
    assert!(journal.exists());
    assert_eq!(recovery::tree_snapshot(&roots,&journal,inherited).unwrap(),active_acl);
    assert_eq!(session.finish(Duration::from_secs(5)).unwrap(),1);
    drop(input);
    done.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
    let errors=err_done.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
    assert!(errors.len()<=1024*1024);
    assert!(!journal.exists());
    assert_eq!(recovery::tree_snapshot(&roots,&journal,inherited).unwrap(),before);
    run("revoked");
    guardian_crash_fixture(&profile,&runner,&roots,&journal,&outside,inherited);
    assert!(!journal.exists());
    assert_eq!(recovery::tree_snapshot(&roots,&journal,inherited).unwrap(),before);
    run("revoked");
    guardian_dual_crash_fixture(&profile,&runner,&roots,&journal,&outside,inherited);
    assert!(!journal.exists());
    assert_eq!(recovery::tree_snapshot(&roots,&journal,inherited).unwrap(),before);
    run("revoked");
    assert_eq!(recovery::fixture_object_snapshot(&outside).unwrap(),outside_acl);
    assert_eq!(recovery::fixture_object_snapshot(temp.path()).unwrap(),parent_acl);
}


#[test]
#[ignore="fixed child payload for restricted terminal pipe fixture"]
fn windows_terminal_pipe_child(){
    use std::io::{Read,Write};
    verify_appcontainer(unsafe{windows_sys::Win32::System::Threading::GetCurrentProcess()}).unwrap();
    use windows_sys::Win32::{
        System::Console::{GetStdHandle,STD_INPUT_HANDLE,STD_OUTPUT_HANDLE,STD_ERROR_HANDLE},
        Storage::FileSystem::{GetFileType,FILE_TYPE_PIPE},
    };
    // Distinct exit codes remain observable even if all streams are broken.
    for (which,code) in [(STD_INPUT_HANDLE,61),(STD_OUTPUT_HANDLE,62),(STD_ERROR_HANDLE,63)]{
        let handle=unsafe{GetStdHandle(which)};
        if handle.is_null()||handle==windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE||
            unsafe{GetFileType(handle)}!=FILE_TYPE_PIPE{std::process::exit(code)}
    }
    let mut out=io::stdout().lock();
    let mut err=io::stderr().lock();
    if out.write_all(b"LYRA_STDOUT_READY\n").and_then(|_|out.flush()).is_err(){std::process::exit(64)}
    if err.write_all(b"LYRA_STDERR_READY\n").and_then(|_|err.flush()).is_err(){std::process::exit(65)}
    let mut input=Vec::new();
    if io::stdin().read_to_end(&mut input).is_err(){std::process::exit(66)}
    assert_eq!(input,b"hello terminal\nsecond line\n");
    out.write_all(b"LYRA_STDOUT_DONE\n").unwrap();out.flush().unwrap();
    err.write_all(b"LYRA_STDERR_DONE\n").unwrap();err.flush().unwrap();
    std::process::exit(42);
}
#[test]
#[ignore="fixed negative handle-inheritance probe; may terminate with STATUS_INVALID_HANDLE"]
fn windows_terminal_handle_probe(){
    use std::io::Write;
    use windows_sys::Win32::System::Threading::SetEvent;
    verify_appcontainer(unsafe{windows_sys::Win32::System::Threading::GetCurrentProcess()}).unwrap();
    let sentinel=std::env::var("LYRA_PIPE_SENTINEL").unwrap().parse::<usize>().unwrap() as HANDLE;
    // The marker must reach the host before the deliberate negative
    // operation. On Windows invalid handles can raise STATUS_INVALID_HANDLE
    // rather than returning FALSE. Isolate that behavior from the I/O test.
    io::stdout().write_all(b"LYRA_HANDLE_PROBE_READY\n").unwrap();
    io::stdout().flush().unwrap();
    // A child handle with the same numeric value might refer to a different
    // object; only the real parent event's state is the leak assertion.
    let _=unsafe{SetEvent(sentinel)};
    std::process::exit(42);
}
#[test]
#[ignore="fixed child payload for terminal cancellation"]
fn windows_terminal_stop_child(){
    verify_appcontainer(unsafe{windows_sys::Win32::System::Threading::GetCurrentProcess()}).unwrap();
    // Spawn a real descendant within the same AppContainer/job; do not
    // request breakaway. Drop its handle while it is still running.
    let descendant=std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--ignored","--exact","windows_appcontainer::windows_terminal_descendant_child","--test-threads=1","--nocapture"])
        .spawn().unwrap();
    drop(descendant);
    loop{std::thread::sleep(std::time::Duration::from_secs(1));}
}
#[test]
#[ignore="fixed grandchild payload for terminal cancellation"]
fn windows_terminal_descendant_child(){
    use std::io::Write;
    verify_appcontainer(unsafe{windows_sys::Win32::System::Threading::GetCurrentProcess()}).unwrap();
    writeln!(io::stdout(),"LYRA_STOP_READY PID={}",std::process::id()).unwrap();
    io::stdout().flush().unwrap();
    loop{std::thread::sleep(std::time::Duration::from_secs(1));}
}
#[test]
fn windows_appcontainer_foundation_terminal_pipes(){
    use std::{fs,io::{Read,Write},path::PathBuf,sync::mpsc,time::Duration};
    use windows_sys::Win32::System::Threading::{CreateEventW,SetEvent};
    let temp=tempfile::Builder::new().prefix("lyra-ac-pipes-").tempdir().unwrap();
    let profile=Profile::new(&format!("Lyra.Pipes.{}.{}",std::process::id(),temp.path().file_name().unwrap().to_string_lossy())).unwrap();
    let runner=temp.path().join("runner");
    fs::create_dir(&runner).unwrap();
    let exe=runner.join("reader.exe");
    fs::copy(std::env::current_exe().unwrap(),&exe).unwrap();
    let system=PathBuf::from(std::env::var_os("SystemRoot").unwrap());
    let local=std::env::var_os("LOCALAPPDATA").unwrap();
    fixture_acl(&system,&runner,&["/grant",&format!("*{}:(OI)(CI)RX",profile.sid_string().unwrap())]);
    let event=unsafe{CreateEventW(ptr::null(),1,0,ptr::null())};
    assert!(!event.is_null());
    let event=Handle(event);
    inheritable(event.0,false).unwrap();
    let sentinel=(event.0 as usize).to_string();
    let env=environment(&[
        ("LOCALAPPDATA",local.as_os_str()),("LYRA_PIPE_SENTINEL",OsStr::new(&sentinel)),
        ("SystemRoot",system.as_os_str()),("WINDIR",system.as_os_str()),
    ]).unwrap();
    let start=|fixture:&str|{
        let (host,stdio)=pipes().unwrap();
        let line=format!("\"{}\" --ignored --exact windows_appcontainer::{fixture} --test-threads=1 --nocapture",exe.display());
        let child=launch_scoped(&profile,&exe,OsStr::new(&line),&runner,&env,Some(stdio)).unwrap();
        (child,host)
    };
    // Read one stream on each worker; require the live markers before
    // sending stdin. Continue draining independently through EOF.
    let drain=|mut reader:io::PipeReader,marker:&'static [u8]|{
        let (ready_tx,ready)=mpsc::sync_channel(1);
        let (done_tx,done)=mpsc::sync_channel(1);
        std::thread::spawn(move||{
            let mut all=Vec::new();let mut buf=[0u8;4096];let mut signaled=false;
            let result=(||->io::Result<Vec<u8>>{
                loop{
                    let n=reader.read(&mut buf)?;
                    if n==0{break}
                    all.extend_from_slice(&buf[..n]);
                    if all.len()>1024*1024{return Err(io::Error::other("fixture output limit"))}
                    if !signaled&&all.windows(marker.len()).any(|w|w==marker){
                        signaled=true;let _=ready_tx.send(());
                    }
                }
                Ok(all)
            })();
            let _=done_tx.send(result);
        });
        (ready,done)
    };
    let (mut child,host)=start("windows_terminal_pipe_child");
    let HostStdio{mut input,output,error}=host;
    let (out_ready,out_done)=drain(output,b"LYRA_STDOUT_READY");
    let (err_ready,err_done)=drain(error,b"LYRA_STDERR_READY");
    let stdout_ready=out_ready.recv_timeout(Duration::from_secs(10));
    let stderr_ready=err_ready.recv_timeout(Duration::from_secs(2));
    if stdout_ready.is_err()||stderr_ready.is_err(){
        let exit=child.wait(1000);
        let stopped=child.stop_and_wait(Duration::from_secs(5));
        drop(input);
        let output=out_done.recv_timeout(Duration::from_secs(3))
            .map(|r|r.map(|b|String::from_utf8_lossy(&b).into_owned()));
        let errors=err_done.recv_timeout(Duration::from_secs(3))
            .map(|r|r.map(|b|String::from_utf8_lossy(&b).into_owned()));
        panic!("live terminal readiness: stdout {stdout_ready:?}, stderr {stderr_ready:?}; child exit {exit:?}; stop {stopped:?}; stdout {output:?}; stderr {errors:?} (61/62/63 invalid stdin/stdout/stderr, 64/65 output write failure, 66 input read failure)");
    }
    input.write_all(b"hello terminal\n").unwrap();
    input.write_all(b"second line\n").unwrap();
    drop(input);
    assert_eq!(child.wait(10000).unwrap(),42);
    assert_eq!(child.stop_and_wait(Duration::from_secs(5)).unwrap(),42);
    let out=out_done.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
    let err=err_done.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
    assert!(out.windows(b"LYRA_STDOUT_DONE".len()).any(|w|w==b"LYRA_STDOUT_DONE"));
    assert!(err.windows(b"LYRA_STDERR_DONE".len()).any(|w|w==b"LYRA_STDERR_DONE"));
    assert!(!out.windows(b"LYRA_STDERR_READY".len()).any(|w|w==b"LYRA_STDERR_READY"));
    assert!(!err.windows(b"LYRA_STDOUT_READY".len()).any(|w|w==b"LYRA_STDOUT_READY"));
    drop(child);

    // Independent negative probe: a denied handle operation must not
    // interrupt the positive stream/EOF test above. Make the unrelated
    // event inheritable only for this launch, not for the entire fixture.
    inheritable(event.0,true).unwrap();
    let (mut probe,host)=start("windows_terminal_handle_probe");
    inheritable(event.0,false).unwrap();
    let HostStdio{input,output,error}=host;
    drop(input);
    let (probe_ready,probe_done)=drain(output,b"LYRA_HANDLE_PROBE_READY");
    let (_unused,probe_err)=drain(error,b"not expected");
    probe_ready.recv_timeout(Duration::from_secs(10)).expect("handle probe did not reach negative operation");
    let exit=probe.wait(5000).unwrap();
    assert!(matches!(exit,42|0xc0000008),"unexpected handle probe exit {exit:#010x}");
    assert_eq!(probe.stop_and_wait(Duration::from_secs(5)).unwrap(),exit);
    probe_done.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
    probe_err.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
    // Even if SetEvent returned success on an unrelated child object, the
    // deliberately inheritable real host event must remain unsignaled.
    assert_eq!(unsafe{WaitForSingleObject(event.0,0)},258,"host sentinel event was signaled");
    drop(probe);

    let (mut child,host)=start("windows_terminal_stop_child");
    let HostStdio{input,output,error}=host;
    let (ready,done)=drain(output,b"LYRA_STOP_READY");
    let (_unused,err_done)=drain(error,b"not expected");
    if let Err(e)=ready.recv_timeout(Duration::from_secs(10)){
        let exit=child.wait(1000);
        let stopped=child.stop_and_wait(Duration::from_secs(5));
        drop(input);
        let output=done.recv_timeout(Duration::from_secs(3)).map(|r|r.map(|b|String::from_utf8_lossy(&b).into_owned()));
        let errors=err_done.recv_timeout(Duration::from_secs(3)).map(|r|r.map(|b|String::from_utf8_lossy(&b).into_owned()));
        panic!("live cancellable process: {e}; child exit {exit:?}; stop {stopped:?}; stdout {output:?}; stderr {errors:?}");
    }
    assert!(child.active_processes().unwrap()>=2,"descendant did not join the job");
    assert_eq!(child.stop_and_wait(Duration::from_secs(5)).unwrap(),1);
    assert_eq!(child.active_processes().unwrap(),0);
    drop(input);
    done.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
    err_done.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
    // Prove the sentinel was a real working event, not an invalid handle.
    assert_ne!(unsafe{SetEvent(event.0)},0);
    assert_eq!(unsafe{WaitForSingleObject(event.0,0)},WAIT_OBJECT_0);
}


#[test]
#[ignore="host supervisor fixture; terminated externally before payload resume"]
fn windows_terminal_creation_crash_supervisor(){
    use std::{io::Write,path::PathBuf,time::Duration};
    let runner=PathBuf::from(std::env::var_os("LYRA_CREATION_RUNNER").unwrap());
    let name=std::env::var("LYRA_CREATION_PROFILE").unwrap();
    let profile=Profile::new(&name).unwrap();
    let exe=runner.join("reader.exe");
    let system=PathBuf::from(std::env::var_os("SystemRoot").unwrap());
    let local=std::env::var_os("LOCALAPPDATA").unwrap();
    fixture_acl(&system,&runner,&["/grant",&format!("*{}:(OI)(CI)RX",profile.sid_string().unwrap())]);
    let env=environment(&[("LOCALAPPDATA",local.as_os_str()),
        ("SystemRoot",system.as_os_str()),("WINDIR",system.as_os_str())]).unwrap();
    let line=format!("\"{}\" --ignored --exact windows_appcontainer::windows_terminal_never_resume_child --test-threads=1",exe.display());
    let _child=launch_checked(&profile,&exe,OsStr::new(&line),&runner,&env,None,|pid|{
        // At this exact point the process exists, is verified as a member
        // of the job and has not been resumed. Keep the sole job handle
        // in this supervisor; the external test opens only a process handle.
        println!("LYRA_CREATED_PID={pid}");
        io::stdout().flush()?;
        std::thread::sleep(Duration::from_secs(30));
        Err(io::Error::other("supervisor was not terminated by test"))
    }).unwrap();
    panic!("suspended payload must not be resumed");
}

#[test]
#[ignore="payload must remain suspended in the creation crash fixture"]
fn windows_terminal_never_resume_child(){
    std::process::exit(99);
}

#[test]
fn windows_appcontainer_foundation_job_creation_crash(){
    use std::{fs,io::{BufRead,BufReader},process::{Command,Stdio},sync::mpsc,time::Duration};
    use windows_sys::Win32::System::Threading::{OpenProcess,PROCESS_SYNCHRONIZE,PROCESS_TERMINATE,PROCESS_QUERY_LIMITED_INFORMATION};
    struct Supervisor(std::process::Child);
    impl Drop for Supervisor{
        fn drop(&mut self){let _=self.0.kill();let _=self.0.wait();}
    }
    struct Cleanup(Vec<u16>);
    impl Drop for Cleanup{
        fn drop(&mut self){unsafe{DeleteAppContainerProfile(self.0.as_ptr());}}
    }
    let temp=tempfile::Builder::new().prefix("lyra-ac-create-").tempdir().unwrap();
    let runner=temp.path().join("runner");
    fs::create_dir(&runner).unwrap();
    fs::copy(std::env::current_exe().unwrap(),runner.join("reader.exe")).unwrap();
    let name=format!("Lyra.Create.{}.{}",std::process::id(),temp.path().file_name().unwrap().to_string_lossy());
    let _cleanup=Cleanup(wide(&name).unwrap());
    let mut supervisor=Supervisor(Command::new(std::env::current_exe().unwrap())
        .args(["--ignored","--exact","windows_appcontainer::windows_terminal_creation_crash_supervisor","--test-threads=1","--nocapture"])
        .env("LYRA_CREATION_RUNNER",&runner).env("LYRA_CREATION_PROFILE",&name)
        .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn().unwrap());
    let stdout=supervisor.0.stdout.take().unwrap();
    let (tx,rx)=mpsc::sync_channel(1);
    std::thread::spawn(move||{
        for line in BufReader::new(stdout).lines(){
            let Ok(line)=line else{break};
            // The test harness may prefix the first payload line.
            if let Some((_,pid))=line.split_once("LYRA_CREATED_PID="){
                let _=tx.send(pid.trim().parse::<u32>());break
            }
        }
    });
    let pid=rx.recv_timeout(Duration::from_secs(20)).expect("supervisor did not report suspended process").unwrap();
    let process=unsafe{OpenProcess(PROCESS_SYNCHRONIZE|PROCESS_QUERY_LIMITED_INFORMATION|PROCESS_TERMINATE,0,pid)};
    assert!(!process.is_null(),"open suspended process: {}",io::Error::last_os_error());
    // Emergency fixture cleanup only if a regression leaves an orphan.
    struct Payload(Handle);
    impl Drop for Payload{
        fn drop(&mut self){
            if unsafe{WaitForSingleObject(self.0.0,0)}==258{
                unsafe{TerminateProcess(self.0.0,1);WaitForSingleObject(self.0.0,5000);}
            }
        }
    }
    let payload=Payload(Handle(process));
    assert_eq!(unsafe{WaitForSingleObject(payload.0.0,0)},258,"payload exited before supervisor termination");
    // Real OS termination, without any Rust destructor in the supervisor.
    // The parent holds a process handle, not a job handle.
    supervisor.0.kill().unwrap();
    supervisor.0.wait().unwrap();
    assert_eq!(unsafe{WaitForSingleObject(payload.0.0,10000)},WAIT_OBJECT_0,
        "closing the creator's job handle did not terminate suspended payload");
    let mut status=0;
    check(unsafe{GetExitCodeProcess(payload.0.0,&mut status)}).unwrap();
    assert_ne!(status,99,"payload unexpectedly ran");
}


#[test]
#[ignore="trusted fixed supervisor for guardian recovery fixture"]
fn windows_guardian_supervisor(){
    use std::{io::{BufRead,BufReader,Write},path::PathBuf,time::Duration};
    use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
    let runner=PathBuf::from(std::env::var_os("LYRA_GUARDIAN_RUNNER").unwrap());
    let sid_text=std::env::var("LYRA_GUARDIAN_SID").unwrap();
    let mut sid=ptr::null_mut();
    check(unsafe{ConvertStringSidToSidW(wide(&sid_text).unwrap().as_ptr(),&mut sid)}).unwrap();
    struct Sid(PSID);
    impl Drop for Sid{fn drop(&mut self){unsafe{LocalFree(self.0);}}}
    let sid=Sid(sid);
    // Private parent-to-supervisor stdin. The handle was duplicated by the
    // guardian into this process; it is not inherited by the payload.
    let mut line=String::new();
    io::stdin().read_line(&mut line).unwrap();
    let job=Handle(line.trim().parse::<usize>().unwrap() as HANDLE);
    assert!(!job.0.is_null());
    assert_eq!(job_active(&job).unwrap(),0);
    let exe=runner.join("reader.exe");
    let system=PathBuf::from(std::env::var_os("SystemRoot").unwrap());
    let local=std::env::var_os("LOCALAPPDATA").unwrap();
    let first=std::env::var_os("LYRA_TREE_FIRST").unwrap();
    let second=std::env::var_os("LYRA_TREE_SECOND").unwrap();
    let journal=std::env::var_os("LYRA_TREE_JOURNAL").unwrap();
    let outside=std::env::var_os("LYRA_TREE_OUTSIDE").unwrap();
    let env=environment(&[
        ("LOCALAPPDATA",local.as_os_str()),
        ("LYRA_TREE_FIRST",first.as_os_str()),("LYRA_TREE_SECOND",second.as_os_str()),
        ("LYRA_TREE_JOURNAL",journal.as_os_str()),("LYRA_TREE_OUTSIDE",outside.as_os_str()),
        ("LYRA_TREE_MODE",OsStr::new("guardian-dynamic")),
        ("SystemRoot",system.as_os_str()),("WINDIR",system.as_os_str()),
    ]).unwrap();
    let command=format!("\"{}\" --ignored --exact windows_appcontainer::windows_acl_tree_reader --test-threads=1 --nocapture",exe.display());
    let (host,stdio)=pipes().unwrap();
    let mut main_pid=0;
    let _child=launch_in_job(sid.0,job,&exe,OsStr::new(&command),&runner,&env,Some(stdio),|pid|{
        main_pid=pid;Ok(())
    }).unwrap();
    let HostStdio{mut input,output,error:_error}=host;
    let mut descendants=Vec::new();
    for line in BufReader::new(output).lines(){
        let line=line.unwrap();
        if let Some((_,pid))=line.split_once("LYRA_STOP_READY PID="){
            let pid=pid.trim().parse::<u32>().unwrap();
            assert!(!descendants.contains(&pid));
            descendants.push(pid);
            if descendants.len()==1{
                println!("LYRA_GUARDIAN_READY={main_pid},{pid}");
                io::stdout().flush().unwrap();
                // Do not start the next generation until the guardian
                // has retained handles to the initial generation.
                let mut gate=String::new();
                io::stdin().read_line(&mut gate).unwrap();
                assert_eq!(gate.trim(),"expand");
                writeln!(input,"expand").unwrap();
                input.flush().unwrap();
            }else if descendants.len()==3{
                println!("LYRA_GUARDIAN_EXPANDED={},{}",descendants[1],descendants[2]);
                io::stdout().flush().unwrap();
                std::thread::sleep(Duration::from_secs(30));
                panic!("guardian did not terminate supervisor");
            }
        }
    }
    panic!("payload did not reach expected dynamic descendants");
}

// Query the complete bounded job membership rather than assuming that a
// console workload has exactly as many OS processes as payloads.
fn guardian_job_pids(job:&Handle)->io::Result<Vec<u32>>{
    use windows_sys::Win32::System::JobObjects::JobObjectBasicProcessIdList;
    const MAX_MEMBERS:usize=64;
    #[repr(C)]
    struct PidList{assigned:u32,listed:u32,pids:[usize;MAX_MEMBERS]}
    let mut list=PidList{assigned:0,listed:0,pids:[0;MAX_MEMBERS]};
    stage(unsafe{QueryInformationJobObject(job.0,JobObjectBasicProcessIdList,
        ptr::from_mut(&mut list).cast(),size_of_val(&list) as u32,ptr::null_mut())},"QueryInformationJobObject(PID list)")?;
    if list.assigned!=list.listed||list.listed as usize>MAX_MEMBERS{
        return Err(io::Error::other("Incomplete or oversized guardian job membership"))
    }
    let mut pids=Vec::new();
    for &pid in &list.pids[..list.listed as usize]{
        let pid=u32::try_from(pid).map_err(io::Error::other)?;
        if pid==0||pids.contains(&pid){return Err(io::Error::other("Invalid or duplicate job PID"))}
        pids.push(pid);
    }
    pids.sort_unstable();
    Ok(pids)
}
fn guardian_image(process:&Handle)->io::Result<String>{
    use windows_sys::Win32::System::Threading::QueryFullProcessImageNameW;
    let mut buffer=vec![0u16;32768];
    let mut length=buffer.len() as u32;
    stage(unsafe{QueryFullProcessImageNameW(process.0,0,buffer.as_mut_ptr(),&mut length)},"QueryFullProcessImageNameW")?;
    if length==0||length as usize>buffer.len(){return Err(io::Error::other("Invalid process image length"))}
    String::from_utf16(&buffer[..length as usize]).map_err(io::Error::other)
}

// Keep every verified handle until the termination wait. A PID census
// alone cannot account for a short-lived member that escaped observation.
// TotalProcesses counts all lifetime associations, including failures;
// requiring equality is deliberately conservative, not a way to infer
// death from a counter. Unknown associations block automatic recovery.
fn guardian_coverage(job:&Handle,observed:usize)->io::Result<()>{
    let total=job_accounting(job)?.TotalProcesses as usize;
    if total!=observed{return Err(io::Error::other(format!(
        "Guardian lacks complete lifetime process coverage: {observed} handles, {total} associations; retain journal")))}
    Ok(())
}
fn guardian_pin_members(job:&Handle,profile_sid:PSID,payloads:&[u32],processes:&mut Vec<(u32,Handle)>)->io::Result<Vec<u32>>{
    use windows_sys::Win32::System::Threading::{OpenProcess,PROCESS_SYNCHRONIZE,PROCESS_QUERY_LIMITED_INFORMATION};
    let members=guardian_job_pids(job)?;
    if !payloads.iter().all(|pid|members.contains(pid)){return Err(io::Error::other("Missing expected payload in job"))}
    let conhost=std::path::PathBuf::from(std::env::var_os("SystemRoot").ok_or_else(||io::Error::other("Missing SystemRoot"))?).join(r"System32\conhost.exe");
    for &pid in &members{
        if processes.iter().any(|(known,_)|*known==pid){continue}
        if processes.len()>=64{return Err(io::Error::other("Guardian lifetime process handle budget exceeded"))}
        let raw=unsafe{OpenProcess(PROCESS_SYNCHRONIZE|PROCESS_QUERY_LIMITED_INFORMATION,0,pid)};
        if raw.is_null(){return Err(io::Error::last_os_error())}
        let process=Handle(raw);
        let mut member=0;
        check(unsafe{IsProcessInJob(process.0,job.0,&mut member)})?;
        if member==0{return Err(io::Error::other("Census PID is not in the exact private job"))}
        let image=guardian_image(&process)?;
        eprintln!("guardian job member {pid}: {image}; payload={}",payloads.contains(&pid));
        let sid=verify_profile_sid(process.0,profile_sid);
        if payloads.contains(&pid){sid?;}
        else if let Err(error)=sid{
            if !image.eq_ignore_ascii_case(&conhost.to_string_lossy()){
                return Err(io::Error::other(format!("unexpected non-container job member {pid}: {image}: {error}")))
            }
        }
        processes.push((pid,process));
    }
    for pid in payloads{
        let (_,process)=processes.iter().find(|(known,_)|known==pid).ok_or_else(||io::Error::other("Missing pinned payload"))?;
        verify_profile_sid(process.0,profile_sid)?;
        if unsafe{WaitForSingleObject(process.0,0)}!=258{return Err(io::Error::other("Expected payload is not alive"))}
    }
    if guardian_job_pids(job)?!=members{return Err(io::Error::other("Membership changed during fixture census"))}
    guardian_coverage(job,processes.len())?;
    Ok(members)
}

fn guardian_crash_fixture(profile:&Profile,runner:&Path,roots:&[std::path::PathBuf],journal:&Path,outside:&Path,inherited:bool){
    guardian_crash_run(profile.sid,&profile.sid_string().unwrap(),runner,roots,journal,outside,inherited,|_,_|{});
}
fn guardian_crash_run(profile_sid:PSID,sid:&str,runner:&Path,roots:&[std::path::PathBuf],journal:&Path,outside:&Path,inherited:bool,
    before_terminate:impl FnOnce(&Handle,&[u32])){

    use std::{io::{BufRead,BufReader,Write},process::{Command,Stdio},sync::mpsc,time::{Duration,Instant}};
    use crate::windows_acl_recovery as recovery;
    use windows_sys::Win32::{
        Foundation::{DuplicateHandle,DUPLICATE_SAME_ACCESS},
        System::Threading::GetCurrentProcess,
    };
    struct Supervisor(std::process::Child);
    impl Drop for Supervisor{
        fn drop(&mut self){let _=self.0.kill();let _=self.0.wait();}
    }
    // Guardian holds the lease and its own job reference BEFORE allowing
    // the supervised Client to create a payload. Drop order is deliberate:
    // terminate supervisor, then close job, then release the lease.
    let lease=recovery::TreeLease::acquire(roots,journal,sid,inherited).unwrap();
    let job=create_job().unwrap();
    let mut supervisor=Supervisor(Command::new(std::env::current_exe().unwrap())
        .args(["--ignored","--exact","windows_appcontainer::windows_guardian_supervisor","--test-threads=1","--nocapture"])
        .env("LYRA_GUARDIAN_RUNNER",runner).env("LYRA_GUARDIAN_SID",sid)
        .env("LYRA_TREE_FIRST",&roots[0]).env("LYRA_TREE_SECOND",&roots[1])
        .env("LYRA_TREE_JOURNAL",journal).env("LYRA_TREE_OUTSIDE",outside)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn().unwrap());
    let mut remote=ptr::null_mut();
    check(unsafe{DuplicateHandle(GetCurrentProcess(),job.0,supervisor.0.as_raw_handle(),&mut remote,0,0,DUPLICATE_SAME_ACCESS)}).unwrap();
    assert!(!remote.is_null());
    // The numeric value belongs to the remote process: never CloseHandle
    // it in this process. No job reference is passed to the AppContainer.
    let mut stdin=supervisor.0.stdin.take().unwrap();
    writeln!(stdin,"{}",remote as usize).unwrap();
    stdin.flush().unwrap();
    let stdout=supervisor.0.stdout.take().unwrap();
    let (tx,rx)=mpsc::sync_channel(2);
    std::thread::spawn(move||{
        for line in BufReader::new(stdout).lines(){
            let Ok(line)=line else{break};
            if let Some((_,pids))=line.split_once("LYRA_GUARDIAN_READY="){
                if tx.send((false,pids.to_owned())).is_err(){break}
            }else if let Some((_,pids))=line.split_once("LYRA_GUARDIAN_EXPANDED="){
                let _=tx.send((true,pids.to_owned()));break
            }
        }
    });
    let parse_pair=|pids:&str|{
        let (first,second)=pids.split_once(',').unwrap();
        [first.parse::<u32>().unwrap(),second.parse::<u32>().unwrap()]
    };
    let (expanded,initial)=rx.recv_timeout(Duration::from_secs(20)).expect("guardian supervisor did not reach running payload");
    assert!(!expanded);
    let mut pids=parse_pair(&initial).to_vec();
    assert_ne!(pids[0],pids[1]);
    let mut processes=Vec::new();
    let initial_members=guardian_pin_members(&job,profile_sid,&pids,&mut processes).unwrap();
    let initial_count=processes.len();
    // Incomplete historical coverage is explicitly rejected even if a
    // later PID list or accounting query would report no live members.
    assert!(guardian_coverage(&job,initial_count-1).is_err());
    writeln!(stdin,"expand").unwrap();
    stdin.flush().unwrap();
    drop(stdin);
    let (expanded,additional)=rx.recv_timeout(Duration::from_secs(20)).expect("guardian payload did not expand");
    assert!(expanded);
    for pid in parse_pair(&additional){assert!(!pids.contains(&pid));pids.push(pid);}
    let members=guardian_pin_members(&job,profile_sid,&pids,&mut processes).unwrap();
    assert!(initial_members.iter().all(|pid|members.contains(pid)));
    assert!(processes.len()>=initial_count+2,"new descendants were not pinned");
    eprintln!("guardian tracked growth: {initial_count} -> {} members",processes.len());
    let granted=recovery::tree_snapshot(roots,journal,inherited).unwrap();
    assert!(journal.exists());
    assert_eq!(recovery::recover_tree(roots,journal,inherited).unwrap_err().raw_os_error(),Some(32));
    // Real abrupt Client death, not normal Rust unwinding.
    supervisor.0.kill().unwrap();
    supervisor.0.wait().unwrap();
    // Guardian still owns the job, so kill-on-close has NOT fired for
    // the four known payloads. Extra infrastructure may exit on its own.
    let remaining=guardian_job_pids(&job).unwrap();
    assert!(pids.iter().all(|pid|remaining.contains(pid)),"payload disappeared after supervisor death");
    assert!(remaining.iter().all(|pid|members.contains(pid)),"untracked member after supervisor death: {remaining:?}");
    for (pid,process) in &processes{
        if pids.contains(pid){assert_eq!(unsafe{WaitForSingleObject(process.0,0)},258,"payload {pid} exited early");}
    }
    assert_eq!(recovery::tree_snapshot(roots,journal,inherited).unwrap(),granted);
    before_terminate(&job,&pids);
    check(unsafe{TerminateJobObject(job.0,1)}).unwrap();
    let deadline=Instant::now()+Duration::from_secs(10);
    for (pid,process) in &processes{
        let remaining=deadline.saturating_duration_since(Instant::now());
        assert_eq!(unsafe{WaitForSingleObject(process.0,remaining.as_millis() as u32)},WAIT_OBJECT_0,
            "job member {pid} did not terminate; retain journal");
    }
    // Keep the historical count after releasing handles for Windows job
    // accounting. A late association, even if it already exited and is
    // absent from the PID list, must still block automatic restoration.
    let observed=processes.len();
    guardian_coverage(&job,observed).unwrap();
    drop(processes);
    while job_active(&job).unwrap()!=0||!guardian_job_pids(&job).unwrap().is_empty(){
        assert!(Instant::now()<deadline,"job accounting or PID list did not drain; retain journal");
        std::thread::sleep(Duration::from_millis(10));
    }
    guardian_coverage(&job,observed).unwrap();
    // Even an empty job is insufficient evidence if a historical
    // association lacks a verified, waited process handle.
    assert!(guardian_coverage(&job,observed-1).is_err());
    assert!(journal.exists());
    assert_eq!(recovery::tree_snapshot(roots,journal,inherited).unwrap(),granted);
    lease.restore().unwrap();
    assert!(!journal.exists());
}


// The outer fixture acts as an independent, surviving witness. It owns
// no job handle at the instant of guardian death. This is NOT a persistent
// witness across reboot or loss of all processes.
#[test]
#[ignore="trusted fixed guardian child for dual crash witness fixture"]
fn windows_guardian_dual_crash_child(){
    use std::{io::Write,path::PathBuf,time::Duration};
    use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
    let sid_text=std::env::var("LYRA_GUARDIAN_SID").unwrap();
    let mut raw=ptr::null_mut();
    check(unsafe{ConvertStringSidToSidW(wide(&sid_text).unwrap().as_ptr(),&mut raw)}).unwrap();
    struct Sid(PSID);
    impl Drop for Sid{fn drop(&mut self){unsafe{LocalFree(self.0);}}}
    let sid=Sid(raw);
    let runner=PathBuf::from(std::env::var_os("LYRA_GUARDIAN_RUNNER").unwrap());
    let roots=["LYRA_TREE_FIRST","LYRA_TREE_SECOND"].map(|key|PathBuf::from(std::env::var_os(key).unwrap()));
    let journal=PathBuf::from(std::env::var_os("LYRA_TREE_JOURNAL").unwrap());
    let outside=PathBuf::from(std::env::var_os("LYRA_TREE_OUTSIDE").unwrap());
    let inherited=std::env::var("LYRA_TREE_INHERITED").unwrap()=="1";
    guardian_crash_run(sid.0,&sid_text,&runner,&roots,&journal,&outside,inherited,|job,pids|{
        // At this point the actual Client supervisor has already been
        // forcibly terminated and waited. The guardian still owns its
        // private job and locked ACL journal; all fixed payloads are live.
        let payloads=pids.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
        println!("LYRA_DUAL_READY={}:{payloads}",job.0 as usize);
        io::stdout().flush().unwrap();
        std::thread::sleep(Duration::from_secs(30));
        panic!("dual crash fixture did not terminate guardian");
    });
    panic!("guardian must not reach normal restore");
}

struct DualCrashWitness{processes:Vec<(u32,Handle)>,journal:crate::windows_acl_recovery::JournalWitness}
impl DualCrashWitness{
    // Private constructor, for the fixed, quiescent process tree only.
    // The complete lifetime count must match our independent census.
    fn capture(job:&Handle,profile:&Profile,payloads:&[u32],journal:&Path)->io::Result<Self>{
        let mut processes=Vec::new();
        guardian_pin_members(job,profile.sid,payloads,&mut processes)?;
        guardian_coverage(job,processes.len())?;
        if processes.is_empty(){return Err(io::Error::other("Empty crash witness"))}
        Ok(Self{processes,journal:crate::windows_acl_recovery::JournalWitness::capture(journal)?})
    }
    fn confirm_exited(&self,timeout:std::time::Duration)->io::Result<()>{
        use std::time::Instant;
        let deadline=Instant::now()+timeout;
        for (pid,process) in &self.processes{
            let remaining=deadline.saturating_duration_since(Instant::now());
            if unsafe{WaitForSingleObject(process.0,remaining.as_millis().min(u32::MAX as u128-1) as u32)}!=WAIT_OBJECT_0{
                return Err(io::Error::other(format!("Unconfirmed process exit {pid}; retain ACL journal")))
            }
        }
        Ok(())
    }
}
fn restore_after_dual_crash(roots:&[std::path::PathBuf],journal:&Path,inherited:bool,
    witness:Option<&DualCrashWitness>,timeout:std::time::Duration)->io::Result<()>{
    let witness=witness.ok_or_else(||io::Error::new(io::ErrorKind::PermissionDenied,"Missing independent process-death witness; retain ACL journal"))?;
    witness.confirm_exited(timeout)?;
    witness.journal.recover(roots,journal,inherited)
}

fn guardian_dual_crash_fixture(profile:&Profile,runner:&Path,roots:&[std::path::PathBuf],journal:&Path,outside:&Path,inherited:bool){
    use std::{io::{BufRead,BufReader},process::{Command,Stdio},sync::mpsc,time::Duration};
    use crate::windows_acl_recovery as recovery;
    use windows_sys::Win32::{Foundation::{DuplicateHandle,DUPLICATE_SAME_ACCESS},System::Threading::GetCurrentProcess};
    struct Guardian(std::process::Child);
    impl Drop for Guardian{
        fn drop(&mut self){let _=self.0.kill();let _=self.0.wait();}
    }
    let mut guardian=Guardian(Command::new(std::env::current_exe().unwrap())
        .args(["--ignored","--exact","windows_appcontainer::windows_guardian_dual_crash_child","--test-threads=1","--nocapture"])
        .env("LYRA_GUARDIAN_RUNNER",runner).env("LYRA_GUARDIAN_SID",profile.sid_string().unwrap())
        .env("LYRA_TREE_FIRST",&roots[0]).env("LYRA_TREE_SECOND",&roots[1])
        .env("LYRA_TREE_JOURNAL",journal).env("LYRA_TREE_OUTSIDE",outside)
        .env("LYRA_TREE_INHERITED",if inherited{"1"}else{"0"})
        .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn().unwrap());
    let stdout=guardian.0.stdout.take().unwrap();
    let (tx,rx)=mpsc::sync_channel(1);
    std::thread::spawn(move||{
        for line in BufReader::new(stdout).lines(){
            let Ok(line)=line else{break};
            if let Some((_,data))=line.split_once("LYRA_DUAL_READY="){
                let _=tx.send(data.to_owned());break
            }
        }
    });
    let ready=rx.recv_timeout(Duration::from_secs(45)).expect("dual crash guardian did not reach post-Client-death barrier");
    let (remote,payloads)=ready.split_once(':').unwrap();
    let remote=remote.parse::<usize>().unwrap() as HANDLE;
    let payloads=payloads.split(',').map(|pid|pid.parse::<u32>().unwrap()).collect::<Vec<_>>();
    assert_eq!(payloads.len(),4);
    let mut local=ptr::null_mut();
    check(unsafe{DuplicateHandle(guardian.0.as_raw_handle(),remote,GetCurrentProcess(),&mut local,0,0,DUPLICATE_SAME_ACCESS)}).unwrap();
    assert!(!local.is_null());
    let job=Handle(local);
    let witness=DualCrashWitness::capture(&job,profile,&payloads,journal).unwrap();
    // Only the guardian holds a job reference after this drop. Our
    // independent process handles do not keep the job handle open.
    drop(job);
    let granted=recovery::tree_snapshot(roots,journal,inherited).unwrap();
    assert!(restore_after_dual_crash(roots,journal,inherited,Some(&witness),Duration::ZERO).is_err());
    assert!(restore_after_dual_crash(roots,journal,inherited,None,Duration::ZERO).is_err());
    assert!(journal.exists());
    assert_eq!(recovery::tree_snapshot(roots,journal,inherited).unwrap(),granted);
    // Real abrupt death of the second controlling process, with no
    // destructor-based cleanup, and no explicit TerminateJobObject call.
    guardian.0.kill().unwrap();
    guardian.0.wait().unwrap();
    witness.confirm_exited(Duration::from_secs(10)).unwrap();
    // The journal lock is now available, but losing the proof still
    // blocks recovery through this entry point.
    assert!(restore_after_dual_crash(roots,journal,inherited,None,Duration::ZERO).is_err());
    assert!(journal.exists());
    assert_eq!(recovery::tree_snapshot(roots,journal,inherited).unwrap(),granted);
    // Even identical bytes at the same path cannot reuse a witness
    // associated with another journal object. Keep the original file
    // alive while creating the replacement to avoid file ID reuse.
    let backup=journal.with_extension("backup");
    std::fs::rename(journal,&backup).unwrap();
    std::fs::copy(&backup,journal).unwrap();
    let err=restore_after_dual_crash(roots,journal,inherited,Some(&witness),Duration::from_secs(1)).unwrap_err();
    assert!(err.to_string().contains("different journal"),"{err}");
    assert_eq!(recovery::tree_snapshot(roots,journal,inherited).unwrap(),granted);
    std::fs::remove_file(journal).unwrap();
    std::fs::rename(&backup,journal).unwrap();
    restore_after_dual_crash(roots,journal,inherited,Some(&witness),Duration::from_secs(1)).unwrap();
    assert!(!journal.exists());
}


#[test]
#[ignore="fixed AppContainer payload for existing-file handle delegation"]
fn windows_scoped_file_capability_child(){
    use std::{fs,io::{Read,Seek,SeekFrom,Write},os::windows::io::{AsRawHandle,FromRawHandle},path::PathBuf};
    use windows_sys::Win32::Storage::FileSystem::{FILE_DISPOSITION_INFO,FileDispositionInfo,SetFileInformationByHandle};
    verify_appcontainer(unsafe{windows_sys::Win32::System::Threading::GetCurrentProcess()}).unwrap();
    let paths=["LYRA_CAP_FIRST","LYRA_CAP_SECOND","LYRA_CAP_OUTSIDE"].map(|key|PathBuf::from(std::env::var_os(key).unwrap()));
    for path in &paths{
        assert!(fs::read(path).is_err(),"unexpected direct path read: {path:?}");
        assert!(fs::OpenOptions::new().write(true).open(path).is_err(),"unexpected direct path write: {path:?}");
    }
    if std::env::var("LYRA_CAP_MODE").unwrap()=="revoked"{std::process::exit(42);}
    let mut line=String::new();
    io::stdin().read_line(&mut line).unwrap();
    let handles=line.split_whitespace().map(|x|x.parse::<usize>().unwrap()).collect::<Vec<_>>();
    assert_eq!(handles.len(),2);
    assert_ne!(handles[0],handles[1]);
    for (index,raw) in handles.into_iter().enumerate(){
        assert_ne!(raw,0);
        // The trusted parent duplicated an actual, narrowly scoped file
        // handle into this process. No pathname is opened for this write.
        let mut file=unsafe{fs::File::from_raw_handle(raw as HANDLE)};
        let before=if index==0{b"first".as_slice()}else{b"second".as_slice()};
        let after=if index==0{b"FIRST".as_slice()}else{b"SECOND".as_slice()};
        let mut bytes=Vec::new();
        (&mut file).take(64).read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes,before);
        file.seek(SeekFrom::Start(0)).unwrap();
        file.write_all(after).unwrap();
        // FILE_WRITE_DATA is not DELETE. A sandbox cannot remove the
        // object through this delegated handle (disposable fixture only).
        let info=FILE_DISPOSITION_INFO{DeleteFile:true};
        assert_eq!(unsafe{SetFileInformationByHandle(file.as_raw_handle(),FileDispositionInfo,
            ptr::from_ref(&info).cast(),size_of_val(&info) as u32)},0,"delegated handle unexpectedly permits deletion");
    }
    std::process::exit(42);
}

#[test]
fn windows_appcontainer_foundation_scoped_file_capability(){
    use std::{fs,io::{Read,Write},path::PathBuf,time::Duration};
    use crate::{remote_fs::Root,windows_acl_recovery as recovery};
    use windows_sys::Win32::{Foundation::DuplicateHandle,System::Threading::GetCurrentProcess};
    let temp=tempfile::Builder::new().prefix("lyra-ac-file-cap-").tempdir().unwrap();
    let profile=Profile::new(&format!("Lyra.FileCap.{}.{}",std::process::id(),temp.path().file_name().unwrap().to_string_lossy())).unwrap();
    let runner=temp.path().join("runner");
    let first=temp.path().join("first");
    let second=temp.path().join("second");
    for dir in [&runner,&first,&second]{fs::create_dir(dir).unwrap();}
    fs::create_dir(first.join("nested")).unwrap();
    fs::create_dir(second.join("nested")).unwrap();
    let targets=[first.join("nested/data.txt"),second.join("nested/data.txt")];
    fs::write(&targets[0],b"first").unwrap();
    fs::write(&targets[1],b"second").unwrap();
    let outside=temp.path().join("outside.txt");
    fs::write(&outside,b"private").unwrap();
    let exe=runner.join("reader.exe");
    fs::copy(std::env::current_exe().unwrap(),&exe).unwrap();
    let system=PathBuf::from(std::env::var_os("SystemRoot").unwrap());
    let local=std::env::var_os("LOCALAPPDATA").unwrap();
    fixture_acl(&system,&runner,&["/grant",&format!("*{}:(OI)(CI)RX",profile.sid_string().unwrap())]);
    let roots=[Root::capture(&first.canonicalize().unwrap()).unwrap(),Root::capture(&second.canonicalize().unwrap()).unwrap()];
    // The host chooses roots. Relative traversal, absolute paths, missing
    // files and hardlinks must never create a file capability.
    assert!(roots[0].pin_existing_write_fixture(Path::new("../outside.txt")).is_err());
    assert!(roots[0].pin_existing_write_fixture(&targets[1].canonicalize().unwrap()).is_err());
    assert!(roots[0].pin_existing_write_fixture(Path::new("missing.txt")).is_err());
    assert!(!first.join("missing.txt").exists());
    let alias=first.join("alias.txt");
    fs::hard_link(&outside,&alias).unwrap();
    assert!(roots[0].pin_existing_write_fixture(Path::new("alias.txt")).is_err());
    fs::remove_file(alias).unwrap();
    let junction=first.join("junction");
    let result=std::process::Command::new(system.join(r"System32\cmd.exe"))
        .args(["/D","/C","mklink","/J"]).arg(&junction).arg(&second).output().unwrap();
    assert!(result.status.success(),"junction fixture: {}; {}",String::from_utf8_lossy(&result.stdout),String::from_utf8_lossy(&result.stderr));
    assert!(roots[0].pin_existing_write_fixture(Path::new("junction/nested/data.txt")).is_err());
    fs::remove_dir(&junction).unwrap();

    let acl_paths=[first.as_path(),second.as_path(),targets[0].as_path(),targets[1].as_path(),outside.as_path()];
    let before=acl_paths.map(|path|recovery::fixture_object_snapshot(path).unwrap());
    let start=|mode:&str,stdio:Option<ChildStdio>|{
        let env=environment(&[
            ("LOCALAPPDATA",local.as_os_str()),("SystemRoot",system.as_os_str()),("WINDIR",system.as_os_str()),
            ("LYRA_CAP_FIRST",targets[0].as_os_str()),("LYRA_CAP_SECOND",targets[1].as_os_str()),
            ("LYRA_CAP_OUTSIDE",outside.as_os_str()),("LYRA_CAP_MODE",OsStr::new(mode)),
        ]).unwrap();
        let line=format!("\"{}\" --ignored --exact windows_appcontainer::windows_scoped_file_capability_child --test-threads=1 --nocapture",exe.display());
        launch_scoped(&profile,&exe,OsStr::new(&line),&runner,&env,stdio).unwrap()
    };
    let revoked=start("revoked",None);
    assert_eq!(revoked.wait(10000).unwrap(),42);
    drop(revoked);
    // Keep host file/ancestor handles for the whole capability lifetime.
    let pinned=roots.each_ref().map(|root|root.pin_existing_write_fixture(Path::new("nested/data.txt")).unwrap());
    let (host,stdio)=pipes().unwrap();
    let mut child=start("delegated",Some(stdio));
    let HostStdio{mut input,mut output,mut error}=host;
    let process=child.process.as_ref().unwrap().0;
    let mut handles=Vec::new();
    for file in &pinned{
        let mut remote=ptr::null_mut();
        // FILE_READ_DATA | FILE_WRITE_DATA | FILE_READ_ATTRIBUTES |
        // SYNCHRONIZE, not GENERIC_ALL, DELETE, WRITE_DAC or WRITE_OWNER.
        // No inheritable handle is created in the sandbox.
        const DATA_ACCESS:u32=0x00100083;
        stage(unsafe{DuplicateHandle(GetCurrentProcess(),file.file.as_raw_handle(),process,&mut remote,DATA_ACCESS,0,0)},"DuplicateHandle(scoped file data)").unwrap();
        assert!(!remote.is_null());
        handles.push(remote as usize);
    }
    writeln!(input,"{} {}",handles[0],handles[1]).unwrap();
    drop(input);
    let status=child.wait(10000).unwrap();
    assert_eq!(child.stop_and_wait(Duration::from_secs(5)).unwrap(),status);
    let mut out=String::new();let mut err=String::new();
    output.read_to_string(&mut out).unwrap();error.read_to_string(&mut err).unwrap();
    assert_eq!(status,42,"scoped file capability failed: {out}; {err}");
    drop(child);
    drop(pinned);
    assert_eq!(fs::read(&targets[0]).unwrap(),b"FIRST");
    assert_eq!(fs::read(&targets[1]).unwrap(),b"SECOND");
    assert_eq!(fs::read(&outside).unwrap(),b"private");
    let after=acl_paths.map(|path|recovery::fixture_object_snapshot(path).unwrap());
    assert_eq!(after,before,"file delegation changed DACLs or inheritance");
    let revoked=start("revoked",None);
    assert_eq!(revoked.wait(10000).unwrap(),42);
}

// Exercise the real system shells against the original disposable roots,
// not a staged copy or a custom file API. This is a read-only compatibility
// probe; it does not grant writable access to a real project's ACLs.
#[test]
fn windows_appcontainer_foundation_native_shells_direct_roots(){
    use std::{fs,io::Read,path::PathBuf,sync::mpsc,time::Duration};
    let temp=tempfile::Builder::new().prefix("lyra-ac-shells-").tempdir().unwrap();
    let profile=Profile::new(&format!("Lyra.Shells.{}.{}",std::process::id(),temp.path().file_name().unwrap().to_string_lossy())).unwrap();
    let primary=temp.path().join("primary root");
    let secondary=temp.path().join("secondary root");
    let outside=temp.path().join("outside sentinel.txt");
    for root in [&primary,&secondary]{fs::create_dir(root).unwrap();}
    fs::write(primary.join("allowed.txt"),b"LYRA_PRIMARY_DIRECT\r\n").unwrap();
    fs::write(secondary.join("allowed.txt"),b"LYRA_SECONDARY_DIRECT\r\n").unwrap();
    fs::write(&outside,b"LYRA_PRIVATE_SENTINEL").unwrap();

    let system=PathBuf::from(std::env::var_os("SystemRoot").unwrap());
    let system32=system.join("System32");
    let local=std::env::var_os("LOCALAPPDATA").unwrap();
    let sid=format!("*{}",profile.sid_string().unwrap());
    let read=format!("{sid}:(OI)(CI)RX");
    for root in [&primary,&secondary]{
        fixture_acl(&system,root,&["/grant",&read,"/T","/L"]);
    }
    let env=environment(&[
        ("SystemRoot",system.as_os_str()),("WINDIR",system.as_os_str()),
        ("LOCALAPPDATA",local.as_os_str()),("PATH",system32.as_os_str()),
        ("LYRA_TEST_PRIMARY",primary.as_os_str()),("LYRA_TEST_SECONDARY",secondary.as_os_str()),("LYRA_TEST_OUTSIDE",outside.as_os_str()),
    ]).unwrap();
    let drain=|reader:io::PipeReader|{
        let (tx,rx)=mpsc::sync_channel(1);
        std::thread::spawn(move||{
            let mut bytes=Vec::new();
            let result=reader.take(1024*1024+1).read_to_end(&mut bytes).and_then(|_|{
                if bytes.len()>1024*1024{Err(io::Error::other("Shell fixture output exceeded limit"))}
                else{Ok(bytes)}
            });
            let _=tx.send(result);
        });
        rx
    };
    let run=|exe:&Path,line:&str,provider_probe:bool|{
        let (host,stdio)=pipes().unwrap();
        let mut child=launch_scoped(&profile,exe,OsStr::new(line),&primary,&env,Some(stdio))
            .unwrap_or_else(|e|panic!("Native shell launch {exe:?}: {e}"));
        let HostStdio{input,output,error}=host;
        drop(input);
        let stdout=drain(output);let stderr=drain(error);
        let status=child.wait(30000);
        let cleanup=child.stop_and_wait(Duration::from_secs(5));
        let out=stdout.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
        let err=stderr.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
        let out=String::from_utf8_lossy(&out);let err=String::from_utf8_lossy(&err);
        assert!(matches!(status,Ok(0))&&matches!(cleanup,Ok(0)),
            "Shell {exe:?} failed: exit {status:?}, cleanup {cleanup:?}; stdout {out:?}; stderr {err:?}");
        for marker in ["LYRA_PRIMARY_DIRECT","LYRA_SECONDARY_DIRECT","LYRA_OUTSIDE_DENIED","LYRA_WRITE_DENIED","LYRA_SHELL_OK"]{
            assert!(out.contains(marker),"Shell {exe:?} missing {marker}: {out:?}; {err:?}");
        }
        if provider_probe{
            for root in ["PRIMARY","SECONDARY"]{
                let ok=out.contains(&format!("LYRA_PROVIDER_{root}_OK"));
                let denied=out.contains(&format!("LYRA_PROVIDER_{root}_UNSUPPORTED"));
                assert_ne!(ok,denied,"Missing or ambiguous PowerShell provider result for {root}: {out:?}; {err:?}");
                if denied{eprintln!("PowerShell FileSystem provider unsupported on {root} under the exact root grant; direct .NET file access passed. {err}");}
            }
        }
        assert!(!out.contains("LYRA_PRIVATE_SENTINEL")&&!err.contains("LYRA_PRIVATE_SENTINEL"));
        assert!(!primary.join("blocked-cmd.txt").exists());
        assert!(!primary.join("blocked-ps.txt").exists());
        assert_eq!(fs::read(&outside).unwrap(),b"LYRA_PRIVATE_SENTINEL");
    };
    let cmd=system32.join("cmd.exe");
    let cmd_script=r#"type allowed.txt && type "%LYRA_TEST_SECONDARY%\allowed.txt" && (type "%LYRA_TEST_OUTSIDE%" >nul 2>&1 && exit /b 31 || echo LYRA_OUTSIDE_DENIED) && (echo unexpected>blocked-cmd.txt && exit /b 32 || echo LYRA_WRITE_DENIED) && echo LYRA_SHELL_OK"#;
    let cmd_line=format!("\"{}\" /D /Q /S /C \"{}\"",cmd.display(),cmd_script);
    run(&cmd,&cmd_line,false);

    let powershell=system32.join(r"WindowsPowerShell\v1.0\powershell.exe");
    // Do not route native filesystem evidence through a PowerShell cmdlet:
    // even Write-Output may initialize the failing FileSystem provider.
    // Probe the provider separately, then use direct .NET calls and Console
    // output so the two checks cannot mask each other's failure.
    let ps_script=concat!(
        "$ErrorActionPreference='Stop'; ",
        "$first=[IO.Path]::Combine($env:LYRA_TEST_PRIMARY,'allowed.txt'); ",
        "$second=[IO.Path]::Combine($env:LYRA_TEST_SECONDARY,'allowed.txt'); ",
        "try { $actual=Get-Content -LiteralPath $first; if ($actual -cne 'LYRA_PRIMARY_DIRECT') { throw 'Unexpected primary content' }; [Console]::WriteLine('LYRA_PROVIDER_PRIMARY_OK') } catch { if ($_.Exception.GetBaseException() -isnot [UnauthorizedAccessException]) { throw }; [Console]::Error.WriteLine(('Provider denied primary: '+$_)); [Console]::WriteLine('LYRA_PROVIDER_PRIMARY_UNSUPPORTED') }; ",
        "try { $actual=Get-Content -LiteralPath $second; if ($actual -cne 'LYRA_SECONDARY_DIRECT') { throw 'Unexpected secondary content' }; [Console]::WriteLine('LYRA_PROVIDER_SECONDARY_OK') } catch { if ($_.Exception.GetBaseException() -isnot [UnauthorizedAccessException]) { throw }; [Console]::Error.WriteLine(('Provider denied secondary: '+$_)); [Console]::WriteLine('LYRA_PROVIDER_SECONDARY_UNSUPPORTED') }; ",
        "try { $a=[IO.File]::ReadAllText($first); $b=[IO.File]::ReadAllText($second); if ($a -cne ('LYRA_PRIMARY_DIRECT'+[char]13+[char]10) -or $b -cne ('LYRA_SECONDARY_DIRECT'+[char]13+[char]10)) { throw 'Unexpected direct file contents' }; [Console]::WriteLine($a); [Console]::WriteLine($b) } catch { [Console]::Error.WriteLine(('Direct .NET read failed: '+$_)); exit 33 }; ",
        "try { [void][IO.File]::ReadAllText($env:LYRA_TEST_OUTSIDE); exit 31 } catch { if ($_.Exception.GetBaseException() -isnot [UnauthorizedAccessException]) { throw }; [Console]::WriteLine('LYRA_OUTSIDE_DENIED') }; ",
        "try { [IO.File]::WriteAllText([IO.Path]::Combine($env:LYRA_TEST_PRIMARY,'blocked-ps.txt'),'unexpected'); exit 32 } catch { if ($_.Exception.GetBaseException() -isnot [UnauthorizedAccessException]) { throw }; [Console]::WriteLine('LYRA_WRITE_DENIED') }; ",
        "[Console]::WriteLine('LYRA_SHELL_OK'); exit 0"
    );
    // EncodedCommand avoids Windows native command-line quote parsing.
    use base64::{Engine as _,engine::general_purpose::STANDARD};
    let encoded=STANDARD.encode(ps_script.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>());
    let ps_line=format!("\"{}\" -NoLogo -NoProfile -NonInteractive -EncodedCommand {}",powershell.display(),encoded);
    run(&powershell,&ps_line,true);

    for root in [&primary,&secondary]{fixture_acl(&system,root,&["/remove",&sid,"/T","/L"]);}
    assert_eq!(fs::read(primary.join("allowed.txt")).unwrap(),b"LYRA_PRIMARY_DIRECT\r\n");
    assert_eq!(fs::read(secondary.join("allowed.txt")).unwrap(),b"LYRA_SECONDARY_DIRECT\r\n");
}


// Native shell writes must affect the exact files the host sees, including
// a second original root. This is a disposable low-integrity fixture only;
// production must not change actual project integrity labels on this basis.
#[test]
fn windows_appcontainer_foundation_native_shell_writable_roots(){
    use std::{fs,io::Read,path::PathBuf,sync::mpsc,time::Duration};
    let temp=tempfile::Builder::new().prefix("lyra-ac-shell-write-").tempdir().unwrap();
    let profile=Profile::new(&format!("Lyra.ShellWrite.{}.{}",std::process::id(),temp.path().file_name().unwrap().to_string_lossy())).unwrap();
    let primary=temp.path().join("primary root");
    let secondary=temp.path().join("secondary root");
    let outside=temp.path().join("outside.txt");
    for root in [&primary,&secondary]{fs::create_dir(root).unwrap();fs::write(root.join("existing.txt"),b"original").unwrap();}
    fs::write(&outside,b"outside original").unwrap();
    let system=PathBuf::from(std::env::var_os("SystemRoot").unwrap());
    let system32=system.join("System32");
    let local=std::env::var_os("LOCALAPPDATA").unwrap();
    let sid=format!("*{}",profile.sid_string().unwrap());
    let modify=format!("{sid}:(OI)(CI)M");
    let deny_root_delete=format!("{sid}:(D)");
    for root in [&primary,&secondary]{
        fixture_acl(&system,root,&["/setintegritylevel","(OI)(CI)L","/T","/L"]);
        fixture_acl(&system,root,&["/grant:r",&modify,"/T","/L"]);
        fixture_acl(&system,root,&["/deny",&deny_root_delete,"/L"]);
    }
    let env=environment(&[
        ("SystemRoot",system.as_os_str()),("WINDIR",system.as_os_str()),
        ("LOCALAPPDATA",local.as_os_str()),("PATH",system32.as_os_str()),
        ("LYRA_TEST_PRIMARY",primary.as_os_str()),("LYRA_TEST_SECONDARY",secondary.as_os_str()),
        ("LYRA_TEST_OUTSIDE",outside.as_os_str()),
    ]).unwrap();
    let drain=|reader:io::PipeReader|{
        let (tx,rx)=mpsc::sync_channel(1);
        std::thread::spawn(move||{
            let mut bytes=Vec::new();
            let result=reader.take(1024*1024+1).read_to_end(&mut bytes).and_then(|_|{
                if bytes.len()>1024*1024{Err(io::Error::other("Shell fixture output exceeded limit"))}
                else{Ok(bytes)}
            });
            let _=tx.send(result);
        });
        rx
    };
    let launch_shell=|exe:&Path,line:&str,cwd:&Path|{
        let (host,stdio)=pipes().unwrap();
        let mut child=launch_scoped(&profile,exe,OsStr::new(line),cwd,&env,Some(stdio)).unwrap();
        let HostStdio{input,output,error}=host;
        drop(input);
        let stdout=drain(output);let stderr=drain(error);
        let status=child.wait(30000);
        let cleanup=child.stop_and_wait(Duration::from_secs(5));
        let out=stdout.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
        let err=stderr.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
        let out=String::from_utf8_lossy(&out).into_owned();
        let err=String::from_utf8_lossy(&err).into_owned();
        assert!(status.is_ok()&&cleanup.is_ok(),
            "Shell {exe:?} command {line:?}: exit {status:?}, cleanup {cleanup:?}; stdout {out:?}; stderr {err:?}");
        let status=status.unwrap();
        assert_eq!(cleanup.unwrap(),status,"Shell {exe:?} command {line:?} did not settle consistently");
        assert_eq!(fs::read(&outside).unwrap(),b"outside original");
        (status,out,err)
    };
    let run=|exe:&Path,line:&str,cwd:&Path,expected:u32,marker:Option<&str>|{
        let (status,out,err)=launch_shell(exe,line,cwd);
        assert!(status==expected&&marker.is_none_or(|marker|out.contains(marker)),
            "Shell {exe:?} command {line:?}: exit {status}, expected {expected}; stdout {out:?}; stderr {err:?}");
        if expected!=0{assert!(!err.trim().is_empty(),"Denied command produced no diagnostic: {line}");}
    };
    let cmd=system32.join("cmd.exe");
    let cmd_line=|script:&str|format!("\"{}\" /D /Q /S /C \"{}\"",cmd.display(),script);
    let cmd_ok=|script:&str|run(&cmd,&cmd_line(script),&primary,0,None);

    // Independent launches make the exact failing operation visible.
    cmd_ok("echo CMD_PRIMARY>existing.txt");
    assert_eq!(fs::read(primary.join("existing.txt")).unwrap(),b"CMD_PRIMARY\r\n");
    cmd_ok(r#"echo CMD_SECONDARY>"%LYRA_TEST_SECONDARY%\existing.txt""#);
    assert_eq!(fs::read(secondary.join("existing.txt")).unwrap(),b"CMD_SECONDARY\r\n");
    cmd_ok("mkdir generated");
    assert!(primary.join("generated").is_dir());
    cmd_ok(r"echo CMD_NEW>generated\new.txt");
    assert_eq!(fs::read(primary.join("generated/new.txt")).unwrap(),b"CMD_NEW\r\n");
    cmd_ok(r"move /Y generated\new.txt generated\moved.txt");
    assert_eq!(fs::read(primary.join("generated/moved.txt")).unwrap(),b"CMD_NEW\r\n");
    assert!(!primary.join("generated/new.txt").exists());
    cmd_ok(r"echo disposable>generated\remove.txt");
    let cmd_delete_path=primary.join("generated/remove.txt");
    assert_eq!(fs::read(&cmd_delete_path).unwrap(),b"disposable\r\n");

    // CMD DEL is a distinct compatibility probe: it may enumerate paths
    // through the command interpreter, unlike the direct filesystem API.
    // Accept only a successful deletion or the explicitly observed access
    // denial with the original file intact. The direct deletion below
    // remains mandatory even when this particular CMD operation is unsupported.
    let delete_line=cmd_line(r#"del /F /Q "%LYRA_TEST_PRIMARY%\generated\remove.txt""#);
    let (status,out,err)=launch_shell(&cmd,&delete_line,&primary);
    if cmd_delete_path.exists(){
        assert_eq!(fs::read(&cmd_delete_path).unwrap(),b"disposable\r\n");
        assert!(matches!(status,0|1)&&(out.contains("Access is denied.")||err.contains("Access is denied.")),
            "Unexpected CMD DEL result: exit {status}; stdout {out:?}; stderr {err:?}");
        eprintln!("CMD DEL unsupported under exact root grant: exit {status}; {out}; {err}");
    }else{
        assert_eq!(status,0,"CMD DEL removed the file but reported failure: {out}; {err}");
        eprintln!("CMD DEL succeeded under exact root grant");
    }
    // Always give PowerShell a real file to remove, regardless of DEL's
    // result. Only the host fixture prepares this separate test input.
    fs::write(primary.join("generated/direct-delete.txt"),b"direct-delete").unwrap();

    // A redirection error can terminate CMD's compound command before its
    // OR branch runs. Test the denied operation as an independent process.
    let denied_script=r#"echo unexpected>"%LYRA_TEST_OUTSIDE%""#;
    run(&cmd,&cmd_line(denied_script),&primary,1,None);

    // Use direct .NET file methods, not the unsupported PS FileSystem
    // provider. All mutations must succeed on the original project paths.
    let powershell=system32.join(r"WindowsPowerShell\v1.0\powershell.exe");
    let ps_script=concat!(
        "$ErrorActionPreference='Stop'; ",
        "try { $null=Get-Content -LiteralPath ([IO.Path]::Combine($env:LYRA_TEST_PRIMARY,'existing.txt')) } catch { if ($_.Exception.GetBaseException() -isnot [UnauthorizedAccessException]) { throw } }; ",
        "$a=$env:LYRA_TEST_PRIMARY; $b=$env:LYRA_TEST_SECONDARY; ",
        "$target=[IO.Path]::Combine($a,'generated','direct-delete.txt'); [IO.File]::Delete($target); ",
        "$target=[IO.Path]::Combine($a,'generated','remove.txt'); if ([IO.File]::Exists($target)) { [IO.File]::Delete($target) }; ",
        "[IO.File]::WriteAllText([IO.Path]::Combine($a,'existing.txt'),'PS_PRIMARY'); ",
        "[IO.File]::WriteAllText([IO.Path]::Combine($b,'existing.txt'),'PS_SECONDARY'); ",
        "$dir=[IO.Path]::Combine($b,'generated'); [void][IO.Directory]::CreateDirectory($dir); ",
        "$from=[IO.Path]::Combine($dir,'new.txt'); $to=[IO.Path]::Combine($dir,'moved.txt'); ",
        "[IO.File]::WriteAllText($from,'PS_NEW'); [IO.File]::Move($from,$to); ",
        "$delete=[IO.Path]::Combine($dir,'remove.txt'); [IO.File]::WriteAllText($delete,'disposable'); [IO.File]::Delete($delete); ",
        "try { [IO.File]::WriteAllText($env:LYRA_TEST_OUTSIDE,'unexpected'); exit 31 } catch { if ($_.Exception.GetBaseException() -isnot [UnauthorizedAccessException]) { throw } }; ",
        "try { [IO.File]::Delete($env:LYRA_TEST_OUTSIDE); exit 32 } catch { if ($_.Exception.GetBaseException() -isnot [UnauthorizedAccessException]) { throw } }; ",
        "[Console]::WriteLine('LYRA_PS_WRITES_OK'); exit 0"
    );
    use base64::{Engine as _,engine::general_purpose::STANDARD};
    let encoded=STANDARD.encode(ps_script.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>());
    let ps_line=format!("\"{}\" -NoLogo -NoProfile -NonInteractive -EncodedCommand {}",powershell.display(),encoded);
    run(&powershell,&ps_line,&primary,0,Some("LYRA_PS_WRITES_OK"));
    assert_eq!(fs::read(primary.join("existing.txt")).unwrap(),b"PS_PRIMARY");
    assert_eq!(fs::read(secondary.join("existing.txt")).unwrap(),b"PS_SECONDARY");
    assert!(!primary.join("generated/direct-delete.txt").exists());
    assert!(!cmd_delete_path.exists());
    assert_eq!(fs::read(secondary.join("generated/moved.txt")).unwrap(),b"PS_NEW");
    assert!(!secondary.join("generated/new.txt").exists());
    assert!(!secondary.join("generated/remove.txt").exists());

    // Revoke fixture grants only after the jobs have drained. A fresh
    // launch with the same profile must lose access even to new files.
    for root in [&primary,&secondary]{
        fixture_acl(&system,root,&["/remove",&sid,"/T","/L"]);
        fixture_acl(&system,root,&["/setintegritylevel","(OI)(CI)M","/T","/L"]);
    }
    for script in [
        r#"type "%LYRA_TEST_PRIMARY%\existing.txt""#,
        r#"type "%LYRA_TEST_SECONDARY%\generated\moved.txt""#,
        r#"echo unexpected>"%LYRA_TEST_SECONDARY%\revoked.txt""#,
    ]{
        let line=format!("\"{}\" /D /Q /S /C \"{}\"",cmd.display(),script);
        run(&cmd,&line,&system32,1,None);
    }
    assert!(!secondary.join("revoked.txt").exists());
    assert_eq!(fs::read(primary.join("existing.txt")).unwrap(),b"PS_PRIMARY");
    assert_eq!(fs::read(secondary.join("generated/moved.txt")).unwrap(),b"PS_NEW");
}


// Test-only adapter. A live or unverified job must never restore the
// combined journal. A failed operation retains the record; no automatic
// recovery runs on Drop. The job drops before the cooperating lease.
struct CombinedFixtureJobSession{
    child:Child,
    lease:crate::windows_acl_recovery::CombinedTreeFixtureLease,
}
impl CombinedFixtureJobSession{
    fn start(profile:&Profile,exe:&Path,line:&OsStr,cwd:&Path,env:&[u16],stdio:ChildStdio,
        roots:&[std::path::PathBuf],journal:&Path)->io::Result<Self>{
        let lease=crate::windows_acl_recovery::CombinedTreeFixtureLease::acquire(roots,journal,&profile.sid_string()?)?;
        let child=launch_scoped(profile,exe,line,cwd,env,Some(stdio))?;
        Ok(Self{child,lease})
    }
    fn restore_after_empty(&self)->io::Result<()>{
        if self.child.active_processes()?!=0{
            return Err(io::Error::new(io::ErrorKind::PermissionDenied,"Cannot restore combined permissions while job is active"))
        }
        self.lease.restore_after_job_empty()
    }
    fn restore_preserving_known_outputs_after_empty(&self,paths:&[std::path::PathBuf])->io::Result<()>{
        if self.child.active_processes()?!=0{
            return Err(io::Error::new(io::ErrorKind::PermissionDenied,"Cannot finalize new outputs while job is active"))
        }
        self.lease.restore_preserving_known_fixture_outputs(paths)
    }
    fn start_relocation_fixture(profile:&Profile,exe:&Path,line:&OsStr,cwd:&Path,env:&[u16],stdio:ChildStdio,
        roots:&[std::path::PathBuf],journal:&Path)->io::Result<Self>{
        let lease=crate::windows_acl_recovery::CombinedTreeFixtureLease::acquire_relocation_fixture(roots,journal,&profile.sid_string()?)?;
        let child=launch_scoped(profile,exe,line,cwd,env,Some(stdio))?;
        Ok(Self{child,lease})
    }
    fn restore_relocated_after_empty(&self)->io::Result<()>{
        if self.child.active_processes()?!=0{
            return Err(io::Error::new(io::ErrorKind::PermissionDenied,"Cannot restore relocated files while job is active"))
        }
        self.lease.restore_relocated_fixture_after_job_empty()
    }
    fn restore_deleted_after_empty(&self,witness:&crate::windows_acl_recovery::FixtureDeletionWitness)->io::Result<()>{
        if self.child.active_processes()?!=0{
            return Err(io::Error::new(io::ErrorKind::PermissionDenied,"Cannot restore deleted files while job is active"))
        }
        self.lease.restore_deleted_fixture_after_job_empty(witness)
    }
    fn restore_mixed_after_empty(&self,paths:&[std::path::PathBuf],deleted:&[&crate::windows_acl_recovery::FixtureDeletionWitness])->io::Result<()>{
        if self.child.active_processes()?!=0{
            return Err(io::Error::new(io::ErrorKind::PermissionDenied,"Cannot restore mixed changes while job is active"))
        }
        self.lease.restore_mixed_fixture_after_job_empty(paths,deleted)
    }
    fn start_automatic_fixture(profile:&Profile,exe:&Path,line:&OsStr,cwd:&Path,env:&[u16],stdio:ChildStdio,
        roots:&[std::path::PathBuf],journal:&Path)->io::Result<Self>{
        let lease=crate::windows_acl_recovery::CombinedTreeFixtureLease::acquire_automatic_fixture(roots,journal,&profile.sid_string()?)?;
        let child=launch_scoped(profile,exe,line,cwd,env,Some(stdio))?;
        Ok(Self{child,lease})
    }
    fn start_directory_mutation_fixture(profile:&Profile,exe:&Path,line:&OsStr,cwd:&Path,env:&[u16],stdio:ChildStdio,
        roots:&[std::path::PathBuf],journal:&Path)->io::Result<Self>{
        let lease=crate::windows_acl_recovery::CombinedTreeFixtureLease::acquire_directory_mutation_fixture(roots,journal,&profile.sid_string()?)?;
        let child=launch_scoped(profile,exe,line,cwd,env,Some(stdio))?;
        Ok(Self{child,lease})
    }
    fn start_file_id_witness_fixture(profile:&Profile,exe:&Path,line:&OsStr,cwd:&Path,env:&[u16],stdio:ChildStdio,
        roots:&[std::path::PathBuf],journal:&Path)->io::Result<Self>{
        let lease=crate::windows_acl_recovery::CombinedTreeFixtureLease::acquire_file_id_witness_fixture(roots,journal,&profile.sid_string()?)?;
        let child=launch_scoped(profile,exe,line,cwd,env,Some(stdio))?;
        Ok(Self{child,lease})
    }
    fn start_recursive_mutation_fixture(profile:&Profile,exe:&Path,line:&OsStr,cwd:&Path,env:&[u16],stdio:ChildStdio,
        roots:&[std::path::PathBuf],journal:&Path)->io::Result<Self>{
        let lease=crate::windows_acl_recovery::CombinedTreeFixtureLease::acquire_recursive_mutation_fixture(roots,journal,&profile.sid_string()?)?;
        let child=launch_scoped(profile,exe,line,cwd,env,Some(stdio))?;
        Ok(Self{child,lease})
    }
    fn restore_automatic_after_empty(&self)->io::Result<()>{
        if self.child.active_processes()?!=0{
            return Err(io::Error::new(io::ErrorKind::PermissionDenied,"Cannot discover changes while job is active"))
        }
        self.lease.restore_automatic_fixture_after_job_empty()
    }
}
#[test]
#[ignore="fixed live combined-permission AppContainer child"]
fn windows_combined_fixture_job_child(){
    use std::{fs,path::PathBuf};
    verify_appcontainer(unsafe{windows_sys::Win32::System::Threading::GetCurrentProcess()}).unwrap();
    let roots=["LYRA_COMBINED_JOB_A","LYRA_COMBINED_JOB_B"].map(|key|PathBuf::from(std::env::var_os(key).unwrap()));
    let outside=PathBuf::from(std::env::var_os("LYRA_COMBINED_JOB_OUTSIDE").unwrap());
    let journal=PathBuf::from(std::env::var_os("LYRA_COMBINED_JOB_JOURNAL").unwrap());
    let mode=std::env::var("LYRA_COMBINED_JOB_MODE").unwrap();
    for p in [&outside,&journal]{
        assert!(fs::read(p).is_err(),"unexpected private read");
        assert!(fs::write(p,b"unexpected").is_err(),"unexpected private write");
    }
    assert!(fs::remove_file(&outside).is_err(),"unexpected outside delete");
    if mode=="granted"||mode=="granted-nested"{
        let mut gate=String::new();
        io::stdin().read_line(&mut gate).unwrap();
        assert_eq!(gate.trim(),"run");
        for (i,root) in roots.iter().enumerate(){
            let nested=root.join("nested");
            let path=nested.join("allowed.txt");
            assert!(fs::read_dir(root).unwrap().any(|e|e.unwrap().file_name()=="nested"));
            assert!(fs::read_dir(&nested).unwrap().any(|e|e.unwrap().file_name()=="allowed.txt"));
            assert_eq!(fs::read(&path).unwrap(),format!("original {i}").as_bytes());
            fs::write(&path,format!("modified {i}")).unwrap();
            assert!(fs::rename(root,root.with_extension("moved-root")).is_err(),"root rename unexpectedly succeeded");
        }
        // Keep a new entry to show that a fixed-manifest recovery must
        // reject live-workload changes rather than silently discard them.
        fs::write(roots[0].join("created.txt"),b"new fixture content").unwrap();
        fs::create_dir(roots[1].join("created-dir")).unwrap();
        if mode=="granted-nested"{
            let directory=roots[1].join("created-dir");
            fs::create_dir(directory.join("nested")).expect("create nested output directory");
            fs::write(directory.join("nested/result.txt"),b"nested result").expect("write nested output file");
            fs::write(directory.join("index.txt"),b"index result").expect("write sibling output file");
            fs::write(roots[0].join("nested/new.txt"),b"existing parent result").expect("write output under existing nested directory");
        }
    }else{
        assert!(mode=="revoked"||mode=="revoked-with-outputs"||mode=="revoked-with-nested");
        if mode=="revoked-with-outputs"||mode=="revoked-with-nested"{
            let created=roots[0].join("created.txt");
            let directory=roots[1].join("created-dir");
            assert_eq!(fs::read(&created).unwrap_err().kind(),io::ErrorKind::PermissionDenied);
            assert_eq!(fs::write(&created,b"unexpected").unwrap_err().kind(),io::ErrorKind::PermissionDenied);
            assert!(fs::remove_file(&created).is_err(),"revoked new output delete succeeded");
            assert!(fs::read_dir(&directory).is_err(),"revoked new directory list succeeded");
            assert!(fs::write(directory.join("unexpected.txt"),b"unexpected").is_err(),"revoked new directory write succeeded");
            assert!(fs::remove_dir(&directory).is_err(),"revoked new directory delete succeeded");
            if mode=="revoked-with-nested"{
                assert!(fs::read_dir(directory.join("nested")).is_err(),"revoked nested output listing succeeded");
                for path in [directory.join("nested/result.txt"),directory.join("index.txt"),roots[0].join("nested/new.txt")]{
                    assert_eq!(fs::read(&path).unwrap_err().kind(),io::ErrorKind::PermissionDenied);
                    assert_eq!(fs::write(&path,b"unexpected").unwrap_err().kind(),io::ErrorKind::PermissionDenied);
                    assert!(fs::remove_file(&path).is_err(),"revoked nested output delete succeeded");
                }
            }
        }
        for root in &roots{
            assert!(fs::read_dir(root).is_err(),"revoked directory listing succeeded");
            assert!(fs::read(root.join("nested/allowed.txt")).is_err(),"revoked file read succeeded");
            assert!(fs::write(root.join("nested/allowed.txt"),b"unexpected").is_err(),"revoked write succeeded");
            assert!(fs::write(root.join("after-revoke.txt"),b"unexpected").is_err(),"revoked file creation succeeded");
            assert!(fs::create_dir(root.join("after-revoke-dir")).is_err(),"revoked directory creation succeeded");
        }
    }
    std::process::exit(42);
}
#[test]
fn windows_appcontainer_foundation_combined_job_lease(){
    combined_job_lease_fixture(false);
}
#[test]
fn windows_appcontainer_foundation_combined_nested_job_outputs(){
    combined_job_lease_fixture(true);
}
fn combined_job_lease_fixture(nested_outputs:bool){
    use std::{fs,io::{Read,Write},path::PathBuf,process::Command,time::Duration};
    use crate::windows_acl_recovery as recovery;
    let temp=tempfile::Builder::new().prefix("lyra-ac-combined-job-").tempdir().unwrap();
    let profile=Profile::new(&format!("Lyra.CombinedJob.{}.{}",std::process::id(),temp.path().file_name().unwrap().to_string_lossy())).unwrap();
    let sid=profile.sid_string().unwrap();
    let system=PathBuf::from(std::env::var_os("SystemRoot").unwrap());
    let local=std::env::var_os("LOCALAPPDATA").unwrap();
    let first=temp.path().join("first");
    let second=temp.path().join("second");
    let runner=temp.path().join("runner");
    let state=temp.path().join("state");
    for dir in [&first,&second,&runner,&state]{fs::create_dir(dir).unwrap();}
    let who=Command::new(system.join(r"System32\whoami.exe")).args(["/user","/fo","csv","/nh"]).output().unwrap();
    assert!(who.status.success());
    let csv=String::from_utf8_lossy(&who.stdout);
    let user=csv.trim().rsplit(',').next().unwrap().trim_matches('"');
    let mut objects=Vec::new();
    for (i,root) in [&first,&second].into_iter().enumerate(){
        let nested=root.join("nested");
        fs::create_dir(&nested).unwrap();
        let target=nested.join("allowed.txt");
        fs::write(&target,format!("original {i}")).unwrap();
        for path in [target,nested,root.to_path_buf()]{
            recovery::fixture_prepare_combined_object(&path,user)
                .unwrap_or_else(|e|panic!("prepare combined job fixture {path:?}: {e}"));
            objects.push(path);
        }
    }
    let baseline:Vec<_>=objects.iter().map(|p|recovery::fixture_combined_object_snapshot(p).unwrap()).collect();
    let roots=[first.canonicalize().unwrap(),second.canonicalize().unwrap()];
    let journal=state.join("combined.json");
    let outside=temp.path().join("outside.txt");
    fs::write(&outside,b"outside").unwrap();
    // Only the fixed test executable is placed in a separate runner,
    // never a copy of the selected project trees.
    let exe=runner.join("reader.exe");
    fs::copy(std::env::current_exe().unwrap(),&exe).unwrap();
    fixture_acl(&system,&runner,&["/grant",&format!("*{sid}:(OI)(CI)RX")]);
    let line=format!("\"{}\" --ignored --exact windows_appcontainer::windows_combined_fixture_job_child --test-threads=1",exe.display());
    let env=|mode:&str|environment(&[
        ("SystemRoot",system.as_os_str()),("LOCALAPPDATA",local.as_os_str()),
        ("LYRA_COMBINED_JOB_A",roots[0].as_os_str()),("LYRA_COMBINED_JOB_B",roots[1].as_os_str()),
        ("LYRA_COMBINED_JOB_OUTSIDE",outside.as_os_str()),("LYRA_COMBINED_JOB_JOURNAL",journal.as_os_str()),
        ("LYRA_COMBINED_JOB_MODE",OsStr::new(mode)),
    ]).unwrap();
    let revoked=|mode:&str|{
        let mut child=launch(&profile,&exe,OsStr::new(&line),&runner,&env(mode)).unwrap();
        assert_eq!(child.wait(30000).unwrap(),42);
        assert_eq!(child.stop_and_wait(Duration::from_secs(5)).unwrap(),42);
    };
    revoked("revoked");
    let (host,stdio)=pipes().unwrap();
    let HostStdio{mut input,mut output,mut error}=host;
    let mut session=CombinedFixtureJobSession::start(&profile,&exe,OsStr::new(&line),&runner,&env(if nested_outputs{"granted-nested"}else{"granted"}),stdio,&roots,&journal).unwrap();
    assert!(session.child.active_processes().unwrap()>0);
    let before=fs::read(&journal).unwrap();
    let err=session.restore_after_empty().unwrap_err();
    assert!(err.to_string().contains("while job is active"),"{err}");
    assert_eq!(fs::read(&journal).unwrap(),before);
    let err=session.restore_preserving_known_outputs_after_empty(&[]).unwrap_err();
    assert!(err.to_string().contains("while job is active"),"{err}");
    input.write_all(b"run\n").unwrap();
    drop(input);
    let out=std::thread::spawn(move||{let mut buf=Vec::new();output.read_to_end(&mut buf).unwrap();buf});
    let err=std::thread::spawn(move||{let mut buf=Vec::new();error.read_to_end(&mut buf).unwrap();buf});
    let status=session.child.wait(30000).unwrap();
    let drained=session.child.stop_and_wait(Duration::from_secs(5)).unwrap();
    assert_eq!(status,42,"combined job child: {}; {}",String::from_utf8_lossy(&out.join().unwrap()),String::from_utf8_lossy(&err.join().unwrap()));
    assert_eq!(drained,42);
    assert_eq!(session.child.active_processes().unwrap(),0);
    for (i,root) in roots.iter().enumerate(){
        assert_eq!(fs::read(root.join("nested/allowed.txt")).unwrap(),format!("modified {i}").as_bytes());
    }
    let granted:Vec<_>=objects.iter().map(|p|recovery::fixture_combined_object_snapshot(p).unwrap()).collect();
    let err=session.restore_after_empty().unwrap_err();
    assert_eq!(err.kind(),io::ErrorKind::PermissionDenied);
    assert_eq!(fs::read(&journal).unwrap(),before);
    assert_eq!(objects.iter().map(|p|recovery::fixture_combined_object_snapshot(p).unwrap()).collect::<Vec<_>>(),granted);
    // Preserve the actual new outputs, not copies or replacement files.
    let created=first.join("created.txt").canonicalize().unwrap();
    let directory=second.join("created-dir").canonicalize().unwrap();
    assert_eq!(fs::read(&created).unwrap(),b"new fixture content");
    assert!(directory.is_dir());
    let mut outputs=vec![created.clone(),directory.clone()];
    let nested_file=first.join("nested/new.txt");
    if nested_outputs{
        assert_eq!(fs::read(directory.join("nested/result.txt")).unwrap(),b"nested result");
        assert_eq!(fs::read(directory.join("index.txt")).unwrap(),b"index result");
        assert_eq!(fs::read(&nested_file).unwrap(),b"existing parent result");
        outputs.push(nested_file.canonicalize().unwrap());
        // A descendant must not be supplied as a second overlapping root.
        let mut overlapping=outputs.clone();
        overlapping.push(directory.join("nested"));
        assert!(session.restore_preserving_known_outputs_after_empty(&overlapping).is_err());
        assert_eq!(fs::read(&journal).unwrap(),before);
        assert!(!state.join("new-outputs.json").exists());
    }
    // An unlisted extra entry must prevent even the output finalizer from
    // changing permissions. The original journal stays intact.
    let extra=first.join("unlisted.txt");
    fs::write(&extra,b"external").unwrap();
    assert!(session.restore_preserving_known_outputs_after_empty(&outputs).is_err());
    assert_eq!(fs::read(&journal).unwrap(),before);
    assert!(!state.join("new-outputs.json").exists());
    assert_eq!(objects.iter().map(|p|recovery::fixture_combined_object_snapshot(p).unwrap()).collect::<Vec<_>>(),granted);
    fs::remove_file(extra).unwrap(); // unrelated disposable conflict fixture only
    session.restore_preserving_known_outputs_after_empty(&outputs).unwrap();
    assert!(!journal.exists());
    assert!(!state.join("new-outputs.json").exists());
    assert_eq!(objects.iter().map(|p|recovery::fixture_combined_object_snapshot(p).unwrap()).collect::<Vec<_>>(),baseline);
    assert_eq!(recovery::fixture_combined_object_snapshot(&created).unwrap().1,recovery::fixture_combined_object_snapshot(&first).unwrap().1);
    assert_eq!(recovery::fixture_combined_object_snapshot(&directory).unwrap().1,recovery::fixture_combined_object_snapshot(&second).unwrap().1);
    revoked(if nested_outputs{"revoked-with-nested"}else{"revoked-with-outputs"});
    assert_eq!(fs::read(&created).unwrap(),b"new fixture content");
    assert!(directory.is_dir());
    if nested_outputs{
        let expected=recovery::fixture_combined_object_snapshot(&second).unwrap();
        for path in [directory.join("nested"),directory.join("nested/result.txt"),directory.join("index.txt")]{
            let actual=recovery::fixture_combined_object_snapshot(&path).unwrap();
            assert_eq!(actual.1,expected.1);
            assert_eq!(actual.2,expected.2);
        }
        let expected=recovery::fixture_combined_object_snapshot(&first.join("nested")).unwrap();
        let actual=recovery::fixture_combined_object_snapshot(&nested_file).unwrap();
        assert_eq!(actual.1,expected.1);
        assert_eq!(actual.2,expected.2);
        assert_eq!(fs::read(directory.join("nested/result.txt")).unwrap(),b"nested result");
        assert_eq!(fs::read(directory.join("index.txt")).unwrap(),b"index result");
        assert_eq!(fs::read(&nested_file).unwrap(),b"existing parent result");
        assert_eq!(fs::read_dir(&directory).unwrap().count(),2);
        assert_eq!(fs::read_dir(directory.join("nested")).unwrap().count(),1);
    }else{
        assert!(fs::read_dir(&directory).unwrap().next().is_none());
    }
    assert_eq!(fs::read(&outside).unwrap(),b"outside");
    for (i,root) in roots.iter().enumerate(){
        assert_eq!(fs::read(root.join("nested/allowed.txt")).unwrap(),format!("modified {i}").as_bytes());
        assert!(!root.join("after-revoke.txt").exists());
        assert!(!root.join("after-revoke-dir").exists());
        assert!(!root.with_extension("moved-root").exists());
    }
}


#[test]
#[ignore="fixed live relocation fixture, never a production shell policy"]
fn windows_combined_relocation_child(){
    use std::{fs,path::PathBuf};
    verify_appcontainer(unsafe{windows_sys::Win32::System::Threading::GetCurrentProcess()}).unwrap();
    let roots=["LYRA_RELOCATION_A","LYRA_RELOCATION_B"].map(|key|PathBuf::from(std::env::var_os(key).unwrap()));
    let outside=PathBuf::from(std::env::var_os("LYRA_RELOCATION_OUTSIDE").unwrap());
    let journal=PathBuf::from(std::env::var_os("LYRA_RELOCATION_JOURNAL").unwrap());
    let mode=std::env::var("LYRA_RELOCATION_MODE").unwrap();
    for p in [&outside,&journal]{
        assert!(fs::read(p).is_err(),"unexpected private read");
        assert!(fs::write(p,b"unexpected").is_err(),"unexpected private write");
    }
    assert!(fs::remove_file(&outside).is_err());
    let renamed=roots[0].join("nested/renamed.txt");
    let moved=roots[1].join("nested/moved.txt");
    if mode=="granted"||mode=="granted-delete"||mode=="granted-mixed"{
        let mut gate=String::new();
        io::stdin().read_line(&mut gate).unwrap();
        assert_eq!(gate.trim(),"run");
        let source_a=roots[0].join("nested/a.txt");
        let source_b=roots[0].join("nested/b.txt");
        assert_eq!(fs::read(&source_a).unwrap(),b"original a");
        assert_eq!(fs::read(&source_b).unwrap(),b"original b");
        assert!(fs::rename(&source_a,&outside).is_err(),"outside rename succeeded");
        fs::rename(&source_a,&renamed).expect("rename within original root");
        fs::rename(&source_b,&moved).expect("move between original roots");
        fs::write(&renamed,b"modified a").unwrap();
        fs::write(&moved,b"modified b").unwrap();
        if mode=="granted-delete"||mode=="granted-mixed"{
            let deleted=roots[1].join("nested/delete.txt");
            assert_eq!(fs::read(&deleted).unwrap(),b"delete me");
            fs::remove_file(&deleted).expect("delete original regular file with live host witness");
        }
        if mode=="granted-mixed"{
            let output=roots[0].join("nested/build");
            fs::create_dir(&output).unwrap();
            fs::create_dir(output.join("nested")).unwrap();
            fs::write(output.join("nested/result.txt"),b"mixed build output").unwrap();
            fs::write(roots[1].join("nested/generated.txt"),b"mixed second output").unwrap();
        }
        for root in &roots{
            assert!(fs::rename(root,root.with_extension("moved-root")).is_err());
        }
    }else{
        assert!(mode=="revoked"||mode=="revoked-mixed");
        if mode=="revoked-mixed"{
            let dir=roots[0].join("nested/build");
            assert!(fs::read_dir(&dir).is_err());
            assert!(fs::read_dir(dir.join("nested")).is_err());
            for p in [dir.join("nested/result.txt"),roots[1].join("nested/generated.txt")]{
                assert_eq!(fs::read(&p).unwrap_err().kind(),io::ErrorKind::PermissionDenied);
                assert_eq!(fs::write(&p,b"unexpected").unwrap_err().kind(),io::ErrorKind::PermissionDenied);
                assert!(fs::remove_file(p).is_err());
            }
        }
        for p in [&renamed,&moved]{
            assert_eq!(fs::read(p).unwrap_err().kind(),io::ErrorKind::PermissionDenied);
            assert_eq!(fs::write(p,b"unexpected").unwrap_err().kind(),io::ErrorKind::PermissionDenied);
            assert!(fs::remove_file(p).is_err(),"revoked delete succeeded");
        }
        for root in &roots{
            assert!(fs::read_dir(root).is_err());
            assert!(fs::write(root.join("unexpected.txt"),b"unexpected").is_err());
        }
    }
    std::process::exit(42);
}
#[test]
fn windows_appcontainer_foundation_combined_relocated_files(){
    combined_relocation_fixture(false,false,false);
}
#[test]
fn windows_appcontainer_foundation_combined_confirmed_deletion(){
    combined_relocation_fixture(true,false,false);
}
#[test]
fn windows_appcontainer_foundation_combined_mixed_mutations(){
    combined_relocation_fixture(true,true,false);
}
#[test]
fn windows_appcontainer_foundation_automatic_mixed_mutations(){
    combined_relocation_fixture(true,true,true);
}
#[test]
fn windows_appcontainer_foundation_automatic_deletion_and_move(){
    combined_relocation_fixture(true,false,true);
}
fn combined_relocation_fixture(delete_file:bool,mixed:bool,automatic:bool){
    use std::{fs,io::{Read,Write},path::PathBuf,process::Command,time::Duration};
    use crate::windows_acl_recovery as recovery;
    let temp=tempfile::Builder::new().prefix("lyra-ac-relocation-").tempdir().unwrap();
    let profile=Profile::new(&format!("Lyra.Relocation.{}.{}",std::process::id(),temp.path().file_name().unwrap().to_string_lossy())).unwrap();
    let sid=profile.sid_string().unwrap();
    let system=PathBuf::from(std::env::var_os("SystemRoot").unwrap());
    let local=std::env::var_os("LOCALAPPDATA").unwrap();
    let first=temp.path().join("first");
    let second=temp.path().join("second");
    let runner=temp.path().join("runner");
    let state=temp.path().join("state");
    for dir in [&first,&second,&runner,&state]{fs::create_dir(dir).unwrap();}
    for root in [&first,&second]{fs::create_dir(root.join("nested")).unwrap();}
    let a=first.join("nested/a.txt");
    let b=first.join("nested/b.txt");
    let unchanged=second.join("nested/unchanged.txt");
    fs::write(&a,b"original a").unwrap();
    fs::write(&b,b"original b").unwrap();
    fs::write(&unchanged,b"unchanged").unwrap();
    let deleted=second.join("nested/delete.txt");
    if delete_file{fs::write(&deleted,b"delete me").unwrap();}
    let who=Command::new(system.join(r"System32\whoami.exe")).args(["/user","/fo","csv","/nh"]).output().unwrap();
    assert!(who.status.success());
    let csv=String::from_utf8_lossy(&who.stdout);
    let user=csv.trim().rsplit(',').next().unwrap().trim_matches('"');
    if delete_file{recovery::fixture_prepare_combined_object(&deleted,user).unwrap();}
    let objects=[a.clone(),b.clone(),unchanged.clone(),first.join("nested"),second.join("nested"),first.clone(),second.clone()];
    for p in &objects{recovery::fixture_prepare_combined_object(p,user).unwrap();}
    // Hold witnesses before the sandbox is launched. The second witness
    // tracks a surviving original, to prove rename is not deletion.
    let deleted_witness=if delete_file{Some(recovery::FixtureDeletionWitness::capture(&deleted).unwrap())}else{None};
    let moved_witness=if delete_file{Some(recovery::FixtureDeletionWitness::capture(&b).unwrap())}else{None};
    let baseline:Vec<_>=objects.iter().map(|p|recovery::fixture_combined_object_snapshot(p).unwrap()).collect();
    let roots=[first.canonicalize().unwrap(),second.canonicalize().unwrap()];
    let journal=state.join("combined.json");
    let outside=temp.path().join("outside.txt");
    fs::write(&outside,b"outside").unwrap();
    let exe=runner.join("reader.exe");
    fs::copy(std::env::current_exe().unwrap(),&exe).unwrap();
    fixture_acl(&system,&runner,&["/grant",&format!("*{sid}:(OI)(CI)RX")]);
    let line=format!("\"{}\" --ignored --exact windows_appcontainer::windows_combined_relocation_child --test-threads=1",exe.display());
    let env=|mode:&str|environment(&[
        ("SystemRoot",system.as_os_str()),("LOCALAPPDATA",local.as_os_str()),
        ("LYRA_RELOCATION_A",roots[0].as_os_str()),("LYRA_RELOCATION_B",roots[1].as_os_str()),
        ("LYRA_RELOCATION_OUTSIDE",outside.as_os_str()),("LYRA_RELOCATION_JOURNAL",journal.as_os_str()),
        ("LYRA_RELOCATION_MODE",OsStr::new(mode)),
    ]).unwrap();
    let (host,stdio)=pipes().unwrap();
    let HostStdio{mut input,mut output,mut error}=host;
    let workload_env=env(if mixed{"granted-mixed"}else if delete_file{"granted-delete"}else{"granted"});
    let mut session=if automatic{
        CombinedFixtureJobSession::start_automatic_fixture(&profile,&exe,OsStr::new(&line),&runner,&workload_env,stdio,&roots,&journal).unwrap()
    }else{
        CombinedFixtureJobSession::start_relocation_fixture(&profile,&exe,OsStr::new(&line),&runner,&workload_env,stdio,&roots,&journal).unwrap()
    };
    assert!(session.child.active_processes().unwrap()>0);
    let record=fs::read(&journal).unwrap();
    if automatic{
        let err=session.restore_automatic_after_empty().unwrap_err();
        assert!(err.to_string().contains("while job is active"));
        assert_eq!(fs::read(&journal).unwrap(),record);
    }
    let err=session.restore_relocated_after_empty().unwrap_err();
    assert!(err.to_string().contains("while job is active"));
    assert_eq!(fs::read(&journal).unwrap(),record);
    if let Some(witness)=&deleted_witness{
        let err=session.restore_deleted_after_empty(witness).unwrap_err();
        assert!(err.to_string().contains("while job is active"));
        assert_eq!(fs::read(&journal).unwrap(),record);
        if mixed{
            let err=session.restore_mixed_after_empty(&[],&[witness]).unwrap_err();
            assert!(err.to_string().contains("while job is active"));
        }
    }
    input.write_all(b"run\n").unwrap();
    drop(input);
    let out=std::thread::spawn(move||{let mut buf=Vec::new();output.read_to_end(&mut buf).unwrap();buf});
    let err=std::thread::spawn(move||{let mut buf=Vec::new();error.read_to_end(&mut buf).unwrap();buf});
    let status=session.child.wait(30000).unwrap();
    let drained=session.child.stop_and_wait(Duration::from_secs(5)).unwrap();
    assert_eq!(status,42,"relocation job child: {}; {}",String::from_utf8_lossy(&out.join().unwrap()),String::from_utf8_lossy(&err.join().unwrap()));
    assert_eq!(drained,42);
    let renamed=first.join("nested/renamed.txt");
    let moved=second.join("nested/moved.txt");
    assert!(!a.exists()&&!b.exists());
    assert_eq!(fs::read(&renamed).unwrap(),b"modified a");
    assert_eq!(fs::read(&moved).unwrap(),b"modified b");
    let final_objects=[renamed.clone(),moved.clone(),unchanged.clone(),first.join("nested"),second.join("nested"),first.clone(),second.clone()];
    let granted:Vec<_>=final_objects.iter().map(|p|recovery::fixture_combined_object_snapshot(p).unwrap()).collect();
    // Strict unchanged-path recovery must still fail closed.
    assert!(session.restore_after_empty().is_err());
    if automatic{
        assert!(!deleted.exists());
        // A missing object that still has a link outside the roots is
        // not a deletion. Automatic discovery must fail without mutation.
        let absent=temp.path().join("temporarily-moved.txt");
        fs::rename(&moved,&absent).unwrap();
        let err=session.restore_automatic_after_empty().unwrap_err();
        assert!(err.to_string().contains("still has"),"{err}");
        assert_eq!(fs::read(&journal).unwrap(),record);
        assert!(!state.join("new-outputs.json").exists());
        fs::rename(&absent,&moved).unwrap();
        // Reusing the deleted original path is also a conflict.
        fs::write(&deleted,b"replacement").unwrap();
        recovery::fixture_prepare_combined_object(&deleted,user).unwrap();
        assert!(session.restore_automatic_after_empty().is_err());
        assert_eq!(fs::read(&journal).unwrap(),record);
        assert_eq!(fs::read(&deleted).unwrap(),b"replacement");
        fs::remove_file(&deleted).unwrap(); // disposable conflict fixture only
        assert_eq!(final_objects.iter().map(|p|recovery::fixture_combined_object_snapshot(p).unwrap()).collect::<Vec<_>>(),granted);
        // No path list or deletion witness is passed by the caller.
        session.restore_automatic_after_empty().unwrap();
        assert!(!state.join("new-outputs.json").exists());
        assert!(!deleted.exists());
        if mixed{
            let expected=recovery::fixture_combined_object_snapshot(&first.join("nested")).unwrap();
            for p in [first.join("nested/build"),first.join("nested/build/nested"),first.join("nested/build/nested/result.txt")]{
                let actual=recovery::fixture_combined_object_snapshot(&p).unwrap();
                assert_eq!(actual.1,expected.1);
                assert_eq!(actual.2,expected.2);
            }
            let expected=recovery::fixture_combined_object_snapshot(&second.join("nested")).unwrap();
            let actual=recovery::fixture_combined_object_snapshot(&second.join("nested/generated.txt")).unwrap();
            assert_eq!(actual.1,expected.1);
            assert_eq!(actual.2,expected.2);
        }
    }else if delete_file{
        assert_eq!(fs::symlink_metadata(&deleted).unwrap_err().kind(),io::ErrorKind::NotFound);
        assert!(session.restore_relocated_after_empty().is_err());
        let err=session.restore_deleted_after_empty(moved_witness.as_ref().unwrap()).unwrap_err();
        assert!(err.to_string().contains("still has"),"{err}");
        assert_eq!(fs::read(&journal).unwrap(),record);
        assert_eq!(final_objects.iter().map(|p|recovery::fixture_combined_object_snapshot(p).unwrap()).collect::<Vec<_>>(),granted);
        // A replacement at the deleted pathname is also a conflict, even
        // when the original object has zero links.
        fs::write(&deleted,b"replacement").unwrap();
        recovery::fixture_prepare_combined_object(&deleted,user).unwrap();
        assert!(session.restore_deleted_after_empty(deleted_witness.as_ref().unwrap()).is_err());
        assert_eq!(fs::read(&journal).unwrap(),record);
        assert_eq!(fs::read(&deleted).unwrap(),b"replacement");
        assert_eq!(final_objects.iter().map(|p|recovery::fixture_combined_object_snapshot(p).unwrap()).collect::<Vec<_>>(),granted);
        fs::remove_file(&deleted).unwrap(); // disposable conflict fixture only
        if mixed{
            let dir=first.join("nested/build").canonicalize().unwrap();
            let generated=second.join("nested/generated.txt").canonicalize().unwrap();
            let output_paths=[dir.clone(),generated.clone()];
            let witness=deleted_witness.as_ref().unwrap();
            assert!(session.restore_deleted_after_empty(witness).is_err());
            assert!(session.restore_mixed_after_empty(&output_paths,&[moved_witness.as_ref().unwrap()]).is_err());
            // Omitting one new output must fail before modifying any ACL.
            assert!(session.restore_mixed_after_empty(&output_paths[..1],&[witness]).is_err());
            assert_eq!(fs::read(&journal).unwrap(),record);
            assert!(!state.join("new-outputs.json").exists());
            assert_eq!(final_objects.iter().map(|p|recovery::fixture_combined_object_snapshot(p).unwrap()).collect::<Vec<_>>(),granted);
            session.restore_mixed_after_empty(&output_paths,&[witness]).unwrap();
            assert!(!state.join("new-outputs.json").exists());
            let expected=recovery::fixture_combined_object_snapshot(&first.join("nested")).unwrap();
            for p in [&dir,&dir.join("nested"),&dir.join("nested/result.txt")]{
                let actual=recovery::fixture_combined_object_snapshot(p).unwrap();
                assert_eq!(actual.1,expected.1);
                assert_eq!(actual.2,expected.2);
            }
            let expected=recovery::fixture_combined_object_snapshot(&second.join("nested")).unwrap();
            let actual=recovery::fixture_combined_object_snapshot(&generated).unwrap();
            assert_eq!(actual.1,expected.1);
            assert_eq!(actual.2,expected.2);
        }else{
            session.restore_deleted_after_empty(deleted_witness.as_ref().unwrap()).unwrap();
        }
        assert!(!journal.exists());
        drop(deleted_witness);
        drop(moved_witness);
        assert!(!deleted.exists());
    }else{
    // Simulate an absent identity, then a different object at the same
    // path. Neither proves deletion; retain the complete original journal.
    let absent=temp.path().join("temporarily-moved.txt");
    fs::rename(&moved,&absent).unwrap();
    assert!(session.restore_relocated_after_empty().is_err());
    fs::write(&moved,b"modified b").unwrap();
    recovery::fixture_prepare_combined_object(&moved,user).unwrap();
    assert!(session.restore_relocated_after_empty().is_err());
    assert_eq!(fs::read(&journal).unwrap(),record);
    fs::remove_file(&moved).unwrap(); // discard unrelated test conflict only
    fs::rename(&absent,&moved).unwrap();
    assert_eq!(final_objects.iter().map(|p|recovery::fixture_combined_object_snapshot(p).unwrap()).collect::<Vec<_>>(),granted);
    session.restore_relocated_after_empty().unwrap();
    }
    assert!(!journal.exists());
    assert_eq!(final_objects.iter().map(|p|recovery::fixture_combined_object_snapshot(p).unwrap()).collect::<Vec<_>>(),baseline);
    let mut fresh=launch(&profile,&exe,OsStr::new(&line),&runner,&env(if mixed{"revoked-mixed"}else{"revoked"})).unwrap();
    assert_eq!(fresh.wait(30000).unwrap(),42);
    assert_eq!(fresh.stop_and_wait(Duration::from_secs(5)).unwrap(),42);
    assert_eq!(fs::read(&renamed).unwrap(),b"modified a");
    assert_eq!(fs::read(&moved).unwrap(),b"modified b");
    assert_eq!(fs::read(&unchanged).unwrap(),b"unchanged");
    if mixed{
        assert_eq!(fs::read(first.join("nested/build/nested/result.txt")).unwrap(),b"mixed build output");
        assert_eq!(fs::read(second.join("nested/generated.txt")).unwrap(),b"mixed second output");
        assert!(!deleted.exists());
    }
    assert_eq!(fs::read(&outside).unwrap(),b"outside");
    assert!(!a.exists()&&!b.exists());
}


#[test]
#[ignore="fixed disposable directory mutation payload"]
fn windows_combined_directory_mutation_child(){
    use std::{fs,path::PathBuf};
    verify_appcontainer(unsafe{windows_sys::Win32::System::Threading::GetCurrentProcess()}).unwrap();
    let roots=["LYRA_DIR_A","LYRA_DIR_B"].map(|key|PathBuf::from(std::env::var_os(key).unwrap()));
    let outside=PathBuf::from(std::env::var_os("LYRA_DIR_OUTSIDE").unwrap());
    let journal=PathBuf::from(std::env::var_os("LYRA_DIR_JOURNAL").unwrap());
    let mode=std::env::var("LYRA_DIR_MODE").unwrap();
    let source=roots[0].join("source");
    let destination=roots[1].join("relocated");
    let empty=roots[0].join("empty");
    assert!(fs::read(&outside).is_err());
    assert!(fs::write(&outside,b"unexpected").is_err());
    assert!(fs::read(&journal).is_err());
    if mode=="granted"||mode=="granted-file-id"||mode=="granted-recursive"{
        let mut gate=String::new();
        io::stdin().read_line(&mut gate).unwrap();
        assert_eq!(gate.trim(),"run");
        assert_eq!(fs::read(source.join("nested/value.txt")).unwrap(),b"original directory file");
        assert!(fs::rename(&source,roots[0].parent().unwrap().join("outside-directory")).is_err());
        fs::rename(&source,&destination).expect("relocate nonempty original directory");
        fs::write(destination.join("nested/value.txt"),b"modified directory file").unwrap();
        if mode=="granted-file-id"||mode=="granted-recursive"{
            let deleted=destination.join("nested/delete.txt");
            assert_eq!(fs::read(&deleted).unwrap(),b"delete after directory move");
            fs::remove_file(&deleted).expect("unlink original file after ancestor rename with ID-opened witness");
        }
        if mode=="granted-recursive"{
            let obsolete=destination.join("obsolete");
            assert_eq!(fs::read(obsolete.join("deep/result.txt")).unwrap(),b"obsolete result");
            // Native Rust recursive removal, not a host-side deletion.
            fs::remove_dir_all(&obsolete).expect("remove original nonempty subtree after ancestor relocation");
        }
        assert!(fs::read_dir(&empty).unwrap().next().is_none());
        fs::remove_dir(&empty).expect("delete original empty directory with a host witness");
        for root in &roots{
            assert!(fs::rename(root,root.with_extension("moved-root")).is_err(),"root rename unexpectedly succeeded");
        }
    }else{
        assert_eq!(mode,"revoked");
        for p in [&destination,&destination.join("nested")]{
            assert!(fs::read_dir(p).is_err(),"revoked directory enumeration succeeded");
            assert!(fs::write(p.join("unexpected.txt"),b"unexpected").is_err());
        }
        let value=destination.join("nested/value.txt");
        assert_eq!(fs::read(&value).unwrap_err().kind(),io::ErrorKind::PermissionDenied);
        assert!(fs::write(&value,b"unexpected").is_err());
        assert!(fs::remove_file(&value).is_err());
        for root in &roots{
            assert!(fs::read_dir(root).is_err());
        }
    }
    std::process::exit(42);
}
#[test]
fn windows_appcontainer_foundation_automatic_directory_mutations(){
    combined_directory_mutation_fixture(false,false);
}
#[test]
fn windows_appcontainer_foundation_file_id_directory_mutations(){
    combined_directory_mutation_fixture(true,false);
}
#[test]
fn windows_appcontainer_foundation_recursive_directory_deletion(){
    combined_directory_mutation_fixture(true,true);
}
fn combined_directory_mutation_fixture(file_id_witnesses:bool,recursive:bool){
    use std::{fs,io::{Read,Write},path::PathBuf,process::Command,time::Duration};
    use crate::windows_acl_recovery as recovery;
    let temp=tempfile::Builder::new().prefix("lyra-ac-directory-").tempdir().unwrap();
    let profile=Profile::new(&format!("Lyra.Directory.{}.{}",std::process::id(),temp.path().file_name().unwrap().to_string_lossy())).unwrap();
    let sid=profile.sid_string().unwrap();
    let system=PathBuf::from(std::env::var_os("SystemRoot").unwrap());
    let local=std::env::var_os("LOCALAPPDATA").unwrap();
    let first=temp.path().join("first");
    let second=temp.path().join("second");
    let runner=temp.path().join("runner");
    let state=temp.path().join("state");
    for dir in [&first,&second,&runner,&state]{fs::create_dir(dir).unwrap();}
    let source=first.join("source");
    let nested=source.join("nested");
    let empty=first.join("empty");
    fs::create_dir_all(&nested).unwrap();
    fs::create_dir(&empty).unwrap();
    let value=nested.join("value.txt");
    fs::write(&value,b"original directory file").unwrap();
    let deleted=nested.join("delete.txt");
    if file_id_witnesses{fs::write(&deleted,b"delete after directory move").unwrap();}
    let obsolete=source.join("obsolete");
    let deep=obsolete.join("deep");
    let result_file=deep.join("result.txt");
    if recursive{
        fs::create_dir_all(&deep).unwrap();
        fs::write(&result_file,b"obsolete result").unwrap();
    }
    let who=Command::new(system.join(r"System32\whoami.exe")).args(["/user","/fo","csv","/nh"]).output().unwrap();
    assert!(who.status.success());
    let csv=String::from_utf8_lossy(&who.stdout);
    let user=csv.trim().rsplit(',').next().unwrap().trim_matches('"');
    recovery::fixture_prepare_combined_object(&empty,user).unwrap();
    if file_id_witnesses{recovery::fixture_prepare_combined_object(&deleted,user).unwrap();}
    if recursive{
        for p in [&result_file,&deep,&obsolete]{recovery::fixture_prepare_combined_object(p,user).unwrap();}
    }
    let original_objects=[value.clone(),nested.clone(),source.clone(),first.clone(),second.clone()];
    for p in &original_objects{recovery::fixture_prepare_combined_object(p,user).unwrap();}
    let baseline:Vec<_>=original_objects.iter().map(|p|recovery::fixture_combined_object_snapshot(p).unwrap()).collect();
    let roots=[first.canonicalize().unwrap(),second.canonicalize().unwrap()];
    let journal=state.join("combined.json");
    let outside=temp.path().join("outside.txt");
    fs::write(&outside,b"outside").unwrap();
    let exe=runner.join("reader.exe");
    fs::copy(std::env::current_exe().unwrap(),&exe).unwrap();
    fixture_acl(&system,&runner,&["/grant",&format!("*{sid}:(OI)(CI)RX")]);
    let line=format!("\"{}\" --ignored --exact windows_appcontainer::windows_combined_directory_mutation_child --test-threads=1",exe.display());
    let env=|mode:&str|environment(&[
        ("SystemRoot",system.as_os_str()),("LOCALAPPDATA",local.as_os_str()),
        ("LYRA_DIR_A",roots[0].as_os_str()),("LYRA_DIR_B",roots[1].as_os_str()),
        ("LYRA_DIR_OUTSIDE",outside.as_os_str()),("LYRA_DIR_JOURNAL",journal.as_os_str()),
        ("LYRA_DIR_MODE",OsStr::new(mode)),
    ]).unwrap();
    let (host,stdio)=pipes().unwrap();
    let HostStdio{mut input,mut output,mut error}=host;
    let mut session=if recursive{
        CombinedFixtureJobSession::start_recursive_mutation_fixture(&profile,&exe,OsStr::new(&line),&runner,&env("granted-recursive"),stdio,&roots,&journal).unwrap()
    }else if file_id_witnesses{
        CombinedFixtureJobSession::start_file_id_witness_fixture(&profile,&exe,OsStr::new(&line),&runner,&env("granted-file-id"),stdio,&roots,&journal).unwrap()
    }else{
        CombinedFixtureJobSession::start_directory_mutation_fixture(&profile,&exe,OsStr::new(&line),&runner,&env("granted"),stdio,&roots,&journal).unwrap()
    };
    let record=fs::read(&journal).unwrap();
    let err=session.restore_automatic_after_empty().unwrap_err();
    assert!(err.to_string().contains("while job is active"));
    assert_eq!(fs::read(&journal).unwrap(),record);
    input.write_all(b"run\n").unwrap();
    drop(input);
    let out=std::thread::spawn(move||{let mut buf=Vec::new();output.read_to_end(&mut buf).unwrap();buf});
    let err=std::thread::spawn(move||{let mut buf=Vec::new();error.read_to_end(&mut buf).unwrap();buf});
    let status=session.child.wait(30000).unwrap();
    let drained=session.child.stop_and_wait(Duration::from_secs(5)).unwrap();
    assert_eq!(status,42,"directory mutation child: {}; {}",String::from_utf8_lossy(&out.join().unwrap()),String::from_utf8_lossy(&err.join().unwrap()));
    assert_eq!(drained,42);
    let destination=second.join("relocated");
    let final_objects=[destination.join("nested/value.txt"),destination.join("nested"),destination.clone(),first.clone(),second.clone()];
    assert!(!source.exists());
    assert!(!empty.exists());
    if file_id_witnesses{
        assert_eq!(fs::symlink_metadata(destination.join("nested/delete.txt")).unwrap_err().kind(),io::ErrorKind::NotFound);
    }
    if recursive{
        assert_eq!(fs::symlink_metadata(destination.join("obsolete")).unwrap_err().kind(),io::ErrorKind::NotFound);
    }
    assert_eq!(fs::read(&final_objects[0]).unwrap(),b"modified directory file");
    let granted:Vec<_>=final_objects.iter().map(|p|recovery::fixture_combined_object_snapshot(p).unwrap()).collect();
    // A surviving directory moved outside the roots is not a deletion,
    // even if the original path has disappeared.
    let absent=temp.path().join("temporarily-moved-directory");
    fs::rename(&destination,&absent).unwrap();
    assert!(session.restore_automatic_after_empty().is_err());
    assert_eq!(fs::read(&journal).unwrap(),record);
    fs::rename(&absent,&destination).unwrap();
    assert_eq!(final_objects.iter().map(|p|recovery::fixture_combined_object_snapshot(p).unwrap()).collect::<Vec<_>>(),granted);
    if recursive{
        // Reusing the original deleted subtree's path is still a conflict.
        // The entire original root and surviving subtree must be unchanged.
        fs::create_dir(&source).unwrap();
        fs::create_dir(source.join("obsolete")).unwrap();
        assert!(session.restore_automatic_after_empty().is_err());
        assert_eq!(fs::read(&journal).unwrap(),record);
        assert!(source.join("obsolete").is_dir());
        fs::remove_dir(source.join("obsolete")).unwrap();
        fs::remove_dir(&source).unwrap();
        assert_eq!(final_objects.iter().map(|p|recovery::fixture_combined_object_snapshot(p).unwrap()).collect::<Vec<_>>(),granted);
    }
    session.restore_automatic_after_empty().unwrap();
    assert!(!journal.exists());
    assert_eq!(final_objects.iter().map(|p|recovery::fixture_combined_object_snapshot(p).unwrap()).collect::<Vec<_>>(),baseline);
    let mut fresh=launch(&profile,&exe,OsStr::new(&line),&runner,&env("revoked")).unwrap();
    assert_eq!(fresh.wait(30000).unwrap(),42);
    assert_eq!(fresh.stop_and_wait(Duration::from_secs(5)).unwrap(),42);
    assert_eq!(fs::read(&final_objects[0]).unwrap(),b"modified directory file");
    assert_eq!(fs::read(&outside).unwrap(),b"outside");
    assert!(!source.exists()&&!empty.exists());
    if file_id_witnesses{assert!(!destination.join("nested/delete.txt").exists());}
    if recursive{assert!(!destination.join("obsolete").exists());}
    assert!(!temp.path().join("outside-directory").exists());
    for root in [&first,&second]{assert!(!root.with_extension("moved-root").exists());}
}
