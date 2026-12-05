//! Test-only three-way content reconciliation for disposable Windows stages.
//! Produces a plan, NEVER a filesystem mutation or authorization to mutate.
use std::{collections::{BTreeMap,BTreeSet},io,path::{Component,Path,PathBuf}};

pub(crate) type Snapshot=Vec<(PathBuf,Option<Vec<u8>>)>;

#[derive(Clone,Debug,Eq,PartialEq,serde::Serialize,serde::Deserialize)]
pub(crate) enum Entry{Directory,File(Vec<u8>)}

#[derive(Clone,Debug,Eq,PartialEq,serde::Serialize,serde::Deserialize)]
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
const MAX_EDIT_BYTES:usize=4*1024*1024;
const MAX_EDIT_RECORD:u64=34*1024*1024;
#[derive(serde::Serialize,serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct EditRecord{
    version:u32,
    root_identity:String,
    file_identity:crate::windows_acl_recovery::Identity,
    relative:PathBuf,
    before:Vec<u8>,
    after:Vec<u8>,
}
fn read_edit_bytes(file:&mut std::fs::File)->io::Result<Vec<u8>>{
    use std::io::{Read,Seek,SeekFrom};
    file.seek(SeekFrom::Start(0))?;
    let mut bytes=Vec::new();
    file.take(MAX_EDIT_BYTES as u64+1).read_to_end(&mut bytes)?;
    if bytes.len()>MAX_EDIT_BYTES{return Err(refused("Single edit byte limit exceeded"))}
    Ok(bytes)
}
fn write_edit_bytes(file:&mut std::fs::File,data:&[u8],after_data:impl FnOnce())->io::Result<()>{
    use std::io::{Seek,SeekFrom,Write};
    file.seek(SeekFrom::Start(0))?;
    file.write_all(data)?;
    file.sync_all()?;
    // The test can terminate the actual writer here, before truncation.
    // The complete write-ahead record is already published and locked.
    after_data();
    file.set_len(data.len() as u64)?;
    file.sync_all()?;
    if read_edit_bytes(file)?!=data{return Err(refused("Single edit verification failed"))}
    Ok(())
}
#[derive(Debug,PartialEq,Eq)]
enum EditRecovery{Original,Applied,NeedsApproval,Restored}
// Conservative reconciliation, never an unconditional replay or rollback.
// Only a known intermediate of a shortening edit can be offered for
// explicit recovery. Equal bytes cannot prove that nobody edited them
// after the crash. Unknown bytes are not touched, even with approval.
fn recover_single_edit(root:&crate::remote_fs::Root,backup:&Path,approve_partial:bool,
    check_access:impl Fn()->io::Result<()>)->io::Result<EditRecovery>{
    use std::io::Read;
    use crate::windows_acl_recovery as recovery;
    let lock=recovery::JournalLock::acquire(backup)?;
    let mut record_file=recovery::open_journal(&lock.path)?;
    let mut encoded=Vec::new();
    (&mut record_file).take(MAX_EDIT_RECORD+1).read_to_end(&mut encoded)?;
    if encoded.len() as u64>MAX_EDIT_RECORD{return Err(refused("Oversized edit journal"))}
    let record:EditRecord=serde_json::from_slice(&encoded).map_err(io::Error::other)?;
    if record.version!=2||record.before.len()>MAX_EDIT_BYTES||record.after.len()>MAX_EDIT_BYTES||
        record.before==record.after{return Err(refused("Invalid edit recovery record"))}
    key(&record.relative)?;
    check_access()?;
    if root.identity()?!=record.root_identity{return Err(refused("Recovery root identity mismatch"))}
    let mut pinned=root.pin_existing_write_fixture(&record.relative)?;
    if recovery::identity(&pinned.file)?!=record.file_identity{return Err(refused("Recovery file identity mismatch"))}
    let current=read_edit_bytes(&mut pinned.file)?;
    if current==record.before{return Ok(EditRecovery::Original)}
    if current==record.after{return Ok(EditRecovery::Applied)}
    // The fixture's write-before-truncate checkpoint. Anything else,
    // including an interrupted write_all or unrelated edit, is uncertain.
    let mut intermediate=record.before.clone();
    if record.after.len()>=intermediate.len(){return Err(refused("Recovery conflict: unknown file contents; backup retained"))}
    intermediate[..record.after.len()].copy_from_slice(&record.after);
    if current!=intermediate{return Err(refused("Recovery conflict: unknown file contents; backup retained"))}
    if !approve_partial{return Ok(EditRecovery::NeedsApproval)}
    check_access()?;
    if root.identity()?!=record.root_identity||recovery::identity(&pinned.file)?!=record.file_identity||
        read_edit_bytes(&mut pinned.file)?!=current{
        return Err(refused("Recovery target changed; backup retained"))
    }
    write_edit_bytes(&mut pinned.file,&record.before,||{})?;
    // Keep the record for inspection; no automatic removal or scanning.
    Ok(EditRecovery::Restored)
}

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
    // directory outside the selected roots and stage.
    fn apply_single_edit(&self,roots:&[crate::remote_fs::Root],stage:&[Snapshot],backup:&Path,
        check_access:impl Fn()->io::Result<()>)->io::Result<Change>{
        self.apply_single_edit_with(roots,stage,backup,check_access,||{})
    }
    fn apply_single_edit_with(&self,roots:&[crate::remote_fs::Root],stage:&[Snapshot],backup:&Path,
        check_access:impl Fn()->io::Result<()>,after_data:impl FnOnce())->io::Result<Change>{
        use crate::windows_acl_recovery as recovery;
        if roots.len()!=self.identities.len(){return Err(refused("Baseline root mapping mismatch"))}
        check_access()?;
        let lock=recovery::JournalLock::acquire(backup)?;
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
        if read_edit_bytes(&mut pinned.file)?!=*before{return Err(refused("Concurrent file content changed before write"))}
        if root.identity()?!=self.identities[change.root]{return Err(refused("Baseline root identity mismatch"))}
        check_access()?;
        let identity=recovery::identity(&pinned.file)?;
        let record=EditRecord{
            version:2,root_identity:self.identities[change.root].clone(),file_identity:identity,
            relative:change.path.clone(),before:before.clone(),after:after.clone(),
        };
        let encoded=serde_json::to_vec(&record).map_err(io::Error::other)?;
        if encoded.len() as u64>MAX_EDIT_RECORD{return Err(refused("Oversized edit journal"))}
        // Publish a complete flushed record without replacing an old one.
        // Keep the sidecar lock throughout the data mutation.
        lock.publish(&encoded)?;
        check_access()?;
        if root.identity()?!=self.identities[change.root]||recovery::identity(&pinned.file)?!=record.file_identity{
            return Err(refused("Baseline object identity mismatch"))
        }
        if read_edit_bytes(&mut pinned.file)?!=*before{return Err(refused("Concurrent file content changed before write"))}
        if let Err(error)=write_edit_bytes(&mut pinned.file,after,after_data){
            let restored=write_edit_bytes(&mut pinned.file,before,||{});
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
    assert_eq!(recover_single_edit(&roots[0],&backup,false,||Ok(())).unwrap(),EditRecovery::Original);
    fs::remove_file(&backup).unwrap();
    // Unrelated live changes in the other root survive a real writeback.
    fs::write(&independent,b"user edit").unwrap();
    let change=baseline.apply_single_edit(&roots,&stage,&backup,||Ok(())).unwrap();
    assert_eq!(change.root,0);
    assert_eq!(fs::read(&target).unwrap(),b"short");
    assert_eq!(fs::read(&independent).unwrap(),b"user edit");
    assert_eq!(recover_single_edit(&roots[0],&backup,true,||Ok(())).unwrap(),EditRecovery::Applied);
    assert_eq!(recovery::fixture_object_snapshot(&target).unwrap(),acl);
    let saved:serde_json::Value=serde_json::from_slice(&fs::read(&backup).unwrap()).unwrap();
    assert_eq!(saved["before"],serde_json::json!(b"original long text".as_slice()));
    assert_eq!(saved["after"],serde_json::json!(b"short".as_slice()));
    assert!(baseline.apply_single_edit(&roots,&stage,&journal.join("replay.json"),||Ok(())).is_err());
    assert!(!journal.join("replay.json").exists());
    assert_eq!(fs::read(&target).unwrap(),b"short");
}


#[test]
#[ignore="fixed writer child exits without unwinding at a published edit checkpoint"]
fn windows_stage_edit_crash_child(){
    use crate::remote_fs::Root;
    let root=PathBuf::from(std::env::var_os("LYRA_EDIT_ROOT").unwrap());
    let backup=PathBuf::from(std::env::var_os("LYRA_EDIT_JOURNAL").unwrap());
    let roots=[Root::capture(&root.canonicalize().unwrap()).unwrap()];
    let baseline=EditBaseline::capture(&roots).unwrap();
    let mut stage=baseline.snapshots.clone();
    stage[0].iter_mut().find(|(p,_)|p==Path::new("data.txt")).unwrap().1=Some(b"short".to_vec());
    baseline.apply_single_edit_with(&roots,&stage,&backup,||Ok(()),||std::process::exit(73)).unwrap();
    panic!("crash checkpoint was not reached");
}

#[test]
fn windows_appcontainer_foundation_stage_edit_crash_recovery(){
    use std::{fs,process::Command};
    use crate::{remote_fs::Root,windows_acl_recovery as recovery};
    let temp=tempfile::tempdir().unwrap();
    let project=temp.path().join("project");
    let private=temp.path().join("private");
    let other=temp.path().join("other");
    for dir in [&project,&private,&other]{fs::create_dir(dir).unwrap();}
    let file=project.join("data.txt");
    let backup=private.join("edit.json");
    let before=b"original long text";
    let partial=b"shortnal long text";
    fs::write(&file,before).unwrap();
    fs::write(other.join("data.txt"),partial).unwrap();
    let root=Root::capture(&project.canonicalize().unwrap()).unwrap();
    let wrong=Root::capture(&other.canonicalize().unwrap()).unwrap();
    let acl=recovery::fixture_object_snapshot(&file).unwrap();
    let result=Command::new(std::env::current_exe().unwrap())
        .args(["--ignored","--exact","windows_stage_plan::windows_stage_edit_crash_child","--test-threads=1","--nocapture"])
        .env("LYRA_EDIT_ROOT",&project).env("LYRA_EDIT_JOURNAL",&backup).output().unwrap();
    assert_eq!(result.status.code(),Some(73),"writer checkpoint: {}; {}",
        String::from_utf8_lossy(&result.stdout),String::from_utf8_lossy(&result.stderr));
    assert_eq!(fs::read(&file).unwrap(),partial);
    let journal=fs::read(&backup).unwrap();
    assert_eq!(recover_single_edit(&root,&backup,false,||Ok(())).unwrap(),EditRecovery::NeedsApproval);
    assert_eq!(fs::read(&file).unwrap(),partial);
    assert!(recover_single_edit(&wrong,&backup,true,||Ok(())).is_err());
    let lock=recovery::JournalLock::acquire(&backup).unwrap();
    assert!(recover_single_edit(&root,&backup,true,||Ok(())).is_err());
    drop(lock);
    assert!(recover_single_edit(&root,&backup,true,||Err(refused("access denied"))).is_err());
    let checks=std::cell::Cell::new(0);
    assert!(recover_single_edit(&root,&backup,true,||{
        checks.set(checks.get()+1);
        if checks.get()==2{Err(refused("access revoked"))}else{Ok(())}
    }).is_err());
    assert_eq!(checks.get(),2);
    assert_eq!(fs::read(&file).unwrap(),partial);
    // An actual user edit must not be overwritten even when recovery
    // was requested. A replacement with identical bytes is also refused.
    fs::write(&file,b"user edited after crash").unwrap();
    assert!(recover_single_edit(&root,&backup,true,||Ok(())).is_err());
    assert_eq!(fs::read(&file).unwrap(),b"user edited after crash");
    fs::write(&file,partial).unwrap();
    let moved=project.join("saved-original.txt");
    fs::rename(&file,&moved).unwrap();
    fs::write(&file,partial).unwrap();
    assert!(recover_single_edit(&root,&backup,true,||Ok(())).is_err());
    assert_eq!(fs::read(&file).unwrap(),partial);
    fs::remove_file(&file).unwrap();
    fs::rename(&moved,&file).unwrap();
    assert_eq!(recover_single_edit(&root,&backup,true,||Ok(())).unwrap(),EditRecovery::Restored);
    assert_eq!(fs::read(&file).unwrap(),before);
    assert_eq!(recover_single_edit(&root,&backup,true,||Ok(())).unwrap(),EditRecovery::Original);
    assert_eq!(fs::read(&backup).unwrap(),journal);
    assert_eq!(fs::read(other.join("data.txt")).unwrap(),partial);
    assert_eq!(recovery::fixture_object_snapshot(&file).unwrap(),acl);
}


// Batch fixture: a single published manifest covers every intended
// existing-file edit. All target handles are retained before any write.
// This is NOT a filesystem transaction, nor a production authorization.
const MAX_BATCH_FILES:usize=16;
const MAX_BATCH_BYTES:usize=8*1024*1024;

#[derive(serde::Serialize,serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchRecord{
    version:u32,
    roots:Vec<String>,
    edits:Vec<EditRecord>,
}
fn validate_batch(record:&BatchRecord)->io::Result<()>{
    if record.version!=1||record.roots.is_empty()||record.roots.len()>8||
        record.edits.is_empty()||record.edits.len()>MAX_BATCH_FILES{
        return Err(refused("Invalid batch manifest bounds"))
    }
    let mut total=0usize;
    for (i,edit) in record.edits.iter().enumerate(){
        let path=key(&edit.relative)?;
        if edit.version!=2||!record.roots.contains(&edit.root_identity)||
            edit.before.len()>MAX_EDIT_BYTES||edit.after.len()>MAX_EDIT_BYTES||edit.before==edit.after{
            return Err(refused("Invalid batch edit record"))
        }
        total=total.checked_add(edit.before.len()).and_then(|n|n.checked_add(edit.after.len()))
            .ok_or_else(||refused("Batch byte budget overflow"))?;
        if total>MAX_BATCH_BYTES{return Err(refused("Batch byte budget exceeded"))}
        for previous in &record.edits[..i]{
            if previous.file_identity==edit.file_identity||
                (previous.root_identity==edit.root_identity&&key(&previous.relative)?==path){
                return Err(refused("Duplicate batch target"))
            }
        }
    }
    for (i,root) in record.roots.iter().enumerate(){
        if record.roots[..i].contains(root){return Err(refused("Duplicate batch root"))}
    }
    Ok(())
}

