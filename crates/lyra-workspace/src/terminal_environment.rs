//! Shared host development environment. The OS backend enforces the grants;
//! never run a trusted host-side wrapper with this child environment.
use std::{collections::BTreeMap, path::{Path, PathBuf}};

#[derive(Default, Debug)]
pub(crate) struct Environment {
    pub vars: Vec<(String, String)>,
    pub read: Vec<PathBuf>,
    pub write: Vec<PathBuf>,
}

fn overlap(a: &Path,b: &Path)->bool{
    crate::paths_overlap(&crate::path_key(a),&crate::path_key(b))
}

fn existing(path: &Path)->Option<PathBuf>{
    if !path.is_absolute(){return None}
    let p=path.canonicalize().ok().filter(|p|p.is_dir()&&p.parent().is_some())?;
    #[cfg(windows)]
    if native_text(&p)?.as_bytes().get(1)!=Some(&b':'){return None}
    Some(p)
}

fn host_dir(name:&str)->Option<PathBuf>{
    existing(&PathBuf::from(std::env::var_os(name)?))
}

fn native_text(path:&Path)->Option<String>{
    let s=path.to_str()?;
    #[cfg(windows)]
    let s=s.strip_prefix(r"\\?\").unwrap_or(s);
    Some(s.to_owned())
}

// Environment values are data, not permissions. Keep shell/tool locations,
// not arbitrary tokens, proxy settings, loader injection or agent credentials.
fn allowed(key:&str)->bool{
    matches!(key,
        "HOME"|"USERPROFILE"|"HOMEDRIVE"|"HOMEPATH"|"USERNAME"|"USER"|"LOGNAME"|
        "SYSTEMROOT"|"WINDIR"|"SYSTEMDRIVE"|"COMSPEC"|"PATHEXT"|
        "PROGRAMFILES"|"PROGRAMFILES(X86)"|"PROGRAMW6432"|"PROGRAMDATA"|
        "APPDATA"|"LOCALAPPDATA"|"XDG_CACHE_HOME"|"XDG_DATA_HOME"|"XDG_CONFIG_HOME"|
        "LANG"|"LC_ALL"|"LC_CTYPE"|"TERM"|
        "JAVA_HOME"|"CARGO_HOME"|"RUSTUP_HOME"|"GRADLE_USER_HOME"|
        "GOROOT"|"GOPATH"|"GOMODCACHE"|"DOTNET_ROOT"|"VIRTUAL_ENV"|"CONDA_PREFIX"|
        "NVM_HOME"|"NVM_SYMLINK"|"PYENV_ROOT"|"PNPM_HOME"|
        "VCINSTALLDIR"|"VSINSTALLDIR"|"WINDOWSSDKDIR"|"VCTOOLSINSTALLDIR"|
        "INCLUDE"|"LIB"|"LIBPATH"|"SDKROOT")
}

// Unknown tools can use their own environment variables without adding
// a language-specific adapter. Only forward absolute directory values
// already reachable under the resolved filesystem policy. The variable
// must never create a new read or write grant.
fn additional_path_variable(key:&str,value:&str,projects:&[&Path],read:&[PathBuf],write:&[PathBuf])->bool{
    let upper=key.to_ascii_uppercase();
    if upper.len()>128 || !upper.bytes().all(|b|b.is_ascii_alphanumeric()||b==b'_')
        || ["LYRA_","CODEX_","OPENAI_","SSH_","GIT_","LD_","DYLD_","BASH_","ENV_"].iter().any(|p|upper.starts_with(p))
        || ["KEY","SECRET","TOKEN","PASSWORD","CREDENTIAL","AUTH","COOKIE","PROXY","SESSION"].iter().any(|p|upper.contains(p))
        || !["_HOME","_ROOT","_DIR","_PATH","_CACHE","_CACHE_HOME"].iter().any(|p|upper.ends_with(p))
        || value.contains('\0'){
        return false
    }
    let Some(path)=existing(Path::new(value))else{return false};
    let path=crate::path_key(&path);
    projects.iter().copied().chain(read.iter().map(PathBuf::as_path)).chain(write.iter().map(PathBuf::as_path))
        .any(|root|path.starts_with(crate::path_key(root)))
}

fn safe_root(path:&Path,protected:&[PathBuf],broad:&[PathBuf])->bool{
    !protected.iter().any(|p|overlap(p,path)) &&
    !broad.iter().any(|p|crate::path_key(p).starts_with(crate::path_key(path)))
}

fn add(read:&mut Vec<PathBuf>,path:&Path,protected:&[PathBuf],broad:&[PathBuf]){
    if read.len()>=128{return}
    let Some(path)=existing(path)else{return};
    if !safe_root(&path,protected,broad) || read.iter().any(|p|crate::path_key(&path).starts_with(crate::path_key(p))){return}
    #[cfg(target_os="linux")]
    {
        if ["/usr","/bin","/sbin","/lib","/lib64","/etc","/proc","/sys","/dev","/run","/scratch","/tmp"]
            .iter().any(|p|overlap(Path::new(p),&path)){return}
        if crate::sandbox::reject_nested_mounts(&path,&path).is_err(){return}
    }
    read.retain(|p|!crate::path_key(p).starts_with(crate::path_key(&path)));
    read.push(path);
}

// Promote only a known, existing cache directory that was already eligible
// for a read grant. Reject redirected roots and reuse the native root safety
// preflight, rather than introducing a second filesystem isolation mechanism.
fn promote_cache(read:&mut Vec<PathBuf>,write:&mut Vec<PathBuf>,candidate:&Path){
    let Some(path)=existing(candidate)else{return};
    // A symlink/junction to a different directory must not broaden writes.
    let Some(parent)=candidate.parent().and_then(existing)else{return};
    let Some(name)=candidate.file_name()else{return};
    if crate::path_key(&parent.join(name))!=crate::path_key(&path){return}
    let Some(index)=read.iter().position(|p|crate::path_key(p)==crate::path_key(&path))else{return};
    if !crate::remote_fs::Root::capture(&path).is_ok_and(|r|r.check_native_tree(&||false).is_ok()){return}
    write.push(read.remove(index));
}

pub(crate) fn capture(data:&Path,projects:&[&Path],writable_project:bool)->Environment{
    let mut vars=std::env::vars_os().filter_map(|(k,v)|Some((k.into_string().ok()?,v.into_string().ok()?)))
        .filter_map(|(k,v)|{
            let k=k.to_ascii_uppercase();
            (allowed(&k)&&!v.contains('\0')).then_some((k,v))
        }).collect::<BTreeMap<_,_>>();
    let home=host_dir(if cfg!(windows){"USERPROFILE"}else{"HOME"});
    let mut protected=projects.iter().map(|p|p.to_path_buf()).collect::<Vec<_>>();
    protected.push(data.canonicalize().unwrap_or_else(|_|data.to_path_buf()));
    let compute=crate::data_paths::agent_data_directory();
    protected.push(compute.canonicalize().unwrap_or(compute));
    if let Ok(exe)=std::env::current_exe().and_then(|p|p.canonicalize()){
        if let Some(parent)=exe.parent(){protected.push(parent.to_path_buf());}
    }
    let mut broad=home.iter().cloned().collect::<Vec<_>>();
    broad.extend(["APPDATA","LOCALAPPDATA","XDG_CONFIG_HOME","XDG_DATA_HOME","XDG_CACHE_HOME"]
        .into_iter().filter_map(host_dir));
    if let Some(home)=&home{
        for name in [".cargo",".gradle",".npm",".m2",".cache",".local",".local/share","Desktop","Documents","Downloads","AppData","Library","Library/Application Support","Library/Caches"]{
            let p=home.join(name);
            broad.push(p.canonicalize().unwrap_or(p));
        }
        for name in [".ssh",".gnupg",".aws",".azure",".kube",".docker",".codex",".agents",".config",".lyra",".local/share/keyrings","AppData/Roaming/Microsoft/Credentials","AppData/Local/Microsoft/Credentials","Library/Keychains",".local/share/lyra-client",".local/share/lyra-ai"]{
            let p=home.join(name);
            protected.push(p.canonicalize().unwrap_or(p));
        }
    }
    for name in ["CARGO_HOME","GRADLE_USER_HOME"]{
        if let Some(p)=host_dir(name){broad.push(p);}
    }
    // Real PATH order; avoid relative entries and broad/private roots.
    // Platform roots are already available, or are added below.
    let mut read=Vec::new();
    let mut write=Vec::new();
    let mut path=Vec::new();
    if let Some(value)=std::env::var_os("PATH"){
        for raw in std::env::split_paths(&value).take(256){
            let Some(p)=existing(&raw)else{continue};
            let in_project=projects.iter().any(|r|crate::path_key(&p).starts_with(crate::path_key(r)));
            if in_project || safe_root(&p,&protected,&broad){
                if let Some(s)=native_text(&p){
                    path.push(s);
                    if !in_project{
                        add(&mut read,&p,&protected,&broad);
                        // Standard install layout: bin executables frequently
                        // load sibling libraries or scripts (e.g. npm). Grant
                        // those directories individually, not the entire
                        // installation parent or arbitrary user home.
                        if p.file_name().is_some_and(|n|n.eq_ignore_ascii_case("bin")){
                            if let Some(prefix)=p.parent(){
                                for name in ["lib","lib64","libexec","share","include"]{
                                    add(&mut read,&prefix.join(name),&protected,&broad);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    for p in ["JAVA_HOME","GOROOT","DOTNET_ROOT","VIRTUAL_ENV","CONDA_PREFIX","NVM_HOME","NVM_SYMLINK",
        "PYENV_ROOT","PNPM_HOME","VCINSTALLDIR","VSINSTALLDIR","WINDOWSSDKDIR","VCTOOLSINSTALLDIR","SDKROOT","RUSTUP_HOME"]{
        if let Some(root)=host_dir(p){add(&mut read,&root,&protected,&broad);}
    }
    #[cfg(windows)]
    for p in ["ProgramFiles","ProgramFiles(x86)","ProgramW6432"]{
        if let Some(root)=host_dir(p){add(&mut read,&root,&protected,&broad);}
    }
    #[cfg(target_os="macos")]
    add(&mut read,Path::new("/Applications"),&protected,&broad);
    // Installed user toolchains and existing dependency stores. Never expose
    // the whole .cargo or .gradle home (these can hold credentials/config).
    if let Some(home)=&home{
        let cargo=host_dir("CARGO_HOME").unwrap_or_else(||home.join(".cargo"));
        let rustup=host_dir("RUSTUP_HOME").unwrap_or_else(||home.join(".rustup"));
        let gradle=host_dir("GRADLE_USER_HOME").unwrap_or_else(||home.join(".gradle"));
        let npm=if cfg!(windows){host_dir("LOCALAPPDATA").unwrap_or_else(||home.clone()).join("npm-cache")}else{home.join(".npm")};
        let caches=[cargo.join("registry"),cargo.join("git"),gradle.join("caches"),
            gradle.join("wrapper/dists"),npm.join("_cacache"),home.join(".m2/repository")];
        for p in [cargo.join("bin"),rustup].iter().chain(caches.iter()){
            add(&mut read,p,&protected,&broad);
        }
        if writable_project{
            // The existing project write grant covers eligible dependency stores, not SDKs, config,
            // arbitrary environment-variable destinations or credential files.
            for p in caches{
                let Some(canonical)=existing(&p)else{continue};
                if crate::path_key(&canonical).starts_with(crate::path_key(home)){
                    promote_cache(&mut read,&mut write,&p);
                }
            }
        }
        // GUI-launched Clients may not have the shell's cargo bin in PATH.
        if let Some(p)=existing(&cargo.join("bin")){
            if safe_root(&p,&protected,&broad){
                if let Some(s)=native_text(&p){if !path.contains(&s){path.push(s);}}
            }
        }
    }
    // Keep platform defaults available even in a minimal GUI environment.
    #[cfg(unix)]
    for s in ["/opt/homebrew/bin","/usr/local/bin","/usr/bin","/bin","/usr/sbin","/sbin"]{
        if !path.iter().any(|p|p==s){path.push(s.to_owned());}
    }
    #[cfg(windows)]
    if let Some(system)=host_dir("SystemRoot"){
        for p in [system.join("System32"),system.join("System32/WindowsPowerShell/v1.0")]{
            if let Some(s)=native_text(&p){if !path.contains(&s){path.push(s);}}
        }
    }
    if let Ok(p)=std::env::join_paths(path.iter().map(Path::new)){
        if let Ok(p)=p.into_string(){vars.insert("PATH".into(),p);}
    }
    // HOME is the original location, not a filesystem grant. Temporary
    // directories remain private to the command. Do not copy caches.
    if let Some(home)=home.as_deref().and_then(native_text){
        vars.insert("HOME".into(),home);
    }
    #[cfg(windows)]
    vars.entry("PATHEXT".into()).or_insert_with(||".COM;.EXE;.BAT;.CMD".into());
    // Retain already granted directory-valued custom tool settings, including
    // owner-authorized additional roots. Do not mount arbitrary *_HOME paths.
    // Keep the existing transport bound and preserve Unix variable spelling.
    for (key,value) in std::env::vars_os().filter_map(|(k,v)|Some((k.into_string().ok()?,v.into_string().ok()?))){
        if vars.len()>=128{break}
        if allowed(&key.to_ascii_uppercase()) || vars.keys().any(|k|k.eq_ignore_ascii_case(&key)){continue}
        if additional_path_variable(&key,&value,projects,&read,&write){
            vars.insert(key,value);
        }
    }
    Environment{vars:vars.into_iter().collect(),read,write}
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn environment_does_not_inherit_secrets_or_loader_hooks(){
        for name in ["OPENAI_API_KEY","LYRA_CLIENT_TOKEN","AWS_SECRET_ACCESS_KEY","SSH_AUTH_SOCK","HTTP_PROXY","LD_PRELOAD","DYLD_INSERT_LIBRARIES","PYTHONPATH","LYRA_MXC_REQUEST"]{assert!(!allowed(name));}
        for name in ["HOME","JAVA_HOME","RUSTUP_HOME","PATHEXT","VCINSTALLDIR"]{assert!(allowed(name));}
    }
    #[cfg(unix)]
    #[test]
    fn only_eligible_existing_cache_is_promoted(){
        let t=tempfile::tempdir().unwrap();
        let cache=t.path().join("cache");
        let other=t.path().join("other");
        std::fs::create_dir(&cache).unwrap();
        std::fs::create_dir(&other).unwrap();
        let alias=t.path().join("alias");
        std::os::unix::fs::symlink(&cache,&alias).unwrap();
        let mut read=vec![cache.canonicalize().unwrap()];
        let mut write=vec![];
        promote_cache(&mut read,&mut write,&other);
        promote_cache(&mut read,&mut write,&alias);
        assert!(write.is_empty());
        promote_cache(&mut read,&mut write,&cache);
        assert!(read.is_empty());
        assert_eq!(write,vec![cache.canonicalize().unwrap()]);
    }
    #[test]
    fn custom_tool_paths_follow_existing_grants_without_creating_new_ones(){
        let t=tempfile::tempdir().unwrap();
        let project=t.path().join("project");
        let tools=t.path().join("tools");
        let cache=t.path().join("cache");
        let outside=t.path().join("outside");
        for p in [&project,&tools,&cache,&outside]{std::fs::create_dir_all(p).unwrap();}
        let project=project.canonicalize().unwrap();
        let tools=tools.canonicalize().unwrap();
        let cache=cache.canonicalize().unwrap();
        let outside=outside.canonicalize().unwrap();
        let projects=[project.as_path()];
        let read=[tools.clone()];
        let write=[cache.clone()];
        let permitted=|key:&str,path:&Path|additional_path_variable(key,path.to_str().unwrap(),&projects,&read,&write);
        assert!(permitted("CUSTOM_SDK_ROOT",&tools));
        assert!(permitted("CUSTOM_CACHE_HOME",&cache));
        assert!(permitted("CUSTOM_BUILD_DIR",&project));
        assert!(!permitted("CUSTOM_SDK_ROOT",&outside));
        assert!(!permitted("CUSTOM_TOKEN_PATH",&tools));
        assert!(!permitted("LYRA_PRIVATE_DIR",&project));
        assert!(!permitted("LD_LIBRARY_PATH",&tools));
        assert!(!additional_path_variable("CUSTOM_CACHE","relative",&projects,&read,&write));
        assert!(!additional_path_variable("CUSTOM_CACHE",outside.to_str().unwrap(),&[],&[],&[]));
    }

    #[test]
    fn root_grants_never_overlap_private_state_or_broad_profile(){
        let t=tempfile::tempdir().unwrap();
        let home=t.path().join("home");
        let private=home.join("private");
        let tools=home.join("tools");
        for p in [&private,&tools]{std::fs::create_dir_all(p).unwrap();}
        let home=home.canonicalize().unwrap();
        let private=private.canonicalize().unwrap();
        let tools=tools.canonicalize().unwrap();
        assert!(!safe_root(&home,std::slice::from_ref(&private),std::slice::from_ref(&home)));
        assert!(!safe_root(&private,std::slice::from_ref(&private),std::slice::from_ref(&home)));
        assert!(safe_root(&tools,&[private],&[home]));
    }
}
