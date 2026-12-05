//! Test-only three-way content reconciliation for disposable Windows stages.
//! Produces a plan, NEVER a filesystem mutation or authorization to mutate.
use std::{collections::{BTreeMap,BTreeSet},io,path::{Component,Path,PathBuf}};

pub(crate) type Snapshot=Vec<(PathBuf,Option<Vec<u8>>)>;

#[derive(Clone,Debug,Eq,PartialEq)]
pub(crate) enum Entry{Directory,File(Vec<u8>)}

#[derive(Clone,Debug,Eq,PartialEq)]
pub(crate) struct Change{
    pub(crate) root:usize,
    pub(crate) path:PathBuf,
    pub(crate) before:Option<Entry>,
    pub(crate) after:Option<Entry>,
}

#[derive(Clone,Debug,Eq,PartialEq)]
struct NamedEntry{path:PathBuf,value:Entry}
type Tree=BTreeMap<PathBuf,NamedEntry>;

fn refused(message:impl Into<String>)->io::Error{
    io::Error::new(io::ErrorKind::InvalidData,message.into())
}

fn key(path:&Path)->io::Result<PathBuf>{
    let mut normalized=PathBuf::new();
    for component in path.components(){
        let Component::Normal(name)=component else{return Err(refused("Non-relative stage manifest path"))};
        let name=name.to_str().ok_or_else(||refused("Non-Unicode stage manifest name"))?;
        if name.is_empty()||name.ends_with(['.',' '])||name.chars().any(|c|c.is_control()||matches!(c,':'|'\\'|'/'|'*'|'?'|'"'|'<'|'>'|'|')){
            return Err(refused("Ambiguous stage manifest name"))
        }
        let stem=name.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
        if matches!(stem.as_str(),"CON"|"PRN"|"AUX"|"NUL"|"CONIN$"|"CONOUT$")
            ||stem.strip_prefix("COM").or_else(||stem.strip_prefix("LPT"))
                .is_some_and(|n|matches!(n,"0"|"1"|"2"|"3"|"4"|"5"|"6"|"7"|"8"|"9"|"¹"|"²"|"³")){
            return Err(refused("Windows device name in stage manifest"))
        }
        normalized.push(name);
    }
    if normalized.as_os_str().is_empty(){return Err(refused("Empty stage manifest path"))}
    // Do not accept explicit dot components hidden by Path::components.
    if path.to_str().unwrap_or("").split(['\\','/']).any(|s|s=="."||s==".."||s.is_empty()){
        return Err(refused("Ambiguous stage manifest path"))
    }
    Ok(crate::path_key(&normalized))
}

fn tree(snapshot:&Snapshot)->io::Result<Tree>{
    if snapshot.len()>256{return Err(refused("Stage manifest object budget exceeded"))}
    let mut bytes=0usize;
    let mut result=Tree::new();
    for (path,data) in snapshot{
        if let Some(data)=data{
            bytes=bytes.checked_add(data.len()).ok_or_else(||refused("Stage byte budget overflow"))?;
            if bytes>4*1024*1024{return Err(refused("Stage manifest byte budget exceeded"))}
        }
        let key=key(path)?;
        let value=data.as_ref().map_or(Entry::Directory,|b|Entry::File(b.clone()));
        if result.insert(key,NamedEntry{path:path.clone(),value}).is_some(){
            return Err(refused("Duplicate or case/normalization-alias stage path"))
        }
    }
    for (k,v) in &result{
        if let Some(parent)=k.parent().filter(|p|!p.as_os_str().is_empty()){
            let Some(parent_entry)=result.get(parent)else{return Err(refused("Stage manifest missing parent"))};
            if parent_entry.value!=Entry::Directory||v.path.parent()!=Some(parent_entry.path.as_path()){
                return Err(refused("Stage manifest parent type or spelling mismatch"))
            }
        }
    }
    Ok(result)
}

fn delta(before:&Tree,after:&Tree)->BTreeSet<PathBuf>{
    before.keys().chain(after.keys()).filter(|k|before.get(*k)!=after.get(*k)).cloned().collect()
}

fn entry(tree:&Tree,key:&Path)->Option<Entry>{tree.get(key).map(|v|v.value.clone())}