impl EditBaseline{
    fn apply_batch(&self,roots:&[crate::remote_fs::Root],stage:&[Snapshot],backup:&Path,
        check_access:impl Fn()->io::Result<()>)->io::Result<Vec<Change>>{
        self.apply_batch_with(roots,stage,backup,check_access,|_|{})
    }
    fn apply_batch_with(&self,roots:&[crate::remote_fs::Root],stage:&[Snapshot],backup:&Path,
        check_access:impl Fn()->io::Result<()>,after_edit:impl Fn(usize))->io::Result<Vec<Change>>{
        use crate::windows_acl_recovery as recovery;
        if roots.len()!=self.identities.len(){return Err(refused("Baseline root mapping mismatch"))}
        check_access()?;
        let lock=recovery::JournalLock::acquire(backup)?;
        let mut live=Vec::new();
        for (root,identity) in roots.iter().zip(&self.identities){
            if root.identity()?!=*identity{return Err(refused("Baseline root identity mismatch"))}
            live.push(root.stage_snapshot_fixture()?);
        }
        let changes=plan(&self.snapshots,stage,&live)?;
        if changes.is_empty()||changes.len()>MAX_BATCH_FILES{return Err(refused("Invalid batch change count"))}
        // No mixed create/delete/type-change plans. Reject the entire
        // plan before even acquiring write handles.
        let mut total=0usize;
        for change in &changes{
            let (Some(Entry::File(before)),Some(Entry::File(after)))=(&change.before,&change.after)else{
                return Err(refused("Batch accepts existing-file edits only"))
            };
            total=total.checked_add(before.len()).and_then(|n|n.checked_add(after.len()))
                .ok_or_else(||refused("Batch byte budget overflow"))?;
            if total>MAX_BATCH_BYTES{return Err(refused("Batch byte budget exceeded"))}
        }
        let mut pinned=Vec::new();
        let mut edits=Vec::new();
        for change in &changes{
            let root=&roots[change.root];
            let (Some(Entry::File(before)),Some(Entry::File(after)))=(&change.before,&change.after)else{unreachable!()};
            let mut handle=root.pin_existing_write_fixture(&change.path)?;
            if root.identity()?!=self.identities[change.root]||read_edit_bytes(&mut handle.file)?!=*before{
                return Err(refused("Batch target changed during admission"))
            }
            edits.push(EditRecord{version:2,root_identity:self.identities[change.root].clone(),
                file_identity:recovery::identity(&handle.file)?,relative:change.path.clone(),
                before:before.clone(),after:after.clone()});
            pinned.push(handle);
        }
        let record=BatchRecord{version:1,roots:self.identities.clone(),edits};
        validate_batch(&record)?;
        let encoded=serde_json::to_vec(&record).map_err(io::Error::other)?;
        if encoded.len() as u64>MAX_EDIT_RECORD{return Err(refused("Oversized batch journal"))}
        check_access()?;
        lock.publish(&encoded)?;
        // Recheck every target after journal publication, before the
        // first write, while all target handles are retained.
        let verify=|index:usize,file:&mut std::fs::File|->io::Result<()>{
            let edit=&record.edits[index];
            if roots[changes[index].root].identity()?!=edit.root_identity||
                recovery::identity(file)?!=edit.file_identity||read_edit_bytes(file)?!=edit.before{
                return Err(refused("Batch target changed before write"))
            }
            Ok(())
        };
        check_access()?;
        for (i,handle) in pinned.iter_mut().enumerate(){verify(i,&mut handle.file)?;}
        let mut touched=0usize;
        let result=(||->io::Result<()>{
            for (i,handle) in pinned.iter_mut().enumerate(){
                check_access()?;
                verify(i,&mut handle.file)?;
                // Include a partially written current file in rollback.
                touched=i+1;
                write_edit_bytes(&mut handle.file,&record.edits[i].after,||{})?;
                after_edit(i);
            }
            for (i,handle) in pinned.iter_mut().enumerate(){
                if recovery::identity(&handle.file)?!=record.edits[i].file_identity||
                    read_edit_bytes(&mut handle.file)?!=record.edits[i].after{
                    return Err(refused("Batch final verification failed"))
                }
            }
            Ok(())
        })();
        if let Err(error)=result{
            // Best-effort cleanup of this writer's own mutations while
            // the exclusive handles are still held. Retain all journal
            // evidence even when rollback succeeds. Never touch files
            // not yet attempted by the writer.
            let mut rollback_errors=Vec::new();
            for i in (0..touched).rev(){
                let file=&mut pinned[i].file;
                let edit=&record.edits[i];
                let restored=(||->io::Result<()>{
                    if recovery::identity(file)?!=edit.file_identity{return Err(refused("Rollback identity changed"))}
                    write_edit_bytes(file,&edit.before,||{})
                })();
                if let Err(e)=restored{rollback_errors.push(format!("{}: {e}",edit.relative.display()));}
            }
            return Err(io::Error::other(format!("Batch failed: {error}; rollback errors: {rollback_errors:?}; backup retained")))
        }
        Ok(changes)
    }
}

