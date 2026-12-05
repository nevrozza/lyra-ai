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


// Experiment only: a baseline retains the ordered root identities. The
// caller supplies fresh stage snapshots from a stopped, trusted fixture;
// this does not authenticate a stage or authorize production writeback.
struct EditBaseline{identities:Vec<String>,snapshots:Vec<Snapshot>}
impl EditBaseline{
    fn capture(roots:&[crate::remote_fs::Root])->io::Result<Self>{
        if roots.is_empty()||roots.len()>8{return Err(refused("Invalid baseline root count"))}
        let mut identities=Vec::new();
        let mut snapshots=Vec::new();
        for root in roots{
            let identity=root.identity()?;
            if identities.contains(&identity){return Err(refused("Duplicate baseline root"))}
            let snapshot=root.stage_snapshot_fixture()?;
            tree(&snapshot)?;
            if root.identity()?!=identity{return Err(refused("Baseline root changed"))}
            identities.push(identity);
            snapshots.push(snapshot);
        }
        Ok(Self{identities,snapshots})
    }

    // One existing regular file only. No create/delete, no host fallback
    // for a command, and no claim of an atomic multi-file transaction.
    // backup is a NEW caller-owned path in a private disposable host
    // directory outside the selected roots and stage. Not a recovery API.
    fn apply_single_edit(&self,roots:&[crate::remote_fs::Root],stage:&[Snapshot],backup:&Path,
        check_access:impl Fn()->io::Result<()>)->io::Result<Change>{
        use std::{fs,io::{Read,Seek,SeekFrom,Write}};
        if roots.len()!=self.identities.len(){return Err(refused("Baseline root mapping mismatch"))}
        check_access()?;
        let mut live=Vec::new();
        for (root,identity) in roots.iter().zip(&self.identities){
            if root.identity()?!=*identity{return Err(refused("Baseline root identity mismatch"))}
            live.push(root.stage_snapshot_fixture()?);
        }
        let mut changes=plan(&self.snapshots,stage,&live)?;
        if changes.len()!=1{return Err(refused("Single existing-file edit required"))}
        let change=changes.pop().unwrap();
        let (Some(Entry::File(before)),Some(Entry::File(after)))=(&change.before,&change.after)else{
            return Err(refused("Single existing-file edit required"))
        };
        let root=&roots[change.root];
        // Non-share-delete ancestors and no share-write/delete on the
        // actual target handle. Do not truncate before comparison.
        let mut pinned=root.pin_existing_write_fixture(&change.path)?;
        let read_bytes=|file:&mut fs::File|->io::Result<Vec<u8>>{
            file.seek(SeekFrom::Start(0))?;
            let mut bytes=Vec::new();
            file.take(4*1024*1024+1).read_to_end(&mut bytes)?;
            if bytes.len()>4*1024*1024{return Err(refused("Single edit byte limit exceeded"))}
            Ok(bytes)
        };
        if read_bytes(&mut pinned.file)?!=*before{return Err(refused("Concurrent file content changed before write"))}
        if root.identity()?!=self.identities[change.root]{return Err(refused("Baseline root identity mismatch"))}
        check_access()?;
        // Save expected bytes BEFORE the first mutation. The record is
        // intentionally retained on success AND error for this experiment.
        // File sync is not a guarantee of journal-directory durability
        // on power loss; no automatic recovery from this record exists.
        let record=serde_json::to_vec(&serde_json::json!({
            "version":1,"root_identity":&self.identities[change.root],
            "relative":&change.path,"before":before,"after":after,
        })).map_err(io::Error::other)?;
        let mut saved=fs::OpenOptions::new().write(true).create_new(true).open(backup)?;
        saved.write_all(&record)?;
        saved.sync_all()?;
        drop(saved);
        check_access()?;
        if root.identity()?!=self.identities[change.root]{return Err(refused("Baseline root identity mismatch"))}
        if read_bytes(&mut pinned.file)?!=*before{return Err(refused("Concurrent file content changed before write"))}
        let write_verified=|file:&mut fs::File,data:&[u8]|->io::Result<()>{
            file.seek(SeekFrom::Start(0))?;
            file.write_all(data)?;
            file.set_len(data.len() as u64)?;
            file.sync_all()?;
            if read_bytes(file)?!=data{return Err(refused("Single edit verification failed"))}
            Ok(())
        };
        if let Err(error)=write_verified(&mut pinned.file,after){
            // Best effort only, while retaining the same pinned handle.
            // If rollback itself fails, preserve the record and surface
            // uncertainty; never silently report a successful edit.
            let restored=write_verified(&mut pinned.file,before);
            return Err(io::Error::other(format!("Single edit failed: {error}; rollback: {restored:?}; backup retained")))
        }
        Ok(change)
    }
}

