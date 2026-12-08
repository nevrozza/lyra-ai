//! Bounded, read-only source discovery. All enumeration and file opens use
//! the pinned remote root. Search never records a mutation/read receipt.
use crate::remote_fs::Root;
use serde_json::{Value,json};
use std::{collections::VecDeque,io::{self,Read},path::Path,time::{Duration,Instant}};

const MAX_DIRS:usize=256;
const MAX_ENTRIES:usize=4000;
const MAX_FILE_BYTES:u64=512*1024;
const MAX_SCAN_BYTES:u64=16*1024*1024;
const MAX_RESULT_BYTES:usize=48*1024;
const MAX_DEPTH:usize=32;

#[derive(Clone,Copy)]
pub enum Query<'a>{Literal{needle:&'a str,case_sensitive:bool},Glob(&'a str)}

fn valid_component(s:&str)->bool{
    !s.is_empty()&&s!="."&&s!=".."&&!s.eq_ignore_ascii_case(".git")&&s.len()<=1024&&
        !s.contains(['/', '\\', ':'])&&!s.chars().any(char::is_control)&&
        (!cfg!(windows)||!s.ends_with(['.',' ']))
}
fn valid_directory(s:&str)->bool{s=="."||s.len()<=1024&&s.split('/').all(valid_component)}
pub fn valid_literal(s:&str)->bool{
    !s.trim().is_empty()&&s.len()<=256&&!s.chars().any(char::is_control)
}
pub fn valid_pattern(s:&str)->bool{
    !s.is_empty()&&s.len()<=256&&s.split('/').all(valid_component)&&!s.contains(['[',']','{','}'])
}
fn wildcard_segment(pattern:&str,name:&str)->bool{
    let p:Vec<char>=pattern.chars().collect();
    let n:Vec<char>=name.chars().collect();
    let(mut i,mut j,mut matched)=(0,0,0);
    let mut star=None;
    while j<n.len(){
        if i<p.len()&&(p[i]=='?'||p[i]==n[j])&&p[i]!='*'{i+=1;j+=1;}
        else if i<p.len()&&p[i]=='*'{star=Some(i);i+=1;matched=j;}
        else if let Some(s)=star{matched+=1;j=matched;i=s+1;}
        else{return false}
    }
    p[i..].iter().all(|c|*c=='*')
}
fn path_matches(pattern:&str,relative:&str)->bool{
    if !pattern.contains('/'){return wildcard_segment(pattern,relative.rsplit('/').next().unwrap_or(relative))}
    let parts:Vec<&str>=relative.split('/').collect();
    let mut dp=vec![false;parts.len()+1];dp[0]=true;
    for segment in pattern.split('/'){
        let mut next=vec![false;dp.len()];
        if segment=="**"{
            next[0]=dp[0];
            for j in 1..next.len(){next[j]=dp[j]||next[j-1];}
        }else{
            for j in 1..next.len(){next[j]=dp[j-1]&&wildcard_segment(segment,parts[j-1]);}
        }
        dp=next;
    }
    dp[parts.len()]
}
fn join(dir:&str,name:&str)->String{if dir=="."{name.to_owned()}else{format!("{dir}/{name}")}}
fn snippet(line:&str,at:usize)->(&str,bool){
    let start=line.floor_char_boundary(at.saturating_sub(80));
    let end=line.floor_char_boundary(line.len().min(start+400));
    (&line[start..end],start!=0||end!=line.len())
}
fn push_result(results:&mut Vec<Value>, bytes:&mut usize,row:Value,limit:usize)->io::Result<bool>{
    let size=serde_json::to_vec(&row)?.len()+1;
    if results.len()>=limit||bytes.saturating_add(size)>MAX_RESULT_BYTES{return Ok(false)}
    *bytes+=size;results.push(row);Ok(true)
}

pub fn search(root:&Root,directory:&str,prefix:&str,query:Query<'_>,limit:usize,check:impl Fn()->io::Result<()>)->io::Result<Value>{
    if !valid_directory(directory)||!(1..=100).contains(&limit)||
        !match query{Query::Literal{needle,..}=>valid_literal(needle),Query::Glob(pattern)=>valid_pattern(pattern)}{
        return Err(io::Error::other("Invalid source search scope or query"))
    }
    check()?;root.check()?;
    // A missing starting directory is a rejection, not an empty match set.
    let first=root.list((directory!=".").then(||Path::new(directory)))?;
    let deadline=Instant::now()+Duration::from_secs(5);
    let mut pending=VecDeque::from([(directory.to_owned(),0usize,Some(first))]);
    let mut results=Vec::new();
    let(mut dirs,mut entries,mut unreadable,mut skipped_binary,mut skipped_large,mut skipped_aliases)=(0usize,0usize,0usize,0usize,0usize,0usize);
    let(mut scanned_bytes,mut result_bytes)=(0u64,0usize);
    let mut truncated=false;
    let folded=match query{Query::Literal{needle,case_sensitive:false}=>Some(needle.to_ascii_lowercase()),_=>None};
    'walk:while let Some((dir,depth,listing))=pending.pop_front(){
        check()?;
        if dirs>=MAX_DIRS||Instant::now()>=deadline{truncated=true;break}
        dirs+=1;
        let listing=match listing{
            Some(value)=>value,
            None=>match root.list(Some(Path::new(&dir))){
                Ok(value)=>value,
                Err(_)=>{unreadable+=1;truncated=true;continue}
            }
        };
        if listing["truncated"]==true{truncated=true;}
        let Some(items)=listing["entries"].as_array()else{return Err(io::Error::other("Invalid guarded directory listing"))};
        let mut items:Vec<_>=items.iter().collect();
        items.sort_by(|a,b|a["name"].as_str().cmp(&b["name"].as_str()));
        for item in items{
            if entries>=MAX_ENTRIES||Instant::now()>=deadline{truncated=true;break 'walk}
            entries+=1;
            check()?;
            let Some(name)=item["name"].as_str()else{continue};
            if !valid_component(name){skipped_aliases+=1;continue}
            let path=join(&dir,name);
            if path.len()>1024{truncated=true;continue}
            match item["type"].as_str(){
                Some("directory")=>{
                    if depth<MAX_DEPTH&&pending.len()+dirs<MAX_DIRS{pending.push_back((path,depth+1,None));}
                    else{truncated=true;}
                }
                Some("file")=>{
                    let display=format!("{prefix}{path}");
                    match query{
                        Query::Glob(pattern)=>{
                            let relative=if directory=="."{path.as_str()}else{path.strip_prefix(directory).and_then(|s|s.strip_prefix('/')).unwrap_or(&path)};
                            if path_matches(pattern,relative){
                                // Open the file through the guard before reporting
                                // it, excluding hardlinks/reparse/special files.
                                if root.open_read(Path::new(&path)).is_err(){unreadable+=1;truncated=true;continue}
                                if !push_result(&mut results,&mut result_bytes,json!({"path":display}),limit)?{truncated=true;break 'walk}
                            }
                        }
                        Query::Literal{needle,case_sensitive}=>{
                            let file=match root.open_read(Path::new(&path)){
                                Ok((_,file))=>file,
                                Err(_)=>{unreadable+=1;truncated=true;continue}
                            };
                            let size=match file.metadata(){Ok(m)=>m.len(),Err(_)=>{unreadable+=1;truncated=true;continue}};
                            if size>MAX_FILE_BYTES{skipped_large+=1;continue}
                            let remaining=MAX_SCAN_BYTES.saturating_sub(scanned_bytes);
                            if size>remaining{truncated=true;break 'walk}
                            let mut bytes=Vec::new();
                            if file.take(MAX_FILE_BYTES.min(remaining)+1).read_to_end(&mut bytes).is_err(){unreadable+=1;truncated=true;continue}
                            scanned_bytes=scanned_bytes.saturating_add(bytes.len() as u64);
                            if bytes.len() as u64>MAX_FILE_BYTES{skipped_large+=1;continue}
                            if scanned_bytes>MAX_SCAN_BYTES{truncated=true;break 'walk}
                            let source=match std::str::from_utf8(&bytes){
                                Ok(s) if !s.contains('\0')=>s,
                                _=>{skipped_binary+=1;continue}
                            };
                            for (i,line) in source.lines().enumerate(){
                                if i%128==0{check()?;if Instant::now()>=deadline{truncated=true;break 'walk}}
                                let found=if case_sensitive{line.find(needle)}else{line.to_ascii_lowercase().find(folded.as_deref().expect("folded literal"))};
                                if let Some(at)=found{
                                    let (text,clipped)=snippet(line,at);
                                    if !push_result(&mut results,&mut result_bytes,json!({"path":display,"line":i+1,"text":text,"clipped":clipped}),limit)?{truncated=true;break 'walk}
                                }
                            }
                        }
                    }
                }
                _=>skipped_aliases+=1,
            }
        }
    }
    root.check()?;check()?;
    Ok(json!({"matches":results,"truncated":truncated,"scanned_entries":entries,"scanned_directories":dirs,
        "scanned_bytes":scanned_bytes,"skipped_large_files":skipped_large,"skipped_binary_files":skipped_binary,
        "skipped_aliases_or_metadata":skipped_aliases,"unreadable_entries":unreadable,
        "note":"Bounded discovery only; skipped files are not searched. Read actual source before editing."}))
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn glob_matches_names_and_recursive_paths(){
        for (pattern,path,expected) in [
            ("*.rs","a/b.rs",true),("*.rs","a/b.ts",false),("**/*.rs","lib.rs",true),
            ("**/*.rs","src/lib.rs",true),("src/*.rs","src/deep/lib.rs",false),
            ("src/**/test?.rs","src/test1.rs",true),("src/**/test?.rs","src/a/b/test2.rs",true),
            ("a?","ab",true),("a?","abc",false),("*.rs","literal*.rs",true)
        ]{assert_eq!(path_matches(pattern,path),expected,"{pattern} {path}");}
    }
    #[test]
    fn guarded_search_is_bounded_and_excludes_git_and_binary(){
        let d=tempfile::tempdir().unwrap();
        let path=d.path().canonicalize().unwrap();
        std::fs::create_dir(path.join("src")).unwrap();
        std::fs::create_dir(path.join(".git")).unwrap();
        std::fs::write(path.join("src/a.rs"),"One\nneedle\nNEEDLE\n").unwrap();
        std::fs::write(path.join("src/b.rs"),"needle").unwrap();
        std::fs::write(path.join(".git/config"),"needle").unwrap();
        std::fs::write(path.join("binary"),b"\0needle").unwrap();
        let root=Root::capture(&path).unwrap();
        let result=search(&root,".","primary/",Query::Literal{needle:"needle",case_sensitive:false},10,||Ok(())).unwrap();
        let matches=result["matches"].as_array().unwrap();
        assert_eq!(matches.len(),3);
        assert!(matches.iter().all(|m|m["path"].as_str().unwrap().starts_with("primary/src/")));
        assert_eq!(result["skipped_binary_files"],1);
        let limited=search(&root,"src","",Query::Glob("*.rs"),1,||Ok(())).unwrap();
        assert_eq!(limited["matches"].as_array().unwrap().len(),1);assert_eq!(limited["truncated"],true);
        assert!(search(&root,"../outside","",Query::Glob("*"),1,||Ok(())).is_err());
        assert!(search(&root,"missing","",Query::Glob("*"),1,||Ok(())).is_err());
        assert!(search(&root,".","",Query::Glob("*"),1,||Err(io::Error::other("stopped"))).is_err());
    }
    #[cfg(unix)]
    #[test]
    fn search_never_follows_external_aliases(){
        let d=tempfile::tempdir().unwrap();
        let outside=tempfile::tempdir().unwrap();
        let path=d.path().canonicalize().unwrap();
        std::fs::write(outside.path().join("secret"),"needle").unwrap();
        std::os::unix::fs::symlink(outside.path(),path.join("linked")).unwrap();
        let root=Root::capture(&path).unwrap();
        let result=search(&root,".","",Query::Literal{needle:"needle",case_sensitive:true},10,||Ok(())).unwrap();
        assert_eq!(result["matches"].as_array().unwrap().len(),0);
    }
}