// Read-only compatibility wrapper: inspection never approves mutation.
fn inspect_batch(roots:&[crate::remote_fs::Root],backup:&Path)->io::Result<Vec<EditRecovery>>{
    reconcile_batch(roots,backup,|_|Ok(false),||Ok(()))
}

// The approval callback sees the entire bounded observed state while
// the journal and all file handles are retained. This is a trusted test
// callback, not an interactive production approval API or a transaction.
fn reconcile_batch(roots:&[crate::remote_fs::Root],backup:&Path,
    approve:impl FnOnce(&[EditRecovery])->io::Result<bool>,
    check_access:impl Fn()->io::Result<()>)->io::Result<Vec<EditRecovery>>{
    use std::io::Read;
    use crate::windows_acl_recovery as recovery;
    let lock=recovery::JournalLock::acquire(backup)?;
    let mut file=recovery::open_journal(&lock.path)?;
    let mut encoded=Vec::new();
    (&mut file).take(MAX_EDIT_RECORD+1).read_to_end(&mut encoded)?;
    if encoded.len() as u64>MAX_EDIT_RECORD{return Err(refused("Oversized batch journal"))}
    let record:BatchRecord=serde_json::from_slice(&encoded).map_err(io::Error::other)?;
    validate_batch(&record)?;
    check_access()?;
    if roots.len()!=record.roots.len(){return Err(refused("Batch recovery root mapping mismatch"))}
    for (root,identity) in roots.iter().zip(&record.roots){
        if root.identity()?!=*identity{return Err(refused("Batch recovery root identity mismatch"))}
    }
    let mut pinned=Vec::new();
    for edit in &record.edits{
        let index=record.roots.iter().position(|id|id==&edit.root_identity).unwrap();
        let handle=roots[index].pin_existing_write_fixture(&edit.relative)?;
        if recovery::identity(&handle.file)?!=edit.file_identity{return Err(refused("Batch recovery file identity mismatch"))}
        pinned.push(handle);
    }
    let mut states=Vec::new();
    let mut observed=Vec::new();
    for (edit,handle) in record.edits.iter().zip(&mut pinned){
        let current=read_edit_bytes(&mut handle.file)?;
        if current==edit.before{states.push(EditRecovery::Original);}
        else if current==edit.after{states.push(EditRecovery::Applied);}
        else{
            let mut intermediate=edit.before.clone();
            if edit.after.len()>=intermediate.len(){return Err(refused("Batch recovery conflict: unknown contents"))}
            intermediate[..edit.after.len()].copy_from_slice(&edit.after);
            if current!=intermediate{return Err(refused("Batch recovery conflict: unknown contents"))}
            states.push(EditRecovery::NeedsApproval);
        }
        observed.push(current);
    }
    // A fully applied or fully original batch is settled. Never undo
    // a completed batch merely because a retained record exists.
    if states.iter().all(|s|*s==EditRecovery::Original)||
        states.iter().all(|s|*s==EditRecovery::Applied){return Ok(states)}
    // The writer visits records in order. Only an applied prefix,
    // optionally one known intermediate, and an original suffix are
    // consistent with the forward writer or reverse restoration.
    // Unknown/non-prefix outcomes are never offered for automatic writes.
    let mut suffix=false;
    for state in &states{
        match state{
            EditRecovery::Applied if !suffix=>{},
            EditRecovery::NeedsApproval if !suffix=>{suffix=true;},
            EditRecovery::Original=>{suffix=true;},
            _=>return Err(refused("Batch recovery conflict: inconsistent write order")),
        }
    }
    if !approve(&states)?{return Ok(states)}
    check_access()?;
    // Revalidate all observed bytes and identities before touching any
    // file. The exact manifest is still held open with no share-write
    // or share-delete; the approval cannot be reused for another record.
    let verify=|index:usize,file:&mut std::fs::File,expected:&[u8]|->io::Result<()>{
        let edit=&record.edits[index];
        let root=record.roots.iter().position(|id|id==&edit.root_identity).unwrap();
        if roots[root].identity()?!=edit.root_identity||
            recovery::identity(file)?!=edit.file_identity||
            read_edit_bytes(file)?!=expected{
            return Err(refused("Batch recovery target changed; journal retained"))
        }
        Ok(())
    };
    for (i,handle) in pinned.iter_mut().enumerate(){verify(i,&mut handle.file,&observed[i])?;}
    // Reverse the interrupted writer's known prefix. Original files
    // are not rewritten. If restoration fails or access is revoked,
    // stop immediately and retain the record; do not pretend atomicity.
    for i in (0..pinned.len()).rev(){
        if states[i]==EditRecovery::Original{continue}
        check_access()?;
        let file=&mut pinned[i].file;
        verify(i,file,&observed[i])?;
        if let Err(e)=write_edit_bytes(file,&record.edits[i].before,||{}){
            return Err(io::Error::other(format!("Batch restoration stopped at {}: {e}; journal retained",record.edits[i].relative.display())))
        }
        states[i]=EditRecovery::Restored;
    }
    for (i,handle) in pinned.iter_mut().enumerate(){verify(i,&mut handle.file,&record.edits[i].before)?;}
    Ok(states)
}