#[test]
fn windows_appcontainer_foundation_stage_single_edit(){
    use std::{fs,path::Path};
    use crate::{remote_fs::Root,windows_acl_recovery as recovery};
    let temp=tempfile::tempdir().unwrap();
    let first=temp.path().join("first");
    let second=temp.path().join("second");
    let journal=temp.path().join("host-private");
    for dir in [&first,&second,&journal]{fs::create_dir(dir).unwrap();}
    fs::create_dir(first.join("nested")).unwrap();
    let target=first.join("nested/data.txt");
    let independent=second.join("keep.txt");
    fs::write(&target,b"original long text").unwrap();
    fs::write(&independent,b"second").unwrap();
    let roots=[Root::capture(&first.canonicalize().unwrap()).unwrap(),Root::capture(&second.canonicalize().unwrap()).unwrap()];
    let baseline=EditBaseline::capture(&roots).unwrap();
    let mut stage=baseline.snapshots.clone();
    stage[0].iter_mut().find(|(p,_)|p==Path::new("nested/data.txt")).unwrap().1=Some(b"short".to_vec());
    let acl=recovery::fixture_object_snapshot(&target).unwrap();
    let backup=journal.join("edit.json");
    // Root order is not interchangeable.
    let swapped=[roots[1].duplicate(&second.canonicalize().unwrap()).unwrap(),
        roots[0].duplicate(&first.canonicalize().unwrap()).unwrap()];
    assert!(baseline.apply_single_edit(&swapped,&stage,&backup,||Ok(())).is_err());
    let mut many=stage.clone();
    many[1][0].1=Some(b"other edit".to_vec());
    assert!(baseline.apply_single_edit(&roots,&many,&backup,||Ok(())).is_err());
    assert!(baseline.apply_single_edit(&roots,&stage,&backup,||Err(refused("policy denied"))).is_err());
    assert!(!backup.exists());
    fs::write(&target,b"concurrent edit").unwrap();
    assert!(baseline.apply_single_edit(&roots,&stage,&backup,||Ok(())).is_err());
    assert_eq!(fs::read(&target).unwrap(),b"concurrent edit");
    assert!(!backup.exists());
    fs::write(&target,b"original long text").unwrap();
    // An already-open writer prevents acquiring the guarded handle.
    let writer=fs::OpenOptions::new().write(true).open(&target).unwrap();
    assert!(baseline.apply_single_edit(&roots,&stage,&backup,||Ok(())).is_err());
    assert!(!backup.exists());
    drop(writer);
    // A preexisting backup must never be overwritten.
    fs::write(&backup,b"prior record").unwrap();
    assert!(baseline.apply_single_edit(&roots,&stage,&backup,||Ok(())).is_err());
    assert_eq!(fs::read(&backup).unwrap(),b"prior record");
    assert_eq!(fs::read(&target).unwrap(),b"original long text");
    fs::remove_file(&backup).unwrap();
    // Revoke access after writing the record but before touching bytes.
    let checks=std::cell::Cell::new(0);
    assert!(baseline.apply_single_edit(&roots,&stage,&backup,||{
        checks.set(checks.get()+1);
        if checks.get()==3{Err(refused("policy revoked"))}else{Ok(())}
    }).is_err());
    assert_eq!(checks.get(),3);
    assert!(backup.exists());
    assert_eq!(fs::read(&target).unwrap(),b"original long text");
    fs::remove_file(&backup).unwrap();
    // Unrelated live changes in the other root survive a real writeback.
    fs::write(&independent,b"user edit").unwrap();
    let change=baseline.apply_single_edit(&roots,&stage,&backup,||Ok(())).unwrap();
    assert_eq!(change.root,0);
    assert_eq!(fs::read(&target).unwrap(),b"short");
    assert_eq!(fs::read(&independent).unwrap(),b"user edit");
    assert_eq!(recovery::fixture_object_snapshot(&target).unwrap(),acl);
    let saved:serde_json::Value=serde_json::from_slice(&fs::read(&backup).unwrap()).unwrap();
    assert_eq!(saved["before"],serde_json::json!(b"original long text".as_slice()));
    assert_eq!(saved["after"],serde_json::json!(b"short".as_slice()));
    assert!(baseline.apply_single_edit(&roots,&stage,&journal.join("replay.json"),||Ok(())).is_err());
    assert!(!journal.join("replay.json").exists());
    assert_eq!(fs::read(&target).unwrap(),b"short");
}
