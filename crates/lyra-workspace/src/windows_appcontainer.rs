//! Windows native sandbox foundation. Test-only until project grants,
 //! restricted I/O and terminal lifecycle have been audited and integrated.
use std::{ffi::OsStr,io,os::windows::ffi::OsStrExt,path::Path,ptr};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, LocalFree, WAIT_OBJECT_0},
    Security::{FreeSid, GetTokenInformation, PSID, SECURITY_CAPABILITIES, TokenIsAppContainer, TOKEN_QUERY,
        Authorization::ConvertSidToStringSidW,
        Isolation::{CreateAppContainerProfile,DeleteAppContainerProfile}},
    System::{
        JobObjects::{AssignProcessToJobObject,CreateJobObjectW,SetInformationJobObject,
            JobObjectExtendedLimitInformation,JOBOBJECT_EXTENDED_LIMIT_INFORMATION,JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE},
        Threading::{CreateProcessW,DeleteProcThreadAttributeList,InitializeProcThreadAttributeList,
            UpdateProcThreadAttribute,GetExitCodeProcess,OpenProcessToken,ResumeThread,TerminateProcess,
            WaitForSingleObject,CREATE_NO_WINDOW,CREATE_SUSPENDED,CREATE_UNICODE_ENVIRONMENT,
            EXTENDED_STARTUPINFO_PRESENT,PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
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
    fn new()->io::Result<Self>{
        let mut bytes=0;
        unsafe{InitializeProcThreadAttributeList(ptr::null_mut(),1,0,&mut bytes);}
        if bytes==0||bytes>65536{return Err(io::Error::other("Invalid process attribute size"))}
        let mut storage=vec![0usize;bytes.div_ceil(size_of::<usize>())];
        let list=storage.as_mut_ptr().cast();
        check(unsafe{InitializeProcThreadAttributeList(list,1,0,&mut bytes)})?;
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
struct Child{job:Handle,process:Handle}
impl Child{
    fn wait(&self,timeout_ms:u32)->io::Result<u32>{
        if unsafe{WaitForSingleObject(self.process.0,timeout_ms)}!=WAIT_OBJECT_0{
            return Err(io::Error::other("AppContainer child did not exit within deadline"))
        }
        let mut status=0;
        check(unsafe{GetExitCodeProcess(self.process.0,&mut status)})?;
        Ok(status)
    }
}
impl Drop for Child{
    fn drop(&mut self){
        // Kill the entire job on handle close; explicitly terminate the
        // main process first and wait briefly to bound profile cleanup.
        unsafe{TerminateProcess(self.process.0,1);WaitForSingleObject(self.process.0,5000);}
        let _=&self.job;
    }
}
// Only the fixed, test-owned executable and arguments are used in this
// foundation. No caller-supplied project script or inherited host handles.
fn launch(profile:&Profile,exe:&Path,command_line:&OsStr,cwd:&Path,environment:&[u16])->io::Result<Child>{
    if environment.len()<2||!environment.ends_with(&[0,0]){
        return Err(io::Error::other("Expected explicit double-NUL environment"))
    }
    let exe=wide(exe)?;
    let cwd=wide(cwd)?;
    let mut line=wide(command_line)?;
    let mut caps=SECURITY_CAPABILITIES{AppContainerSid:profile.sid,Capabilities:ptr::null_mut(),CapabilityCount:0,Reserved:0};
    let attrs=Attributes::new()?;
    check(unsafe{UpdateProcThreadAttribute(attrs.list,0,PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize,
        ptr::from_mut(&mut caps).cast(),size_of::<SECURITY_CAPABILITIES>(),ptr::null_mut(),ptr::null())})?;
    let mut startup=STARTUPINFOEXW::default();
    startup.StartupInfo.cb=size_of::<STARTUPINFOEXW>() as u32;
    startup.lpAttributeList=attrs.list;

    let job=unsafe{CreateJobObjectW(ptr::null(),ptr::null())};
    if job.is_null(){return Err(io::Error::last_os_error())}
    let job=Handle(job);
    let mut limits=JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags=JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    check(unsafe{SetInformationJobObject(job.0,JobObjectExtendedLimitInformation,ptr::from_ref(&limits).cast(),size_of_val(&limits) as u32)})?;
    let mut info=PROCESS_INFORMATION::default();
    stage(unsafe{CreateProcessW(exe.as_ptr(),line.as_mut_ptr(),ptr::null(),ptr::null(),0,
        CREATE_SUSPENDED|CREATE_NO_WINDOW|CREATE_UNICODE_ENVIRONMENT|EXTENDED_STARTUPINFO_PRESENT,
        environment.as_ptr().cast(),cwd.as_ptr(),&startup.StartupInfo,&mut info)},"CreateProcessW(AppContainer)")?;
    let child=Child{job,process:Handle(info.hProcess)};
    let thread=Handle(info.hThread);
    // Verify token and attach job BEFORE any payload instruction executes.
    verify_appcontainer(child.process.0).map_err(|e|io::Error::other(format!("Verify AppContainer token: {e}")))?;
    stage(unsafe{AssignProcessToJobObject(child.job.0,child.process.0)},"AssignProcessToJobObject")?;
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