#[test]
fn windows_appcontainer_foundation_stage_batch_edits(){
    use std::fs;
    use crate::{remote_fs::Root,windows_acl_recovery as recovery};
    let temp=tempfile::tempdir().unwrap();
    let first=temp.path().join("first");
    let second=temp.path().join("second");
    let private=temp.path().join("private");
    for dir in [&first,&second,&private]{fs::create_dir(dir).unwrap();}
    let a=first.join("a.txt");
    let b=second.join("b.txt");
    let independent=second.join("keep.txt");
    fs::write(&a,b"first long").unwrap();
    fs::write(&b,b"second long").unwrap();
    fs::write(&independent,b"keep").unwrap();
    let roots=[Root::capture(&first.canonicalize().unwrap()).unwrap(),Root::capture(&second.canonicalize().unwrap()).unwrap()];
    let baseline=EditBaseline::capture(&roots).unwrap();
    let mut stage=baseline.snapshots.clone();
    stage[0][0].1=Some(b"A".to_vec());
    stage[1].iter_mut().find(|(p,_)|p==Path::new("b.txt")).unwrap().1=Some(b"BB".to_vec());
    let acl=[recovery::fixture_object_snapshot(&a).unwrap(),recovery::fixture_object_snapshot(&b).unwrap()];
    let backup=private.join("batch.json");
    let check_original=||{
        assert_eq!(fs::read(&a).unwrap(),b"first long");
        assert_eq!(fs::read(&b).unwrap(),b"second long");
    };
    fs::write(&b,b"user conflict").unwrap();
    assert!(baseline.apply_batch(&roots,&stage,&backup,||Ok(())).is_err());
    assert_eq!(fs::read(&a).unwrap(),b"first long");
    assert_eq!(fs::read(&b).unwrap(),b"user conflict");
    assert!(!backup.exists());
    fs::write(&b,b"second long").unwrap();
    let writer=fs::OpenOptions::new().write(true).open(&b).unwrap();
    assert!(baseline.apply_batch(&roots,&stage,&backup,||Ok(())).is_err());
    assert!(!backup.exists());
    drop(writer);
    check_original();
    let mut mixed=stage.clone();
    mixed[0].push(("new.txt".into(),Some(b"new".to_vec())));
    assert!(baseline.apply_batch(&roots,&mixed,&backup,||Ok(())).is_err());
    assert!(!backup.exists());
    check_original();
    fs::write(&backup,b"existing").unwrap();
    assert!(baseline.apply_batch(&roots,&stage,&backup,||Ok(())).is_err());
    assert_eq!(fs::read(&backup).unwrap(),b"existing");
    fs::remove_file(&backup).unwrap();
    // Revoke permission after the first real write. The second must
    // remain untouched and the first must be restored under its handle.
    let revoked=std::cell::Cell::new(false);
    let error=baseline.apply_batch_with(&roots,&stage,&backup,||{
        if revoked.get(){Err(refused("policy revoked"))}else{Ok(())}
    },|i|{assert_eq!(i,0);revoked.set(true);}).unwrap_err();
    assert!(error.to_string().contains("policy revoked"));
    assert!(error.to_string().contains("rollback errors: []"));
    check_original();
    assert_eq!(inspect_batch(&roots,&backup).unwrap(),vec![EditRecovery::Original,EditRecovery::Original]);
    fs::remove_file(&backup).unwrap();
    // Independent edits survive a complete successful batch.
    fs::write(&independent,b"user edit").unwrap();
    let changes=baseline.apply_batch(&roots,&stage,&backup,||Ok(())).unwrap();
    assert_eq!(changes.len(),2);
    assert_eq!(fs::read(&a).unwrap(),b"A");
    assert_eq!(fs::read(&b).unwrap(),b"BB");
    assert_eq!(fs::read(&independent).unwrap(),b"user edit");
    assert_eq!(inspect_batch(&roots,&backup).unwrap(),vec![EditRecovery::Applied,EditRecovery::Applied]);
    assert_eq!(reconcile_batch(&roots,&backup,|_|panic!("Completed batch must not request rollback"),||Ok(())).unwrap(),
        vec![EditRecovery::Applied,EditRecovery::Applied]);
    assert_eq!([recovery::fixture_object_snapshot(&a).unwrap(),recovery::fixture_object_snapshot(&b).unwrap()],acl);
    assert!(baseline.apply_batch(&roots,&stage,&private.join("replay.json"),||Ok(())).is_err());
    assert!(!private.join("replay.json").exists());
    fs::write(&b,b"later user edit").unwrap();
    assert!(inspect_batch(&roots,&backup).is_err());
    assert_eq!(fs::read(&b).unwrap(),b"later user edit");
}

#[test]
#[ignore="fixed batch writer child exits after its first completed edit"]
fn windows_stage_batch_crash_child(){
    use crate::remote_fs::Root;
    let first=PathBuf::from(std::env::var_os("LYRA_BATCH_FIRST").unwrap());
    let second=PathBuf::from(std::env::var_os("LYRA_BATCH_SECOND").unwrap());
    let backup=PathBuf::from(std::env::var_os("LYRA_BATCH_JOURNAL").unwrap());
    let roots=[Root::capture(&first.canonicalize().unwrap()).unwrap(),Root::capture(&second.canonicalize().unwrap()).unwrap()];
    let baseline=EditBaseline::capture(&roots).unwrap();
    let mut stage=baseline.snapshots.clone();
    stage[0][0].1=Some(b"A".to_vec());
    stage[1][0].1=Some(b"BB".to_vec());
    baseline.apply_batch_with(&roots,&stage,&backup,||Ok(()),|i|{
        if i==0{std::process::exit(74);}
    }).unwrap();
    panic!("batch crash checkpoint not reached");
}

#[test]
fn windows_appcontainer_foundation_stage_batch_crash(){
    use std::{fs,process::Command};
    use crate::remote_fs::Root;
    let temp=tempfile::tempdir().unwrap();
    let first=temp.path().join("first");
    let second=temp.path().join("second");
    let private=temp.path().join("private");
    for dir in [&first,&second,&private]{fs::create_dir(dir).unwrap();}
    fs::write(first.join("a.txt"),b"first long").unwrap();
    fs::write(second.join("b.txt"),b"second long").unwrap();
    let backup=private.join("batch.json");
    let roots=[Root::capture(&first.canonicalize().unwrap()).unwrap(),Root::capture(&second.canonicalize().unwrap()).unwrap()];
    let result=Command::new(std::env::current_exe().unwrap())
        .args(["--ignored","--exact","windows_stage_plan::windows_stage_batch_crash_child","--test-threads=1","--nocapture"])
        .env("LYRA_BATCH_FIRST",&first).env("LYRA_BATCH_SECOND",&second).env("LYRA_BATCH_JOURNAL",&backup).output().unwrap();
    assert_eq!(result.status.code(),Some(74),"batch writer checkpoint: {}; {}",
        String::from_utf8_lossy(&result.stdout),String::from_utf8_lossy(&result.stderr));
    let journal=fs::read(&backup).unwrap();
    assert_eq!(inspect_batch(&roots,&backup).unwrap(),vec![EditRecovery::Applied,EditRecovery::Original]);
    assert_eq!(fs::read(first.join("a.txt")).unwrap(),b"A");
    assert_eq!(fs::read(second.join("b.txt")).unwrap(),b"second long");
    assert_eq!(fs::read(&backup).unwrap(),journal);
    fs::write(second.join("b.txt"),b"user edit after crash").unwrap();
    assert!(inspect_batch(&roots,&backup).is_err());
    assert_eq!(fs::read(first.join("a.txt")).unwrap(),b"A");
    assert_eq!(fs::read(second.join("b.txt")).unwrap(),b"user edit after crash");
    assert!(reconcile_batch(&roots,&backup,|_|panic!("Conflict must precede approval"),||Ok(())).is_err());
    assert_eq!(fs::read(first.join("a.txt")).unwrap(),b"A");
    fs::write(second.join("b.txt"),b"second long").unwrap();
    // Wrong root order and an active journal owner must block all writes.
    let swapped=[roots[1].duplicate(&second.canonicalize().unwrap()).unwrap(),
        roots[0].duplicate(&first.canonicalize().unwrap()).unwrap()];
    assert!(reconcile_batch(&swapped,&backup,|_|Ok(true),||Ok(())).is_err());
    let owner=crate::windows_acl_recovery::JournalLock::acquire(&backup).unwrap();
    assert!(reconcile_batch(&roots,&backup,|_|Ok(true),||Ok(())).is_err());
    drop(owner);
    // A byte-identical replacement is not the original native object.
    let original=second.join("b.txt");
    let moved=second.join("saved.txt");
    fs::rename(&original,&moved).unwrap();
    fs::write(&original,b"second long").unwrap();
    assert!(reconcile_batch(&roots,&backup,|_|panic!("Replacement must precede approval"),||Ok(())).is_err());
    assert_eq!(fs::read(first.join("a.txt")).unwrap(),b"A");
    fs::remove_file(&original).unwrap();
    fs::rename(&moved,&original).unwrap();
    let acl=[crate::windows_acl_recovery::fixture_object_snapshot(&first.join("a.txt")).unwrap(),
        crate::windows_acl_recovery::fixture_object_snapshot(&original).unwrap()];
    // An explicit refusal and revoked access after approval do not
    // modify even the first already-applied file.
    assert_eq!(reconcile_batch(&roots,&backup,|states|{
        assert_eq!(states,&[EditRecovery::Applied,EditRecovery::Original]);Ok(false)
    },||Ok(())).unwrap(),vec![EditRecovery::Applied,EditRecovery::Original]);
    let revoked=std::cell::Cell::new(false);
    assert!(reconcile_batch(&roots,&backup,|_|{revoked.set(true);Ok(true)},||{
        if revoked.get(){Err(refused("recovery access revoked"))}else{Ok(())}
    }).is_err());
    assert_eq!(fs::read(first.join("a.txt")).unwrap(),b"A");
    assert_eq!(fs::read(&original).unwrap(),b"second long");
    assert_eq!(reconcile_batch(&roots,&backup,|states|{
        assert_eq!(states,&[EditRecovery::Applied,EditRecovery::Original]);Ok(true)
    },||Ok(())).unwrap(),vec![EditRecovery::Restored,EditRecovery::Original]);
    assert_eq!(fs::read(first.join("a.txt")).unwrap(),b"first long");
    assert_eq!(fs::read(&original).unwrap(),b"second long");
    assert_eq!([crate::windows_acl_recovery::fixture_object_snapshot(&first.join("a.txt")).unwrap(),
        crate::windows_acl_recovery::fixture_object_snapshot(&original).unwrap()],acl);
    assert_eq!(reconcile_batch(&roots,&backup,|_|panic!("Original batch must not request rollback"),||Ok(())).unwrap(),
        vec![EditRecovery::Original,EditRecovery::Original]);
    assert_eq!(fs::read(&backup).unwrap(),journal);
    // Synthetic state probes on the same disposable objects and record:
    // an applied suffix is not a valid interrupted forward write.
    fs::write(&original,b"BB").unwrap();
    assert!(reconcile_batch(&roots,&backup,|_|panic!("Invalid order must precede approval"),||Ok(())).is_err());
    assert_eq!(fs::read(first.join("a.txt")).unwrap(),b"first long");
    assert_eq!(fs::read(&original).unwrap(),b"BB");
    // Simulate the known checkpoint during the second shortening edit.
    fs::write(first.join("a.txt"),b"A").unwrap();
    fs::write(&original,b"BBcond long").unwrap();
    assert_eq!(inspect_batch(&roots,&backup).unwrap(),vec![EditRecovery::Applied,EditRecovery::NeedsApproval]);
    // Interrupt reverse restoration after the second file is restored.
    // The remaining applied prefix can be inspected and approved again.
    let checks=std::cell::Cell::new(0);
    assert!(reconcile_batch(&roots,&backup,|states|{
        assert_eq!(states,&[EditRecovery::Applied,EditRecovery::NeedsApproval]);Ok(true)
    },||{
        checks.set(checks.get()+1);
        if checks.get()==4{Err(refused("recovery access revoked between files"))}else{Ok(())}
    }).is_err());
    assert_eq!(checks.get(),4);
    assert_eq!(fs::read(first.join("a.txt")).unwrap(),b"A");
    assert_eq!(fs::read(&original).unwrap(),b"second long");
    assert_eq!(inspect_batch(&roots,&backup).unwrap(),vec![EditRecovery::Applied,EditRecovery::Original]);
    assert_eq!(reconcile_batch(&roots,&backup,|_|Ok(true),||Ok(())).unwrap(),
        vec![EditRecovery::Restored,EditRecovery::Original]);
    assert_eq!(fs::read(first.join("a.txt")).unwrap(),b"first long");
    assert_eq!(fs::read(&original).unwrap(),b"second long");
    assert_eq!(fs::read(&backup).unwrap(),journal);
}