// The caller supplies snapshots in the same pinned-root order. A conflict
// in any root rejects the whole plan. Disjoint live changes are retained.
// No application is allowed until root identity, bytes, access policy and
// path confinement are checked again under a safe commit protocol.
pub(crate) fn plan(base:&[Snapshot],stage:&[Snapshot],live:&[Snapshot])->io::Result<Vec<Change>>{
    if base.is_empty()||base.len()>8||base.len()!=stage.len()||base.len()!=live.len(){
        return Err(refused("Stage root mapping mismatch"))
    }
    let mut changes=Vec::new();
    for root in 0..base.len(){
        let b=tree(&base[root])?;
        let s=tree(&stage[root])?;
        let l=tree(&live[root])?;
        // Never reinterpret a case-only or normalization-only rename
        // as a deletion plus creation, even across different snapshots.
        let mut spellings=BTreeMap::<&Path,&Path>::new();
        for (k,v) in b.iter().chain(s.iter()).chain(l.iter()){
            if let Some(previous)=spellings.insert(k.as_path(),v.path.as_path()){
                if previous!=v.path.as_path(){return Err(refused(format!("Stage path spelling conflict in root {root}: {:?}",v.path)))}
            }
        }
        let sd=delta(&b,&s);
        let ld=delta(&b,&l);
        for k in sd{
            // A live edit under a removed directory, or live deletion of
            // an ancestor of a staged edit, is also a conflict.
            if let Some(other)=ld.iter().find(|other|k.starts_with(other.as_path())||other.starts_with(&k)){
                return Err(refused(format!("Concurrent project conflict in root {root}: {k:?} overlaps {other:?}")))
            }
            let before=entry(&b,&k);
            let after=entry(&s,&k);
            if matches!((&before,&after),(Some(Entry::Directory),Some(Entry::File(_)))|(Some(Entry::File(_)),Some(Entry::Directory))){
                return Err(refused("Stage file/directory replacement is not supported"))
            }
            let path=s.get(&k).or_else(||b.get(&k)).expect("delta has a side").path.clone();
            changes.push(Change{root,path,before,after});
        }
    }
    // Deterministic preview order: deepest deletions, shallow directory
    // creates, then file creates/edits. This is NOT a transaction.
    fn order(c:&Change)->(u8,usize,usize,&Path){
        let depth=c.path.components().count();
        let (phase,depth)=match &c.after{
            None=>(0,usize::MAX-depth),
            Some(Entry::Directory)=>(1,depth),
            Some(Entry::File(_))=>(2,depth),
        };
        (phase,depth,c.root,&c.path)
    }
    changes.sort_by(|a,b|order(a).cmp(&order(b)));
    Ok(changes)
}

#[test]
fn windows_appcontainer_foundation_stage_plan_conflicts(){
    fn file(p:&str,v:&str)->(PathBuf,Option<Vec<u8>>){(p.into(),Some(v.as_bytes().to_vec()))}
    fn dir(p:&str)->(PathBuf,Option<Vec<u8>>){(p.into(),None)}
    let base=vec![vec![dir("old"),file("old/data","a"),file("keep","x")],vec![file("other","b")]];
    let stage=vec![vec![dir("new"),file("new/data","a"),file("keep","x")],vec![file("other","B")]];
    let mut live=base.clone();
    live[0][2]=file("keep","user edit");
    let changes=plan(&base,&stage,&live).unwrap();
    assert_eq!(changes.len(),5);
    assert_eq!(changes[0].path,Path::new("old/data"));
    assert_eq!(changes[1].path,Path::new("old"));
    assert_eq!(changes[2].path,Path::new("new"));
    assert!(changes.iter().any(|c|c.root==1&&c.path==Path::new("other")&&c.before==Some(Entry::File(b"b".to_vec()))&&c.after==Some(Entry::File(b"B".to_vec()))));
    assert!(!changes.iter().any(|c|c.path==Path::new("keep")));
    live[0].push(file("old/concurrent","user child"));
    assert!(plan(&base,&stage,&live).unwrap_err().to_string().contains("Concurrent project conflict"));
    live=base.clone();
    live[1][0]=file("other","user edit");
    assert!(plan(&base,&stage,&live).is_err());
    let mut bad=stage.clone();
    bad[0].push(file("KEEP","alias"));
    assert!(plan(&base,&bad,&base).is_err());
    bad=stage.clone();bad[0][2]=file("KEEP","x");
    assert!(plan(&base,&bad,&base).is_err());
    bad=stage.clone();bad[0].push(file("../escape","bad"));
    assert!(plan(&base,&bad,&base).is_err());
    bad=stage.clone();bad[0].push(file("missing/child","bad"));
    assert!(plan(&base,&bad,&base).is_err());
    bad=stage.clone();bad[0][2]=dir("keep");
    assert!(plan(&base,&bad,&base).is_err());
    assert!(plan(&base,&stage[..1],&base).is_err());
}