// A creation intent records absence at admission and proposed content.
// It is NOT proof that any subsequently observed object was created by
// this operation. No automatic replay or deletion of such objects.
#[derive(serde::Serialize,serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateRecord{
    version:u32,
    root_identity:String,
    relative:PathBuf,
    data:Option<Vec<u8>>,
}
impl EditBaseline{
    fn apply_single_creation(&self,roots:&[crate::remote_fs::Root],stage:&[Snapshot],backup:&Path,
        check_access:impl Fn()->io::Result<()>)->io::Result<Change>{
        use crate::windows_acl_recovery as recovery;
        if roots.len()!=self.identities.len(){return Err(refused("Baseline root mapping mismatch"))}
        check_access()?;
        let lock=recovery::JournalLock::acquire(backup)?;
        let mut live=Vec::new();
        for (root,identity) in roots.iter().zip(&self.identities){
            if root.identity()?!=*identity{return Err(refused("Baseline root identity mismatch"))}
            live.push(root.stage_snapshot_fixture()?);
        }
        let mut changes=plan(&self.snapshots,stage,&live)?;
        if changes.len()!=1{return Err(refused("Single new object required"))}
        let change=changes.pop().unwrap();
        if change.before.is_some(){return Err(refused("Creation cannot replace an existing object"))}
        let data=match &change.after{
            Some(Entry::Directory)=>None,
            Some(Entry::File(bytes))=>Some(bytes.clone()),
            None=>return Err(refused("Creation requires a proposed object")),
        };
        let root=&roots[change.root];
        let record=CreateRecord{version:1,root_identity:self.identities[change.root].clone(),
            relative:change.path.clone(),data};
        key(&record.relative)?;
        let encoded=serde_json::to_vec(&record).map_err(io::Error::other)?;
        if encoded.len() as u64>MAX_EDIT_RECORD{return Err(refused("Oversized creation intent"))}
        check_access()?;
        lock.publish(&encoded)?;
        root.create_stage_entry_fixture(&record.relative,record.data.as_deref(),||{
            check_access()?;
            if root.identity()?!=record.root_identity{return Err(refused("Creation root identity mismatch"))}
            Ok(())
        })?;
        // Never delete a possibly foreign object after an interrupted
        // create. Even an exact content match cannot establish ownership.
        Ok(change)
    }
}

#[test]
fn windows_appcontainer_foundation_stage_exclusive_creation(){
    use std::{fs,cell::Cell};
    use crate::{remote_fs::Root,windows_acl_recovery as recovery};
    let temp=tempfile::tempdir().unwrap();
    let first=temp.path().join("first");
    let second=temp.path().join("second");
    let private=temp.path().join("private");
    let outside=temp.path().join("outside");
    for dir in [&first,&second,&private,&outside]{fs::create_dir(dir).unwrap();}
    fs::create_dir(first.join("nested")).unwrap();
    fs::write(first.join("nested/keep.txt"),b"keep").unwrap();
    fs::write(second.join("existing.txt"),b"second").unwrap();
    fs::write(outside.join("sentinel.txt"),b"private").unwrap();
    let roots=[Root::capture(&first.canonicalize().unwrap()).unwrap(),Root::capture(&second.canonicalize().unwrap()).unwrap()];
    let baseline=EditBaseline::capture(&roots).unwrap();
    let mut stage=baseline.snapshots.clone();
    stage[0].push(("nested/new.txt".into(),Some(b"new contents".to_vec())));
    let backup=private.join("create.json");
    let target=first.join("nested/new.txt");
    let parent_acl=recovery::fixture_object_snapshot(&first.join("nested")).unwrap();
    let keep_acl=recovery::fixture_object_snapshot(&first.join("nested/keep.txt")).unwrap();
    // Reject a conflict before journal publication.
    fs::write(&target,b"user file").unwrap();
    assert!(baseline.apply_single_creation(&roots,&stage,&backup,||Ok(())).is_err());
    assert_eq!(fs::read(&target).unwrap(),b"user file");
    assert!(!backup.exists());
    fs::remove_file(&target).unwrap();
    let mut mixed=stage.clone();
    mixed[1][0].1=Some(b"edit".to_vec());
    assert!(baseline.apply_single_creation(&roots,&mixed,&backup,||Ok(())).is_err());
    assert!(!backup.exists());
    // Simulate name collision at the final permission check, AFTER
    // publishing the record and verifying the target was absent.
    let checks=Cell::new(0);
    assert!(baseline.apply_single_creation(&roots,&stage,&backup,||{
        checks.set(checks.get()+1);
        if checks.get()==3{fs::write(&target,b"late user file")?;}
        Ok(())
    }).is_err());
    assert_eq!(checks.get(),3);
    assert_eq!(fs::read(&target).unwrap(),b"late user file");
    assert!(backup.exists());
    fs::remove_file(&target).unwrap();
    fs::remove_file(&backup).unwrap();
    // Revocation at the same final boundary must create nothing.
    checks.set(0);
    assert!(baseline.apply_single_creation(&roots,&stage,&backup,||{
        checks.set(checks.get()+1);
        if checks.get()==3{Err(refused("creation access revoked"))}else{Ok(())}
    }).is_err());
    assert_eq!(checks.get(),3);
    assert!(!target.exists());
    assert!(backup.exists());
    fs::remove_file(&backup).unwrap();
    // An existing journal is never replaced.
    fs::write(&backup,b"existing intent").unwrap();
    assert!(baseline.apply_single_creation(&roots,&stage,&backup,||Ok(())).is_err());
    assert_eq!(fs::read(&backup).unwrap(),b"existing intent");
    assert!(!target.exists());
    fs::remove_file(&backup).unwrap();
    fs::write(second.join("existing.txt"),b"user edit").unwrap();
    let change=baseline.apply_single_creation(&roots,&stage,&backup,||Ok(())).unwrap();
    assert_eq!(change.root,0);
    assert_eq!(change.path,Path::new("nested/new.txt"));
    assert_eq!(fs::read(&target).unwrap(),b"new contents");
    assert_eq!(fs::read(second.join("existing.txt")).unwrap(),b"user edit");
    assert_eq!(recovery::fixture_object_snapshot(&first.join("nested")).unwrap(),parent_acl);
    assert_eq!(recovery::fixture_object_snapshot(&first.join("nested/keep.txt")).unwrap(),keep_acl);
    let intent:CreateRecord=serde_json::from_slice(&fs::read(&backup).unwrap()).unwrap();
    assert_eq!(intent.root_identity,roots[0].identity().unwrap());
    assert_eq!(intent.data,Some(b"new contents".to_vec()));
    assert!(baseline.apply_single_creation(&roots,&stage,&private.join("replay.json"),||Ok(())).is_err());
    assert!(!private.join("replay.json").exists());

    // Directory creation uses the same no-replacement policy.
    let baseline=EditBaseline::capture(&roots).unwrap();
    let mut stage=baseline.snapshots.clone();
    stage[1].push(("generated".into(),None));
    let dir=second.join("generated");
    let backup=private.join("directory.json");
    let checks=Cell::new(0);
    assert!(baseline.apply_single_creation(&roots,&stage,&backup,||{
        checks.set(checks.get()+1);
        if checks.get()==3{fs::create_dir(&dir)?;fs::write(dir.join("user.txt"),b"user")?;}
        Ok(())
    }).is_err());
    assert_eq!(fs::read(dir.join("user.txt")).unwrap(),b"user");
    fs::remove_file(dir.join("user.txt")).unwrap();
    fs::remove_dir(&dir).unwrap();
    fs::remove_file(&backup).unwrap();
    let change=baseline.apply_single_creation(&roots,&stage,&backup,||Ok(())).unwrap();
    assert_eq!(change.root,1);
    assert_eq!(change.after,Some(Entry::Directory));
    assert!(dir.is_dir()&&fs::read_dir(&dir).unwrap().next().is_none());
    // Missing parents and traversal are not recursively manufactured.
    assert!(roots[0].create_stage_entry_fixture(Path::new("missing/new.txt"),Some(b"x"),||Ok(())).is_err());
    assert!(roots[0].create_stage_entry_fixture(Path::new("../outside/new.txt"),Some(b"x"),||Ok(())).is_err());
    let junction=first.join("junction");
    let system=PathBuf::from(std::env::var_os("SystemRoot").unwrap());
    let result=std::process::Command::new(system.join(r"System32\cmd.exe"))
        .args(["/D","/C","mklink","/J"]).arg(&junction).arg(&outside).output().unwrap();
    assert!(result.status.success(),"junction fixture: {}; {}",String::from_utf8_lossy(&result.stdout),String::from_utf8_lossy(&result.stderr));
    assert!(roots[0].create_stage_entry_fixture(Path::new("junction/new.txt"),Some(b"x"),||Ok(())).is_err());
    fs::remove_dir(junction).unwrap();
    assert_eq!(fs::read(outside.join("sentinel.txt")).unwrap(),b"private");
    assert!(!outside.join("new.txt").exists());
    assert!(!first.join("missing").exists());
}


// Test-only deletion of one object selected at baseline capture. The
// record retains content and native identity, not a complete metadata
// backup or proof that a later absent pathname was deleted by us.
#[derive(serde::Serialize,serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteRecord{
    version:u32,
    root_identity:String,
    object_identity:crate::windows_acl_recovery::Identity,
    relative:PathBuf,
    data:Option<Vec<u8>>,
}
struct DeleteBaseline{
    baseline:EditBaseline,
    root:usize,
    record:DeleteRecord,
}
impl DeleteBaseline{
    fn capture(roots:&[crate::remote_fs::Root],root:usize,relative:&Path,directory:bool)->io::Result<Self>{
        key(relative)?;
        let selected=roots.get(root).ok_or_else(||refused("Invalid deletion root"))?;
        let identity=selected.stage_entry_identity_fixture(relative,directory)?;
        let baseline=EditBaseline::capture(roots)?;
        let data=baseline.snapshots[root].iter().find(|(path,_)|path==relative)
            .ok_or_else(||refused("Missing baseline deletion entry"))?.1.clone();
        if data.is_none()!=directory||selected.stage_entry_identity_fixture(relative,directory)?!=identity{
            return Err(refused("Baseline deletion identity changed"))
        }
        if directory&&baseline.snapshots[root].iter().any(|(path,_)|path!=relative&&path.starts_with(relative)){
            return Err(refused("Only empty baseline directories can be deleted"))
        }
        let record=DeleteRecord{version:1,root_identity:baseline.identities[root].clone(),
            object_identity:identity,relative:relative.to_path_buf(),data};
        Ok(Self{baseline,root,record})
    }
    fn apply(&self,roots:&[crate::remote_fs::Root],stage:&[Snapshot],backup:&Path,
        check_access:impl Fn()->io::Result<()>)->io::Result<Change>{
        use crate::windows_acl_recovery as recovery;
        if roots.len()!=self.baseline.identities.len(){return Err(refused("Deletion root mapping mismatch"))}
        check_access()?;
        let lock=recovery::JournalLock::acquire(backup)?;
        let mut live=Vec::new();
        for (root,identity) in roots.iter().zip(&self.baseline.identities){
            if root.identity()?!=*identity{return Err(refused("Deletion root identity mismatch"))}
            live.push(root.stage_snapshot_fixture()?);
        }
        let mut changes=plan(&self.baseline.snapshots,stage,&live)?;
        if changes.len()!=1{return Err(refused("Single deletion required"))}
        let change=changes.pop().unwrap();
        let before=self.record.data.as_ref().map_or(Entry::Directory,|b|Entry::File(b.clone()));
        if change.root!=self.root||change.path!=self.record.relative||
            change.before.as_ref()!=Some(&before)||change.after.is_some(){
            return Err(refused("Deletion does not match selected baseline entry"))
        }
        let encoded=serde_json::to_vec(&self.record).map_err(io::Error::other)?;
        if encoded.len() as u64>MAX_EDIT_RECORD{return Err(refused("Oversized deletion record"))}
        let root=&roots[self.root];
        root.delete_stage_entry_fixture(&self.record.relative,self.record.data.as_deref(),
            &self.record.object_identity,||lock.publish(&encoded),||{
                check_access()?;
                if root.identity()?!=self.record.root_identity{return Err(refused("Deletion root identity mismatch"))}
                Ok(())
            })?;
        Ok(change)
    }
}

#[test]
fn windows_appcontainer_foundation_stage_guarded_deletion(){
    use std::{fs,cell::Cell};
    use crate::{remote_fs::Root,windows_acl_recovery as recovery};
    let temp=tempfile::tempdir().unwrap();
    let first=temp.path().join("first");
    let second=temp.path().join("second");
    let private=temp.path().join("private");
    let outside=temp.path().join("outside");
    for dir in [&first,&second,&private,&outside]{fs::create_dir(dir).unwrap();}
    fs::create_dir(first.join("nested")).unwrap();
    let target=first.join("nested/remove.txt");
    let neighbor=first.join("nested/keep.txt");
    let independent=second.join("data.txt");
    fs::write(&target,b"remove me").unwrap();
    fs::write(&neighbor,b"keep").unwrap();
    fs::write(&independent,b"second").unwrap();
    fs::write(outside.join("sentinel.txt"),b"private").unwrap();
    let roots=[Root::capture(&first.canonicalize().unwrap()).unwrap(),Root::capture(&second.canonicalize().unwrap()).unwrap()];
    let path=Path::new("nested/remove.txt");
    let baseline=DeleteBaseline::capture(&roots,0,path,false).unwrap();
    let mut stage=baseline.baseline.snapshots.clone();
    stage[0].retain(|(p,_)|p!=path);
    let backup=private.join("delete.json");
    let parent_acl=recovery::fixture_object_snapshot(&first.join("nested")).unwrap();
    let keep_acl=recovery::fixture_object_snapshot(&neighbor).unwrap();

    fs::write(&target,b"user changed").unwrap();
    assert!(baseline.apply(&roots,&stage,&backup,||Ok(())).is_err());
    assert_eq!(fs::read(&target).unwrap(),b"user changed");
    assert!(!backup.exists());
    fs::write(&target,b"remove me").unwrap();
    let moved=first.join("nested/saved.txt");
    fs::rename(&target,&moved).unwrap();
    fs::write(&target,b"remove me").unwrap();
    assert!(baseline.apply(&roots,&stage,&backup,||Ok(())).is_err());
    assert_eq!(fs::read(&target).unwrap(),b"remove me");
    assert!(!backup.exists());
    fs::remove_file(&target).unwrap();
    fs::rename(&moved,&target).unwrap();
    // A real late modification after planning but before target pinning.
    let checks=Cell::new(0);
    assert!(baseline.apply(&roots,&stage,&backup,||{
        checks.set(checks.get()+1);
        if checks.get()==2{fs::write(&target,b"late edit")?;}
        Ok(())
    }).is_err());
    assert_eq!(checks.get(),2);
    assert_eq!(fs::read(&target).unwrap(),b"late edit");
    assert!(!backup.exists());
    fs::write(&target,b"remove me").unwrap();
    let writer=fs::OpenOptions::new().write(true).open(&target).unwrap();
    assert!(baseline.apply(&roots,&stage,&backup,||Ok(())).is_err());
    assert!(!backup.exists());
    drop(writer);
    fs::write(&backup,b"existing intent").unwrap();
    assert!(baseline.apply(&roots,&stage,&backup,||Ok(())).is_err());
    assert_eq!(fs::read(&backup).unwrap(),b"existing intent");
    fs::remove_file(&backup).unwrap();
    // The final authorization is after publishing the locked intent.
    checks.set(0);
    assert!(baseline.apply(&roots,&stage,&backup,||{
        checks.set(checks.get()+1);
        if checks.get()==4{Err(refused("deletion access revoked"))}else{Ok(())}
    }).is_err());
    assert_eq!(checks.get(),4);
    assert!(backup.exists());
    assert_eq!(fs::read(&target).unwrap(),b"remove me");
    fs::remove_file(&backup).unwrap();
    fs::write(&independent,b"user edit").unwrap();
    let change=baseline.apply(&roots,&stage,&backup,||Ok(())).unwrap();
    assert_eq!(change.before,Some(Entry::File(b"remove me".to_vec())));
    assert!(change.after.is_none()&&!target.exists());
    assert_eq!(fs::read(&neighbor).unwrap(),b"keep");
    assert_eq!(fs::read(&independent).unwrap(),b"user edit");
    let record:DeleteRecord=serde_json::from_slice(&fs::read(&backup).unwrap()).unwrap();
    assert_eq!(record.object_identity,baseline.record.object_identity);
    assert_eq!(record.data,Some(b"remove me".to_vec()));
    assert_eq!(recovery::fixture_object_snapshot(&first.join("nested")).unwrap(),parent_acl);
    assert_eq!(recovery::fixture_object_snapshot(&neighbor).unwrap(),keep_acl);
    assert!(baseline.apply(&roots,&stage,&private.join("replay.json"),||Ok(())).is_err());
    assert!(!private.join("replay.json").exists());

    // Empty-directory deletion, with late child insertion rejected.
    let dir=second.join("empty");
    fs::create_dir(&dir).unwrap();
    let path=Path::new("empty");
    let baseline=DeleteBaseline::capture(&roots,1,path,true).unwrap();
    let mut stage=baseline.baseline.snapshots.clone();
    stage[1].retain(|(p,_)|p!=path);
    let backup=private.join("dir.json");
    let checks=Cell::new(0);
    assert!(baseline.apply(&roots,&stage,&backup,||{
        checks.set(checks.get()+1);
        if checks.get()==2{fs::write(dir.join("user.txt"),b"user")?;}
        Ok(())
    }).is_err());
    assert_eq!(fs::read(dir.join("user.txt")).unwrap(),b"user");
    assert!(!backup.exists());
    assert!(DeleteBaseline::capture(&roots,1,path,true).is_err());
    fs::remove_file(dir.join("user.txt")).unwrap();
    assert_eq!(baseline.apply(&roots,&stage,&backup,||Ok(())).unwrap().before,Some(Entry::Directory));
    assert!(!dir.exists());
    assert!(DeleteBaseline::capture(&roots,0,Path::new("../outside/sentinel.txt"),false).is_err());
    let alias=first.join("alias.txt");
    fs::hard_link(outside.join("sentinel.txt"),&alias).unwrap();
    assert!(DeleteBaseline::capture(&roots,0,Path::new("alias.txt"),false).is_err());
    fs::remove_file(alias).unwrap();
    assert_eq!(fs::read(outside.join("sentinel.txt")).unwrap(),b"private");
}


// Mixed operation experiment. A journal describes the complete intent,
// not a transactional commit or authority to replay any operation.
type ObjectIds=BTreeMap<PathBuf,crate::windows_acl_recovery::Identity>;
struct MixedBaseline{
    base:EditBaseline,
    objects:Vec<ObjectIds>,
}
#[derive(serde::Serialize,serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct MixedIntent{
    version:u32,
    roots:Vec<String>,
    changes:Vec<Change>,
    existing:Vec<Option<crate::windows_acl_recovery::Identity>>,
}
fn apply_to_snapshot(snapshot:&mut Snapshot,change:&Change){
    snapshot.retain(|(p,_)|p!=&change.path);
    if let Some(after)=&change.after{
        snapshot.push((change.path.clone(),match after{
            Entry::Directory=>None,Entry::File(bytes)=>Some(bytes.clone()),
        }));
    }
    snapshot.sort_by(|a,b|a.0.cmp(&b.0));
}
impl MixedBaseline{
    fn capture(roots:&[crate::remote_fs::Root])->io::Result<Self>{
        let base=EditBaseline::capture(roots)?;
        let paths=roots.iter().map(|root|crate::path_key(root.stage_root_path_fixture())).collect::<Vec<_>>();
        for (i,path) in paths.iter().enumerate(){
            if paths[..i].iter().any(|other|crate::paths_overlap(path,other)){
                return Err(refused("Mixed roots overlap"))
            }
        }
        let mut objects=Vec::new();
        for (i,root) in roots.iter().enumerate(){
            let mut ids=ObjectIds::new();
            for (relative,data) in &base.snapshots[i]{
                ids.insert(relative.clone(),root.stage_entry_identity_fixture(relative,data.is_none())?);
            }
            if root.stage_snapshot_fixture()?!=base.snapshots[i]||
                root.identity()?!=base.identities[i]{
                return Err(refused("Mixed baseline changed during capture"))
            }
            objects.push(ids);
        }
        Ok(Self{base,objects})
    }
    fn live(&self,roots:&[crate::remote_fs::Root])->io::Result<Vec<Snapshot>>{
        if roots.len()!=self.base.identities.len(){return Err(refused("Mixed root mapping mismatch"))}
        roots.iter().zip(&self.base.identities).map(|(root,id)|{
            if root.identity()?!=*id{return Err(refused("Mixed root identity mismatch"))}
            root.stage_snapshot_fixture()
        }).collect()
    }
    fn apply(&self,roots:&[crate::remote_fs::Root],stage:&[Snapshot],backup:&Path,
        check_access:impl Fn()->io::Result<()>,after_step:impl Fn(usize))->io::Result<Vec<Change>>{
        use crate::windows_acl_recovery as recovery;
        check_access()?;
        let lock=recovery::JournalLock::acquire(backup)?;
        let mut expected=self.live(roots)?;
        let changes=plan(&self.base.snapshots,stage,&expected)?;
        if changes.is_empty()||changes.len()>MAX_BATCH_FILES{return Err(refused("Mixed change count outside fixture budget"))}
        let mut total=0usize;
        for change in &changes{
            for entry in [&change.before,&change.after]{
                if let Some(Entry::File(bytes))=entry{
                    total=total.checked_add(bytes.len()).ok_or_else(||refused("Mixed byte budget overflow"))?;
                    if total>MAX_BATCH_BYTES{return Err(refused("Mixed byte budget exceeded"))}
                }
            }
        }
        let mut goal=expected.clone();
        let mut ids=self.objects.clone();
        let mut existing=Vec::new();
        for change in &changes{
            existing.push(if change.before.is_some(){
                Some(ids[change.root].get(&change.path).ok_or_else(||refused("Missing mixed baseline identity"))?.clone())
            }else{None});
            apply_to_snapshot(&mut goal[change.root],change);
        }
        // Verify existing targets AND existing ancestors from the
        // baseline, including byte-identical replacements. New parent
        // identities are captured after their exclusive creation.
        let verify_path=|change:&Change,ids:&[ObjectIds],expected:&[Snapshot]|->io::Result<()>{
            let root=&roots[change.root];
            if root.identity()?!=self.base.identities[change.root]{return Err(refused("Mixed root identity mismatch"))}
            for path in change.path.ancestors().filter(|p|!p.as_os_str().is_empty()){
                if let Some((_,data))=expected[change.root].iter().find(|(p,_)|p==path){
                    let identity=ids[change.root].get(path).ok_or_else(||refused("Missing mixed ancestor identity"))?;
                    if root.stage_entry_identity_fixture(path,data.is_none())?!=*identity{
                        return Err(refused(format!("Mixed object identity changed: {path:?}")))
                    }
                }
            }
            Ok(())
        };
        let verify_progress=|index:usize,ids:&[ObjectIds],expected:&[Snapshot]|->io::Result<()>{
            let live=self.live(roots)?;
            if plan(expected,&goal,&live)?!=changes[index..]{
                return Err(refused("Mixed remaining plan changed"))
            }
            // Also verify already-applied paths; a new user edit is
            // reported, not overwritten, and stops further operations.
            for change in &changes{
                let wanted=expected[change.root].iter().find(|(p,_)|p==&change.path);
                let actual=live[change.root].iter().find(|(p,_)|p==&change.path);
                if wanted!=actual{return Err(refused("Mixed target contents changed"))}
                verify_path(change,ids,expected)?;
            }
            Ok(())
        };
        verify_progress(0,&ids,&expected)?;
        let intent=MixedIntent{version:1,roots:self.base.identities.clone(),changes:changes.clone(),existing};
        let encoded=serde_json::to_vec(&intent).map_err(io::Error::other)?;
        if encoded.len() as u64>MAX_EDIT_RECORD{return Err(refused("Oversized mixed intent"))}
        check_access()?;
        lock.publish(&encoded)?;
        for (i,change) in changes.iter().enumerate(){
            let result=(||->io::Result<()>{
                check_access()?;
                verify_progress(i,&ids,&expected)?;
                let root=&roots[change.root];
                let authorize=||->io::Result<()>{
                    check_access()?;
                    verify_path(change,&ids,&expected)
                };
                match (&change.before,&change.after){
                    (Some(before),None)=>{
                        let data=match before{Entry::Directory=>None,Entry::File(b)=>Some(b.as_slice())};
                        let identity=intent.existing[i].as_ref().ok_or_else(||refused("Missing deletion identity"))?;
                        root.delete_stage_entry_fixture(&change.path,data,identity,||Ok(()),authorize)?;
                    }
                    (None,Some(after))=>{
                        let data=match after{Entry::Directory=>None,Entry::File(b)=>Some(b.as_slice())};
                        root.create_stage_entry_fixture(&change.path,data,authorize)?;
                    }
                    (Some(Entry::File(before)),Some(Entry::File(after)))=>{
                        let mut pinned=root.pin_existing_write_fixture(&change.path)?;
                        authorize()?;
                        if recovery::identity(&pinned.file)?!=*intent.existing[i].as_ref().unwrap()||
                            read_edit_bytes(&mut pinned.file)?!=*before{
                            return Err(refused("Mixed edit changed before mutation"))
                        }
                        write_edit_bytes(&mut pinned.file,after,||{})?;
                    }
                    _=>return Err(refused("Unsupported mixed operation")),
                }
                if let Some(after)=&change.after{
                    let identity=root.stage_entry_identity_fixture(&change.path,matches!(after,Entry::Directory))?;
                    if let Some(old)=&intent.existing[i]{
                        if identity!=*old{return Err(refused("Mixed edited object was replaced"))}
                    }
                    ids[change.root].insert(change.path.clone(),identity);
                }else{ids[change.root].remove(&change.path);}
                apply_to_snapshot(&mut expected[change.root],change);
                Ok(())
            })();
            if let Err(e)=result{
                // No automatic rollback of names or recursive removal.
                // A failed operation may have partially applied.
                return Err(io::Error::other(format!("Mixed synchronization stopped at step {i}: {e}; intent retained; inspect actual state")))
            }
            after_step(i);
        }
        verify_progress(changes.len(),&ids,&expected)?;
        Ok(changes)
    }
}

#[test]
fn windows_appcontainer_foundation_stage_mixed_operations(){
    use std::{fs,cell::Cell};
    use crate::{remote_fs::Root,windows_acl_recovery as recovery};
    for interrupt in [false,true]{
        let temp=tempfile::tempdir().unwrap();
        let first=temp.path().join("first");
        let second=temp.path().join("second");
        let private=temp.path().join("private");
        for dir in [&first,&second,&private]{fs::create_dir(dir).unwrap();}
        fs::create_dir(first.join("old")).unwrap();
        fs::create_dir(first.join("old/nested")).unwrap();
        fs::write(first.join("old/nested/remove.txt"),b"remove").unwrap();
        fs::write(first.join("edit.txt"),b"old contents").unwrap();
        fs::write(second.join("keep.txt"),b"keep").unwrap();
        let roots=[Root::capture(&first.canonicalize().unwrap()).unwrap(),Root::capture(&second.canonicalize().unwrap()).unwrap()];
        let nested=Root::capture(&first.join("old").canonicalize().unwrap()).unwrap();
        assert!(MixedBaseline::capture(&[roots[0].duplicate(&first.canonicalize().unwrap()).unwrap(),nested]).is_err());
        let baseline=MixedBaseline::capture(&roots).unwrap();
        let mut stage=baseline.base.snapshots.clone();
        stage[0].retain(|(p,_)|!p.starts_with("old"));
        stage[0].iter_mut().find(|(p,_)|p==Path::new("edit.txt")).unwrap().1=Some(b"new".to_vec());
        stage[1].extend([("generated".into(),None),("generated/nested".into(),None),
            ("generated/nested/result.txt".into(),Some(b"result".to_vec()))]);
        let backup=private.join("mixed.json");
        // A conflict in the second root blocks even the first deletion.
        fs::create_dir(second.join("generated")).unwrap();
        assert!(baseline.apply(&roots,&stage,&backup,||Ok(()),|_|panic!("Conflict must precede mutation")).is_err());
        assert!(!backup.exists());
        assert_eq!(fs::read(first.join("old/nested/remove.txt")).unwrap(),b"remove");
        fs::remove_dir(second.join("generated")).unwrap();
        // Native identity protects byte-identical replacements before
        // any deletion, even though content planning cannot see them.
        let edit=first.join("edit.txt");
        let saved=first.join("saved.txt");
        fs::rename(&edit,&saved).unwrap();
        fs::write(&edit,b"old contents").unwrap();
        assert!(baseline.apply(&roots,&stage,&backup,||Ok(()),|_|panic!("Identity conflict must precede mutation")).is_err());
        assert!(!backup.exists());
        fs::remove_file(&edit).unwrap();
        fs::rename(&saved,&edit).unwrap();
        let acl=recovery::fixture_object_snapshot(&edit).unwrap();
        fs::write(second.join("keep.txt"),b"independent user edit").unwrap();
        let count=Cell::new(0);
        let result=baseline.apply(&roots,&stage,&backup,||Ok(()),|i|{
            count.set(count.get()+1);
            if interrupt&&i==0{
                // A late new child prevents the remaining directory
                // deletion. The user's file must never be removed.
                fs::write(first.join("old/nested/user.txt"),b"late user file").unwrap();
            }
        });
        let journal:MixedIntent=serde_json::from_slice(&fs::read(&backup).unwrap()).unwrap();
        assert_eq!(journal.changes.len(),7);
        assert_eq!(journal.existing.iter().filter(|x|x.is_some()).count(),4);
        assert_eq!(fs::read(second.join("keep.txt")).unwrap(),b"independent user edit");
        if interrupt{
            assert!(result.unwrap_err().to_string().contains("stopped at step 1"));
            assert_eq!(count.get(),1);
            assert!(!first.join("old/nested/remove.txt").exists());
            assert_eq!(fs::read(first.join("old/nested/user.txt")).unwrap(),b"late user file");
            assert_eq!(fs::read(&edit).unwrap(),b"old contents");
            assert!(!second.join("generated").exists());
        }else{
            assert_eq!(result.unwrap(),journal.changes);
            assert_eq!(count.get(),7);
            assert!(!first.join("old").exists());
            assert_eq!(fs::read(&edit).unwrap(),b"new");
            assert_eq!(fs::read(second.join("generated/nested/result.txt")).unwrap(),b"result");
        }
        assert_eq!(recovery::fixture_object_snapshot(&edit).unwrap(),acl);
        assert!(backup.exists());
    }
}
