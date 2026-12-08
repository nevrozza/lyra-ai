//! Skill packages and manifests are device-local data. Network adapters enforce owner access.
use std::{
    collections::{BTreeMap,BTreeSet},
    fs, io,
    path::{Path, PathBuf},
    sync::Mutex,
};

use http::StatusCode;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};

const MANIFEST: &str = "SKILL.md";
const BUILT_IN_SKILLS: &[(&str, &str)] = &[
    (
        "ast-index",
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../defaults/skills/ast-index/SKILL.md")),
    ),
    (
        "post-code-review",
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../defaults/skills/post-code-review/SKILL.md")),
    ),
];

fn is_builtin(name: &str) -> bool {
    BUILT_IN_SKILLS.iter().any(|(builtin, _)| *builtin == name)
}

// Legacy built-in names remain reserved. Old on-disk files are left
// untouched for rollback but never installed, indexed, exported or loaded.
fn is_role_skill(name: &str) -> bool {
    matches!(name, "lyra-implement" | "lyra-fix" | "lyra-review")
}
pub const UPLOAD_LIMIT: usize = 32 * 1024 * 1024;

pub struct Store {
    directory: PathBuf,
    lock: Mutex<()>,
    router:Mutex<Option<RouterIndex>>,
}

#[derive(Deserialize, Serialize)]
pub struct Skill {
    name: String,
    description: String,
    #[serde(default = "enabled_by_default")]
    enabled: bool,
    #[serde(default)]
    role_template: bool,
    #[serde(default)]
    builtin: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    package_files: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    package_bytes: Option<u64>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    profile_status: Option<String>,
    #[serde(skip)]
    revision:String,
    #[serde(skip)]
    search_text:String,
}

fn enabled_by_default() -> bool { true }

#[derive(Default, Deserialize, Serialize)]
struct SkillState {
    #[serde(default)]
    disabled: BTreeSet<String>,
    #[serde(default)]
    removed: BTreeSet<String>,
    #[serde(default)]
    groups: BTreeMap<String,BTreeSet<String>>,
    #[serde(default)]
    profiles:BTreeMap<String,SearchProfile>,
}

#[derive(Clone,Deserialize,Serialize)]
#[serde(deny_unknown_fields)]
pub struct SearchProfile{
    pub name:String,
    pub revision:String,
    pub description_ru:String,
    pub description_en:String,
    pub keywords_ru:Vec<String>,
    pub keywords_en:Vec<String>,
}
#[derive(Serialize)]
pub struct PendingProfile{
    name:String,revision:String,description:String,enabled:bool,status:String,
}
#[derive(Clone,Serialize)]
pub struct SkillMatch{
    pub name:String,
    pub description:String,
    pub score:f64,
}
fn profile_valid(p:&SearchProfile)->bool{
    let valid=|text:&str,max:usize|!text.trim().is_empty()&&text.len()<=max&&!text.chars().any(char::is_control);
    valid_name(&p.name)&&p.revision.len()==64&&p.revision.bytes().all(|b|b.is_ascii_hexdigit())
        &&valid(&p.description_ru,4096)&&valid(&p.description_en,4096)
        &&p.description_ru.chars().any(|c|matches!(c,'А'..='я'|'Ё'|'ё'))
        &&p.description_en.chars().any(|c|c.is_ascii_alphabetic())
        &&p.keywords_ru.iter().any(|word|word.chars().any(|c|matches!(c,'А'..='я'|'Ё'|'ё')))
        &&p.keywords_en.iter().any(|word|word.chars().any(|c|c.is_ascii_alphabetic()))
        &&[&p.keywords_ru,&p.keywords_en].into_iter().all(|words|!words.is_empty()&&words.len()<=32&&words.iter().all(|word|valid(word,160)))
}
fn profile_status(state:&SkillState,skill:&Skill)->&'static str{
    match state.profiles.get(&skill.name){
        None=>"missing",
        Some(p) if p.revision==skill.revision&&profile_valid(p)=>"current",
        Some(_)=>"stale",
    }
}
fn search_tokens(text:&str)->Vec<String>{
    let mut result=Vec::new();
    for word in text.split(|c:char|!c.is_alphanumeric()).filter(|w|!w.is_empty()){
        let word=word.to_lowercase().replace('ё',"е");
        if word.chars().count()>64||matches!(word.as_str(),"the"|"and"|"for"|"with"|"from"|"this"|"that"|"are"|"use"|"not"|"you"|"your"|"can"|"will"|"all"|"как"|"для"|"что"|"это"|"или"|"при"|"надо"|"нужно"|"сделай"|"который"|"которые"|"чтобы"|"если"){continue}
        if word.chars().count()>=5&&word.chars().all(|c|('а'..='я').contains(&c)){
            for suffix in ["иями","ами","ями","ого","ему","ыми","ими","ить","ать","ять","ение","ения","ость","ости","овать","ировать","ая","ое","ые","ий","ый","ой","ов","ам","ям","ах","ях","ом","ем","ей","ую","юю","а","я","ы","и","у","ю","е","о"]{
                if let Some(stem)=word.strip_suffix(suffix){
                    if stem.chars().count()>=4{result.push(stem.to_owned());break}
                }
            }
        }else if word.len()>4&&word.is_ascii()&&word.ends_with('s'){result.push(word[..word.len()-1].to_owned());}
        result.push(word);
    }
    result
}
struct SearchDocument{
    name:String,description:String,frequencies:BTreeMap<String,usize>,length:usize,
}
struct RouterIndex{
    key:[u8;32],docs:Vec<SearchDocument>,
}
impl RouterIndex{
    fn key(skills:&[Skill],state:&SkillState)->io::Result<[u8;32]>{
        let mut hash=ring::digest::Context::new(&ring::digest::SHA256);
        // Manifest digests also cover edits outside the UI. Group changes,
        // toggles and profile saves automatically invalidate the cache.
        hash.update(&serde_json::to_vec(state)?);
        for skill in skills{hash.update(skill.name.as_bytes());hash.update(skill.revision.as_bytes());hash.update(&[u8::from(skill.enabled)]);}
        Ok(hash.finish().as_ref().try_into().expect("SHA256 length"))
    }
    fn build(key:[u8;32],skills:&[Skill],state:&SkillState)->Self{
        let mut docs=Vec::new();
        for skill in skills.iter().filter(|s|s.enabled&&!s.role_template){
            let mut frequencies:BTreeMap<String,usize>=BTreeMap::new();
            let mut length=0usize;
            let mut add=|text:&str,weight:usize|{
                for term in search_tokens(text){*frequencies.entry(term).or_default()+=weight;length+=weight;}
            };
            add(&skill.name,8);add(&skill.description,4);add(&skill.search_text,1);
            for (group,members) in &state.groups{if members.contains(&skill.name){add(group,3);}}
            if profile_status(state,skill)=="current"{
                if let Some(p)=state.profiles.get(&skill.name){
                    add(&p.description_ru,4);add(&p.description_en,4);
                    for word in p.keywords_ru.iter().chain(&p.keywords_en){add(word,6);}
                }
            }
            docs.push(SearchDocument{name:skill.name.clone(),description:skill.description.clone(),frequencies,length});
        }
        Self{key,docs}
    }
    fn search(&self,query:&str,allowed:Option<&BTreeSet<String>>,limit:usize)->Vec<SkillMatch>{
        let terms:BTreeSet<_>=search_tokens(query).into_iter().filter(|w|w.chars().count()>1).take(128).collect();
        if terms.is_empty(){return Vec::new()}
        let docs:Vec<_>=self.docs.iter().filter(|d|allowed.is_none_or(|names|names.contains(&d.name))).collect();
        if docs.is_empty(){return Vec::new()}
        let n=docs.len() as f64;
        let average=(docs.iter().map(|d|d.length).sum::<usize>() as f64/n).max(1.0);
        let idf:Vec<_>=terms.iter().map(|term|{
            let df=docs.iter().filter(|d|d.frequencies.contains_key(term)).count() as f64;
            (term,((n-df+0.5)/(df+0.5)+1.0).ln())
        }).collect();
        let mut matches=Vec::new();
        for doc in docs{
            let norm=1.2*(0.25+0.75*doc.length as f64/average);
            let score:f64=idf.iter().map(|(term,idf)|{
                let tf=doc.frequencies.get(*term).copied().unwrap_or(0) as f64;
                idf*tf*2.2/(tf+norm)
            }).sum();
            if score>=0.15{matches.push(SkillMatch{name:doc.name.clone(),description:doc.description.clone(),score});}
        }
        matches.sort_by(|a,b|b.score.total_cmp(&a.score).then_with(||a.name.cmp(&b.name)));
        matches.truncate(limit);matches
    }
}

#[derive(Deserialize)]
#[serde(tag="action",rename_all="snake_case",deny_unknown_fields)]
pub enum GroupAction {
    Create { name:String, #[serde(default)] members:Vec<String> },
    Rename { name:String, new_name:String },
    Edit { name:String, new_name:String, members:Vec<String> },
    SetEnabled { name:String, enabled:bool },
    Move { skill:String, group:Option<String> },
    Delete { name:String },
}

fn valid_group_name(name:&str)->bool{
    !name.is_empty()&&name==name.trim()&&name.chars().count()<=80&&!name.chars().any(char::is_control)
}
impl SkillState{
    fn ungroup(&mut self,skill:&str){for members in self.groups.values_mut(){members.remove(skill);}}
}

#[derive(Deserialize, Serialize)]
pub struct UploadedFile {
    path: String,
    data: String,
}

pub type HttpError = (StatusCode, String);

/// Portable custom skills, not executable runtime state or built-in code.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PortableSkill {
    pub name: String,
    files: Vec<UploadedFile>,
}
pub const BACKUP_SKILL_LIMIT: usize = 64 * 1024 * 1024;

fn collect_portable(root: &Path, directory: &Path, files: &mut Vec<UploadedFile>, remaining: &mut usize, depth: usize) -> io::Result<()> {
    use io::Read;
    if depth > 64 { return Err(invalid("Skill backup depth exceeded")); }
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        let meta = fs::symlink_metadata(&path)?;
        if is_link(&meta) { return Err(invalid("Skill backup cannot include links")); }
        if meta.is_dir() {
            collect_portable(root, &path, files, remaining, depth + 1)?;
        } else if meta.is_file() {
            if files.len() >= 2048 || meta.len() > *remaining as u64 { return Err(invalid("Skill backup exceeds limit")); }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if meta.nlink() != 1 { return Err(invalid("Skill backup cannot include hard links")); }
            }
            let name = path.strip_prefix(root).map_err(io::Error::other)?.components()
                .map(|part| part.as_os_str().to_str().ok_or_else(||invalid("Non-UTF-8 skill path")))
                .collect::<io::Result<Vec<_>>>()?.join("/");
            upload_path(&name)?;
            let mut data = Vec::new();
            fs::File::open(&path)?.take((*remaining as u64)+1).read_to_end(&mut data)?;
            *remaining = remaining.checked_sub(data.len()).ok_or_else(||invalid("Skill backup exceeds limit"))?;
            files.push(UploadedFile{path:name,data:STANDARD.encode(data)});
        } else { return Err(invalid("Unsupported skill file type")); }
    }
    Ok(())
}

impl Store {
    pub fn new(directory: PathBuf) -> Self {
        Self { directory, lock: Mutex::new(()), router:Mutex::new(None) }
    }

    pub fn export_portable(&self) -> io::Result<Vec<PortableSkill>> {
        let _guard = self.lock.lock().expect("skill store lock");
        let mut total = BACKUP_SKILL_LIMIT;
        let mut packages = Vec::new();
        for skill in self.list_unlocked()?.into_iter().filter(|s| !s.builtin) {
            let root = self.directory.join(&skill.name);
            let mut files = Vec::new();
            let mut remaining = UPLOAD_LIMIT.min(total);
            let before = remaining;
            collect_portable(&root, &root, &mut files, &mut remaining, 0)?;
            total -= before - remaining;
            packages.push(PortableSkill{name:skill.name,files});
        }
        Ok(packages)
    }

    /// Validate every package in a private staging store first. Existing skills
    /// are never overwritten and new ones are disabled until owner review.
    pub fn import_portable(&self, packages: Vec<PortableSkill>) -> Result<Vec<String>, HttpError> {
        let _guard = self.lock.lock().expect("skill store lock");
        if packages.len() > 512 { return Err(source_error(invalid("Too many skills"))); }
        let root = self.root()?;
        let temp = staging(&root)?;
        let staged = Store::new(temp.path().join("incoming"));
        let mut names = BTreeSet::new();
        let mut total = 0usize;
        for package in packages {
            if !valid_name(&package.name) || is_builtin(&package.name) || is_role_skill(&package.name) || !names.insert(package.name.clone()) {
                return Err(source_error(invalid("Invalid or duplicate custom skill name")));
            }
            for file in &package.files {
                total = total.checked_add(file.data.len()).ok_or_else(||source_error(invalid("Skill backup exceeds limit")))?;
            }
            if total > (BACKUP_SKILL_LIMIT / 3 * 4 + 8192) { return Err(source_error(invalid("Skill backup exceeds limit"))); }
            staged.upload_named(&package.name, package.files)?;
        }
        let mut state = self.state().map_err(storage_error)?;
        let mut pending = Vec::new();
        for name in names {
            match fs::symlink_metadata(root.join(&name)) {
                Ok(_) => continue,
                Err(e) if e.kind()==io::ErrorKind::NotFound => {},
                Err(e) => return Err(storage_error(e)),
            }
            state.disabled.insert(name.clone());
            state.removed.remove(&name);
            pending.push(name);
        }
        // Persist disabled state before publishing any imported content.
        self.save_state(&state).map_err(storage_error)?;
        let mut published:Vec<String> = Vec::new();
        for name in pending {
            if let Err(e) = fs::rename(staged.directory.join(&name),root.join(&name)) {
                for previous in &published {
                    if fs::rename(root.join(previous),staged.directory.join(previous)).is_err() {
                        return Err(storage_error("Skill import partially applied; imported skills remain disabled"));
                    }
                }
                return Err(storage_error(e));
            }
            published.push(name);
        }
        Ok(published)
    }

    pub fn install_defaults(&self) -> io::Result<()> {
        let _guard = self.lock.lock().expect("skill store lock");
        fs::create_dir_all(&self.directory)?;
        let mut state = self.state()?;
        // Restore built-ins removed by an earlier version, but respect the user's
        // intent not to use them by restoring them in the disabled state.
        let removed = std::mem::take(&mut state.removed);
        let mut migrated = !removed.is_empty();
        state.disabled.extend(removed.into_iter().filter(|name| is_builtin(name)));
        for name in ["lyra-implement","lyra-fix","lyra-review"]{
            migrated|=state.disabled.remove(name);
            migrated|=state.profiles.remove(name).is_some();
            for members in state.groups.values_mut(){migrated|=members.remove(name);}
        }
        for &(name, manifest) in BUILT_IN_SKILLS {
            let directory = self.directory.join(name);
            match fs::create_dir(&directory) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    let metadata = fs::symlink_metadata(&directory)?;
                    if is_link(&metadata) || !metadata.is_dir() {
                        return Err(invalid(format!(
                            "Недопустимая папка встроенного скилла: {}",
                            directory.display()
                        )));
                    }
                }
                Err(error) => return Err(error),
            }
            let mut file = tempfile::NamedTempFile::new_in(&directory)?;
            io::Write::write_all(&mut file, manifest.as_bytes())?;
            file.persist(directory.join(MANIFEST))?;
        }
        if migrated { self.save_state(&state)?; }
        Ok(())
    }

    pub fn install(&self, path: &Path) -> Result<Skill, HttpError> {
        let _guard = self.lock.lock().expect("skill store lock");
        if !path.is_absolute() {
            return Err((
                StatusCode::BAD_REQUEST,
                "Укажите абсолютный путь к папке скилла.".into(),
            ));
        }
        let source = fs::canonicalize(path).map_err(source_error)?;
        let skill = manifest(&source).map_err(source_error)?;
        let root = self.root()?;
        if root.starts_with(&source) {
            return Err((
                StatusCode::BAD_REQUEST,
                "Папка скилла содержит хранилище Lyra.".into(),
            ));
        }
        Self::install_target(&root, &skill)?;
        let staging = staging(&root)?;
        let package = staging.path().join("package");
        let mut stats = PackageStats::default();
        copy_directory(&source, &package, &mut stats, 0).map_err(source_error)?;
        let mut copied_skill = manifest(&package).map_err(source_error)?;
        copied_skill.package_files = Some(stats.files);
        copied_skill.package_bytes = Some(stats.bytes);
        if copied_skill.name != skill.name {
            return Err((
                StatusCode::CONFLICT,
                "Имя скилла изменилось во время установки.".into(),
            ));
        }
        self.publish(&root, &package, copied_skill)
    }

    pub fn upload(&self, files: Vec<UploadedFile>) -> Result<Skill, HttpError> {
        self.upload_package(files, None, None)
    }

    pub fn update_upload(&self, name: &str, files: Vec<UploadedFile>) -> Result<Skill, HttpError> {
        self.upload_package(files, Some(name), Some(name))
    }

    pub fn upload_named(&self, name: &str, files: Vec<UploadedFile>) -> Result<Skill, HttpError> {
        self.upload_package(files, Some(name), None)
    }

    fn upload_package(&self, files: Vec<UploadedFile>, expected_name: Option<&str>, replacement: Option<&str>) -> Result<Skill, HttpError> {
        let _guard = self.lock.lock().expect("skill store lock");
        if files.is_empty() || files.len() > 2048 {
            return Err(source_error(invalid("Выберите от 1 до 2048 файлов.")));
        }
        let root = self.root()?;
        let staging = staging(&root)?;
        let package = staging.path().join("package");
        fs::create_dir(&package).map_err(storage_error)?;
        let count = files.len();
        let mut remaining = UPLOAD_LIMIT;
        for file in files {
            let path = package.join(upload_path(&file.path).map_err(source_error)?);
            let data = STANDARD
                .decode(file.data)
                .map_err(|_| source_error(invalid("Повреждены данные файла.")))?;
            remaining = remaining.checked_sub(data.len()).ok_or_else(|| {
                (
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "Скилл превышает 32 МиБ.".into(),
                )
            })?;
            fs::create_dir_all(path.parent().expect("upload parent")).map_err(source_error)?;
            let mut target = fs::File::create_new(path).map_err(source_error)?;
            io::Write::write_all(&mut target, &data).map_err(storage_error)?;
        }
        let mut skill = manifest(&package).map_err(source_error)?;
        skill.package_files = Some(count);
        skill.package_bytes = Some((UPLOAD_LIMIT - remaining) as u64);
        if expected_name.is_some_and(|name| name != skill.name) {
            return Err((StatusCode::BAD_REQUEST, "Skill manifest name does not match request".into()));
        }
        if let Some(name) = replacement {
            if is_builtin(name) || skill.name != name {
                return Err((StatusCode::BAD_REQUEST, "Cannot replace built-in skill or change manifest name".into()));
            }
            let (target, _) = self.installed_skill(name)?;
            let state = self.state().map_err(storage_error)?;
            let backup = staging.path().join("previous");
            fs::rename(&target, &backup).map_err(storage_error)?;
            if let Err(error) = fs::rename(&package, &target) {
                if fs::rename(&backup, &target).is_err() {
                    // Preserve the original package for manual recovery.
                    std::mem::forget(staging);
                    return Err((StatusCode::INTERNAL_SERVER_ERROR, "Skill update failed; original retained in staging".into()));
                }
                return Err(storage_error(error));
            }
            skill.enabled = !state.disabled.contains(name);
            skill.profile_status=Some(profile_status(&state,&skill).into());
            skill.role_template = false;
            skill.builtin = false;
            return Ok(skill);
        }
        self.publish(&root, &package, skill)
    }

    fn root(&self) -> Result<PathBuf, HttpError> {
        fs::create_dir_all(&self.directory).map_err(storage_error)?;
        fs::canonicalize(&self.directory).map_err(storage_error)
    }

    fn install_target(root: &Path, skill: &Skill) -> Result<PathBuf, HttpError> {
        if is_role_skill(&skill.name){return Err((StatusCode::BAD_REQUEST,"Retired role skill name is reserved".into()))}
        let target = root.join(&skill.name);
        match fs::symlink_metadata(&target) {
            Ok(_) => Err(duplicate(skill)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(target),
            Err(error) => Err(storage_error(error)),
        }
    }

    fn publish(&self, root: &Path, package: &Path, mut skill: Skill) -> Result<Skill, HttpError> {
        let mut state = self.state().map_err(storage_error)?;
        let target = Self::install_target(root, &skill)?;
        if let Err(error) = fs::rename(package, &target) {
            return Err(if fs::symlink_metadata(&target).is_ok() {
                duplicate(&skill)
            } else {
                storage_error(error)
            });
        }
        let changed = state.removed.remove(&skill.name) | state.disabled.remove(&skill.name);
        if changed {
            if let Err(error) = self.save_state(&state) {
                fs::rename(&target, package).map_err(storage_error)?;
                return Err(storage_error(error));
            }
        }
        skill.enabled = true;
        skill.role_template = is_role_skill(&skill.name);
        skill.builtin = is_builtin(&skill.name);
        Ok(skill)
    }

    pub fn groups(&self)->io::Result<BTreeMap<String,BTreeSet<String>>>{
        let _guard=self.lock.lock().expect("skill store lock");
        Ok(self.state()?.groups)
    }

    /// Groups organize existing skills. A group toggle writes every member's
    /// individual enabled state in one atomic state update, not a second gate.
    pub fn change_group(&self,action:GroupAction)->Result<BTreeMap<String,BTreeSet<String>>,HttpError>{
        let _guard=self.lock.lock().expect("skill store lock");
        let mut state=self.state().map_err(storage_error)?;
        let bad=|message:&str|(StatusCode::BAD_REQUEST,message.to_owned());
        match action{
            GroupAction::Create{name,members}=>{
                if !valid_group_name(&name)||state.groups.contains_key(&name)||state.groups.len()>=64||members.len()>512{
                    return Err(bad("Invalid, duplicate or excessive skill group"))
                }
                let members:BTreeSet<_>=members.into_iter().collect();
                for skill in &members{
                    self.installed_skill(skill)?;
                    if state.removed.contains(skill){return Err(bad("Skill is not installed"))}
                }
                for skill in &members{state.ungroup(skill);}
                state.groups.insert(name,members);
            }
            GroupAction::Rename{name,new_name}=>{
                if !valid_group_name(&new_name)||state.groups.contains_key(&new_name){return Err(bad("Invalid or duplicate skill group name"))}
                let members=state.groups.remove(&name).ok_or_else(||bad("Unknown skill group"))?;
                state.groups.insert(new_name,members);
            }
            GroupAction::Edit{name,new_name,members}=>{
                if !state.groups.contains_key(&name)||!valid_group_name(&new_name)||(name!=new_name&&state.groups.contains_key(&new_name))||members.len()>512{
                    return Err(bad("Invalid skill group edit"))
                }
                let members:BTreeSet<_>=members.into_iter().collect();
                for skill in &members{
                    self.installed_skill(skill)?;
                    if state.removed.contains(skill){return Err(bad("Skill is not installed"))}
                }
                state.groups.remove(&name);
                for skill in &members{state.ungroup(skill);}
                state.groups.insert(new_name,members);
            }
            GroupAction::SetEnabled{name,enabled}=>{
                let members=state.groups.get(&name).ok_or_else(||bad("Unknown skill group"))?.clone();
                for skill in &members{
                    self.installed_skill(skill)?;
                    if state.removed.contains(skill){return Err(bad("Skill is not installed"))}
                }
                for skill in members{
                    if enabled{state.disabled.remove(&skill);}else{state.disabled.insert(skill);}
                }
            }
            GroupAction::Move{skill,group}=>{
                self.installed_skill(&skill)?;
                if state.removed.contains(&skill){return Err(bad("Skill is not installed"))}
                if let Some(name)=&group{
                    let target=state.groups.get(name).ok_or_else(||bad("Unknown skill group"))?;
                    if target.len()>=512&&!target.contains(&skill){return Err(bad("Skill group is full"))}
                }
                state.ungroup(&skill);
                if let Some(name)=group{state.groups.get_mut(&name).expect("validated group").insert(skill);}
            }
            GroupAction::Delete{name}=>{
                state.groups.remove(&name).ok_or_else(||bad("Unknown skill group"))?;
            }
        }
        self.save_state(&state).map_err(storage_error)?;
        Ok(state.groups)
    }

    fn state(&self) -> io::Result<SkillState> {
        match fs::read(self.directory.join(".skill-state.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(SkillState::default()),
            Err(error) => Err(error),
        }
    }

    fn save_state(&self, state: &SkillState) -> io::Result<()> {
        crate::storage::write_json(&self.directory.join(".skill-state.json"), state)
    }

    fn installed_skill(&self, name: &str) -> Result<(PathBuf, Skill), HttpError> {
        if !valid_name(name) {
            return Err((StatusCode::BAD_REQUEST, "Некорректное имя скилла.".into()));
        }
        if is_role_skill(name){return Err((StatusCode::NOT_FOUND,"Role skills have been retired".into()))}
        let target = self.directory.join(name);
        let metadata = fs::symlink_metadata(&target).map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                (StatusCode::NOT_FOUND, format!("Скилл «{name}» не установлен."))
            } else { storage_error(error) }
        })?;
        if is_link(&metadata) || !metadata.is_dir() {
            return Err((StatusCode::BAD_REQUEST, "Недопустимая папка скилла.".into()));
        }
        let skill = manifest(&target).map_err(storage_error)?;
        if skill.name != name {
            return Err((StatusCode::CONFLICT, "Имя скилла не совпадает с папкой.".into()));
        }
        Ok((target, skill))
    }

    pub fn set_enabled(&self, name: &str, enabled: bool) -> Result<Skill, HttpError> {
        let _guard = self.lock.lock().expect("skill store lock");
        let (_, mut skill) = self.installed_skill(name)?;
        let mut state = self.state().map_err(storage_error)?;
        if state.removed.contains(name) {
            return Err((StatusCode::NOT_FOUND, format!("Скилл «{name}» удалён.")));
        }
        let changed = if enabled { state.disabled.remove(name) } else { state.disabled.insert(name.into()) };
        if changed { self.save_state(&state).map_err(storage_error)?; }
        skill.enabled = enabled;
        skill.role_template = is_role_skill(name);
        skill.builtin = is_builtin(name);
        Ok(skill)
    }

    pub fn remove(&self, name: &str) -> Result<(), HttpError> {
        let _guard = self.lock.lock().expect("skill store lock");
        if is_builtin(name) {
            return Err((StatusCode::FORBIDDEN, "Встроенный скилл нельзя удалить. Его можно отключить.".into()));
        }
        let (target, _) = self.installed_skill(name)?;
        let mut state = self.state().map_err(storage_error)?;
        state.disabled.remove(name);
        state.ungroup(name);
        state.profiles.remove(name);
        let trash = staging(&self.directory)?;
        let package = trash.path().join("package");
        fs::rename(&target, &package).map_err(storage_error)?;
        if let Err(error) = self.save_state(&state) {
            fs::rename(&package, &target).map_err(storage_error)?;
            return Err(storage_error(error));
        }
        // TempDir cleans up all package files; no original import folder is touched.
        trash.close().map_err(storage_error)?;
        Ok(())
    }

    pub fn list(&self) -> io::Result<Vec<Skill>> {
        let _guard = self.lock.lock().expect("skill store lock");
        self.list_unlocked()
    }

    fn list_unlocked(&self) -> io::Result<Vec<Skill>> {
        self.list_with_state(&self.state()?)
    }

    fn list_with_state(&self,state:&SkillState)->io::Result<Vec<Skill>>{
        let entries = match fs::read_dir(&self.directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut skills = Vec::new();
        for entry in entries {
            let entry = entry?;
            let folder = entry.file_name();
            let Some(name) = folder.to_str().filter(|name| valid_name(name)&&!is_role_skill(name)) else {
                continue;
            };
            let metadata = fs::symlink_metadata(entry.path())?;
            if is_link(&metadata) || !metadata.is_dir() {
                continue;
            }
            if state.removed.contains(name) { continue; }
            let mut skill = manifest(&entry.path())
                .map_err(|error| io::Error::new(error.kind(), format!("{name}: {error}")))?;
            if skill.name != name {
                return Err(invalid(format!(
                    "Имя скилла «{}» не совпадает с папкой «{name}».",
                    skill.name
                )));
            }
            skill.enabled = !state.disabled.contains(name);
            skill.profile_status=Some(profile_status(state,&skill).into());
            skill.role_template = is_role_skill(name);
            skill.builtin = is_builtin(name);
            skills.push(skill);
        }
        skills.sort_unstable_by(|left, right| left.name.cmp(&right.name));
        Ok(skills)
    }

    /// Return only incomplete or stale profiles, including disabled skills.
    pub fn pending_profiles(&self,limit:usize)->io::Result<Vec<PendingProfile>>{
        let _guard=self.lock.lock().expect("skill store lock");
        let state=self.state()?;
        Ok(self.list_with_state(&state)?.into_iter().filter_map(|s|{
            let status=profile_status(&state,&s);
            (status!="current").then(||PendingProfile{name:s.name,revision:s.revision,description:s.description,enabled:s.enabled,status:status.into()})
        }).take(limit.min(20)).collect())
    }

    /// Check revision and pending status under the same lock as the write.
    pub fn save_profiles(&self,profiles:Vec<SearchProfile>)->Result<usize,HttpError>{
        let _guard=self.lock.lock().expect("skill store lock");
        let mut state=self.state().map_err(storage_error)?;
        let bad=|message:&str|(StatusCode::BAD_REQUEST,message.to_owned());
        if profiles.is_empty()||profiles.len()>20{return Err(bad("Provide 1–20 search profiles"))}
        let mut seen=BTreeSet::new();
        for p in &profiles{
            if !profile_valid(p)||!seen.insert(p.name.clone()){return Err(bad("Invalid bilingual profile or duplicate name"))}
            let (_,skill)=self.installed_skill(&p.name)?;
            if state.removed.contains(&p.name)||skill.revision!=p.revision||profile_status(&state,&skill)=="current"{
                return Err((StatusCode::CONFLICT,format!("Profile no longer pending or manifest changed: {}",p.name)))
            }
        }
        let count=profiles.len();
        for p in profiles{state.profiles.insert(p.name.clone(),p);}
        self.save_state(&state).map_err(storage_error)?;
        Ok(count)
    }

    pub fn search(&self,query:&str,allowed:Option<&BTreeSet<String>>,limit:usize)->io::Result<Vec<SkillMatch>>{
        let _guard=self.lock.lock().expect("skill store lock");
        let state=self.state()?;
        let skills=self.list_with_state(&state)?;
        self.search_snapshot(&skills,&state,query,allowed,limit)
    }

    fn search_snapshot(&self,skills:&[Skill],state:&SkillState,query:&str,allowed:Option<&BTreeSet<String>>,limit:usize)->io::Result<Vec<SkillMatch>>{
        let key=RouterIndex::key(skills,state)?;
        let mut router=self.router.lock().expect("skill router lock");
        if router.as_ref().is_none_or(|index|index.key!=key){
            *router=Some(RouterIndex::build(key,skills,state));
        }
        Ok(router.as_ref().expect("skill router index").search(query,allowed,limit.min(10)))
    }

    /// Derive the admitted names and initial recommendations from one
    /// filesystem/state snapshot, under the same lock. Later queries still
    /// recheck the currently enabled state and intersect the admitted names.
    pub fn dispatch_catalog(&self,query:&str,limit:usize)->io::Result<(BTreeSet<String>,Vec<SkillMatch>)>{
        let _guard=self.lock.lock().expect("skill store lock");
        let state=self.state()?;
        let skills=self.list_with_state(&state)?;
        let names=skills.iter().filter(|s|s.enabled).map(|s|s.name.clone()).collect::<BTreeSet<_>>();
        let matches=self.search_snapshot(&skills,&state,query,Some(&names),limit)?;
        Ok((names,matches))
    }

    /// One dispatch-time catalog, independent of the inference provider.
    /// No local paths, environment or credentials are returned.
    pub fn enabled_catalog(&self) -> io::Result<Vec<(String,String)>> {
        let _guard = self.lock.lock().expect("skill store lock");
        Ok(self.list_unlocked()?.into_iter().filter(|s|s.enabled)
            .map(|s|(s.name,s.description)).collect())
    }

    /// Read-only, bounded text page from an enabled package. Offset is a
    /// UTF-8 byte position; no absolute paths or package execution.
    pub fn read_text(&self,name:&str,resource:&str,offset:usize)->io::Result<(String,Option<usize>)>{
        let _guard=self.lock.lock().expect("skill store lock");
        let state=self.state()?;
        if is_role_skill(name)||state.disabled.contains(name)||state.removed.contains(name){return Err(invalid("Skill is not enabled for this run"))}
        let (directory,_)=self.installed_skill(name).map_err(|(_,msg)|invalid(msg))?;
        let path=resource_path(&[directory.join(MANIFEST)],name,resource)?;
        const MAX_TEXT:usize=1024*1024;
        const PAGE:usize=16*1024;
        if fs::metadata(&path)?.len()>MAX_TEXT as u64{return Err(invalid("Skill resource exceeds text read limit"))}
        let mut bytes=Vec::new();
        use io::Read;
        fs::File::open(path)?.take((MAX_TEXT+1) as u64).read_to_end(&mut bytes)?;
        if bytes.len()>MAX_TEXT{return Err(invalid("Skill resource exceeds text read limit"))}
        let text=std::str::from_utf8(&bytes).map_err(|_|invalid("Skill resource is not UTF-8 text"))?;
        if offset>text.len()||!text.is_char_boundary(offset)||text.contains('\0'){return Err(invalid("Invalid skill text offset or resource"))}
        let end=text.floor_char_boundary(text.len().min(offset+PAGE));
        Ok((text[offset..end].to_owned(),(end<text.len()).then_some(end)))
    }

    pub fn enabled(&self, name: &str) -> Result<bool, String> {
        self.list().map(|skills| skills.iter().any(|skill| skill.name == name && skill.enabled))
            .map_err(|error| storage_error(error).1)
    }

    pub fn paths(&self, selected: Option<&[String]>) -> Result<Vec<PathBuf>, String> {
        if selected.is_some_and(<[String]>::is_empty) {
            return Ok(Vec::new());
        }
        let installed = self.list().map_err(|error| storage_error(error).1)?;
        if let Some(selected) = selected {
            for name in selected {
                match installed.iter().find(|skill| &skill.name == name) {
                    None => return Err(format!("Pi skill is not installed: {name}")),
                    Some(skill) if !skill.enabled => return Err(format!("Pi skill is disabled: {name}")),
                    Some(_) => {}
                }
            }
        }
        if installed.is_empty() {
            return Ok(Vec::new());
        }
        let directory =
            fs::canonicalize(&self.directory).map_err(|error| storage_error(error).1)?;
        Ok(installed
            .into_iter()
            .filter(|skill| {
                skill.enabled && selected.is_none_or(|names| names.contains(&skill.name))
            })
            .map(|skill| directory.join(skill.name).join(MANIFEST))
            .collect())
    }
}

// The selected manifest paths, not Pi's discovery rules, define this run's catalog.
pub fn prompt_catalog(paths: &[PathBuf]) -> io::Result<String> {
    use std::fmt::Write;
    if paths.is_empty() {
        return Ok("\n\nNo additional skills selected. Report unavailable requested skills.\n".into());
    }
    let mut text = String::from("\n\n# Available Lyra skills\nLoad relevant/requested skills by exact name once per run unless continuing. Read relevant references relative to the returned package directory; never guess paths. Copy selected assets with copy_skill_resource, not binary reads/shell writes. Report absent skills and failed loads.\n");
    for path in paths {
        let directory = path.parent().ok_or_else(|| invalid("Missing skill directory"))?;
        let skill = manifest(directory)?;
        let description = skill.description.replace(['\r', '\n'], " ");
        let _ = writeln!(text, "- {}: {}", skill.name, description);
    }
    Ok(text)
}

pub fn selected_manifest<'a>(paths: &'a [PathBuf], name: &str) -> Result<&'a Path, String> {
    paths.iter().find(|path|
        path.parent().and_then(Path::file_name).and_then(|part| part.to_str()) == Some(name)
    ).map(PathBuf::as_path).ok_or_else(|| {
        let available = paths.iter().filter_map(|path|
            path.parent()?.file_name()?.to_str()
        ).collect::<Vec<_>>().join(", ");
        format!("SKILL_NOT_AVAILABLE: {name}. Available skills: {}",
            if available.is_empty() { "(none)" } else { &available })
    })
}

// Resolve only resources of a skill selected for this run. No links, absolute
// paths, parent traversal or alternate data streams are accepted.
pub fn resource_path(paths: &[PathBuf], name: &str, relative: &str) -> io::Result<PathBuf> {
    let manifest = selected_manifest(paths, name).map_err(invalid)?;
    let root = manifest.parent().ok_or_else(|| invalid("Missing skill directory"))?;
    let relative = upload_path(relative)?;
    let mut path = root.to_path_buf();
    for component in relative.components() {
        path.push(component);
        let metadata = fs::symlink_metadata(&path)?;
        if is_link(&metadata) { return Err(invalid("Skill resource links are not allowed")); }
    }
    let canonical = path.canonicalize()?;
    if !canonical.starts_with(root.canonicalize()?) || !canonical.is_file() {
        return Err(invalid("Skill resource must be a regular file within the selected package"));
    }
    Ok(canonical)
}

fn staging(root: &Path) -> Result<tempfile::TempDir, HttpError> {
    tempfile::Builder::new()
        .prefix(".install-")
        .tempdir_in(root)
        .map_err(storage_error)
}

fn duplicate(skill: &Skill) -> HttpError {
    (
        StatusCode::CONFLICT,
        format!("Скилл «{}» уже установлен.", skill.name),
    )
}

fn upload_path(path: &str) -> io::Result<PathBuf> {
    let mut relative = PathBuf::new();
    let mut parts = path.split('/');
    if path.len() > 4096 || parts.clone().count() > 64 {
        return Err(invalid("Слишком длинный путь внутри скилла."));
    }
    for part in &mut parts {
        let stem = part
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end()
            .to_ascii_uppercase();
        let device = matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        ) || ["COM", "LPT"].iter().any(|prefix| {
            stem.strip_prefix(prefix).is_some_and(|suffix| {
                matches!(
                    suffix,
                    "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        });
        if part.is_empty()
            || part.ends_with(['.', ' '])
            || device
            || part
                .chars()
                .any(|ch| ch.is_control() || "\\:\"<>|?*".contains(ch))
        {
            return Err(invalid(format!("Недопустимый путь внутри скилла: {path}")));
        }
        relative.push(part);
    }
    Ok(relative)
}

fn manifest(directory: &Path) -> io::Result<Skill> {
    let path = directory.join(MANIFEST);
    let metadata = fs::symlink_metadata(&path).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("Не удалось открыть {MANIFEST}: {error}"),
        )
    })?;
    if is_link(&metadata) || !metadata.is_file() {
        return Err(invalid(format!("{MANIFEST} должен быть обычным файлом.")));
    }
    let text = fs::read_to_string(path)?;
    let (yaml, _) = split_frontmatter(&text)?;
    let mut skill: Skill = serde_saphyr::from_str(yaml)
        .map_err(|error| invalid(format!("Некорректный YAML в SKILL.md: {error}")))?;
    validate(&skill)?;
    // Catalog metadata comes from the store, never from imported frontmatter.
    skill.enabled = true;
    skill.role_template = is_role_skill(&skill.name);
    skill.builtin = is_builtin(&skill.name);
    skill.package_files = None;
    skill.package_bytes = None;
    skill.profile_status=None;
    skill.revision=ring::digest::digest(&ring::digest::SHA256,text.as_bytes()).as_ref().iter().map(|b|format!("{b:02x}")).collect();
    skill.search_text=text[..text.floor_char_boundary(text.len().min(32*1024))].to_owned();
    Ok(skill)
}

pub fn split_frontmatter(text: &str) -> io::Result<(&str, &str)> {
    let (_, remainder) = text
        .trim_start_matches('\u{feff}')
        .split_once('\n')
        .filter(|(line, _)| line.trim_end_matches('\r') == "---")
        .ok_or_else(|| invalid("В SKILL.md нужен блок YAML между строками «---»."))?;
    let mut offset = 0;
    for line in remainder.split_inclusive('\n') {
        if line.trim_end_matches(['\r', '\n']) == "---" {
            return Ok((&remainder[..offset], &remainder[offset + line.len()..]));
        }
        offset += line.len();
    }
    Err(invalid("В SKILL.md нет закрывающей строки «---»."))
}

fn validate(skill: &Skill) -> io::Result<()> {
    if !valid_name(&skill.name) {
        return Err(invalid(
            "Имя скилла должно содержать до 64 строчных латинских букв, цифр и одиночных дефисов между ними.",
        ));
    }
    if skill.description.trim().is_empty() || skill.description.chars().count() > 1024 {
        return Err(invalid(
            "Укажите описание скилла длиной от 1 до 1024 символов.",
        ));
    }
    Ok(())
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        })
}

#[derive(Default)]
struct PackageStats { files: usize, bytes: u64 }

fn copy_directory(source: &Path, target: &Path, stats: &mut PackageStats, depth: usize) -> io::Result<()> {
    if depth > 64 { return Err(invalid("Слишком глубокая структура скилла.")); }
    fs::create_dir(target)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let from = entry.path();
        let to = target.join(entry.file_name());
        let metadata = fs::symlink_metadata(&from)?;
        if is_link(&metadata) {
            return Err(invalid(format!("Ссылка внутри скилла: {}", from.display())));
        }
        if metadata.is_dir() {
            copy_directory(&from, &to, stats, depth + 1)?;
        } else if metadata.is_file() {
            let bytes = fs::copy(from, to)?;
            stats.files += 1;
            stats.bytes = stats.bytes.checked_add(bytes).ok_or_else(|| invalid("Слишком большой пакет"))?;
        } else {
            return Err(invalid(format!(
                "Неподдерживаемый тип файла: {}",
                from.display()
            )));
        }
    }
    Ok(())
}

fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        metadata.is_symlink()
    }
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

fn source_error(error: io::Error) -> HttpError {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        format!("Не удалось импортировать скилл. {error}"),
    )
}

fn storage_error(error: impl std::fmt::Display) -> HttpError {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("Не удалось открыть хранилище скиллов Lyra. {error}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_skills_roundtrip_binary_and_never_overwrite_existing(){
        let base=tempfile::tempdir().unwrap();
        let source=Store::new(base.path().join("source"));
        let target=Store::new(base.path().join("target"));
        let manifest="---\nname: custom\ndescription: Portable skill\n---\nInstructions";
        source.upload(vec![UploadedFile{path:"SKILL.md".into(),data:STANDARD.encode(manifest)},UploadedFile{path:"assets/data.bin".into(),data:STANDARD.encode([0u8,255,42])}]).unwrap();
        let names=target.import_portable(source.export_portable().unwrap()).unwrap();
        assert_eq!(names,vec!["custom".to_owned()]);
        assert_eq!(fs::read(target.directory.join("custom/assets/data.bin")).unwrap(),vec![0,255,42]);
        assert!(!target.enabled("custom").unwrap());
        target.set_enabled("custom",true).unwrap();
        assert!(target.import_portable(source.export_portable().unwrap()).unwrap().is_empty());
        assert!(target.enabled("custom").unwrap());
    }

    #[test]
    fn reads_bundled_skill_bodies_with_windows_line_endings() {
        for &(_,manifest) in BUILT_IN_SKILLS {
            let normalized = manifest.replace("\r\n", "\n");
            let (_, body) = split_frontmatter(&normalized).unwrap();
            let windows = format!("\u{feff}{}", normalized.replace('\n', "\r\n"));
            let (_, windows_body) = split_frontmatter(&windows).unwrap();
            assert!(!body.trim().is_empty());
            assert_eq!(windows_body.replace("\r\n", "\n"), body);
        }
        assert!(split_frontmatter("---\r\nname: broken").is_err());
        assert!(split_frontmatter("No manifest\n---\n").is_err());
    }

    #[test]
    fn refreshes_built_in_skills_alongside_imported_skills() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::new(temp.path().join("installed"));
        let ast_index = store.directory.join("ast-index");
        fs::create_dir_all(&ast_index).unwrap();
        let custom = "---\nname: ast-index\ndescription: Local version\n---\n";
        fs::write(ast_index.join(MANIFEST), custom).unwrap();

        let imported = store.directory.join("custom");
        fs::create_dir(&imported).unwrap();
        let imported_manifest = "---\nname: custom\ndescription: Imported skill\n---\n";
        fs::write(imported.join(MANIFEST), imported_manifest).unwrap();

        store.install_defaults().unwrap();
        store.install_defaults().unwrap();

        let skills = store.list().unwrap();
        assert_eq!(skills.len(), BUILT_IN_SKILLS.len() + 1);
        assert_eq!(
            fs::read_to_string(ast_index.join(MANIFEST)).unwrap(),
            BUILT_IN_SKILLS[0].1
        );
        assert_eq!(
            fs::read_to_string(imported.join(MANIFEST)).unwrap(),
            imported_manifest
        );
        assert!(skills.iter().any(|skill| skill.name == "post-code-review"));
        assert!(store.paths(None).unwrap().iter().all(|path| {
            !is_role_skill(
                path.parent()
                    .unwrap()
                    .file_name()
                    .unwrap()
                    .to_str()
                    .unwrap(),
            )
        }));
        assert_eq!(
            store.paths(Some(&["post-code-review".into()])).unwrap(),
            [fs::canonicalize(&store.directory)
                .unwrap()
                .join("post-code-review")
                .join(MANIFEST)]
        );
    }

    #[test]
    fn builtins_are_protected_but_can_be_disabled_and_reenabled() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("installed");
        let store = Store::new(directory.clone());
        store.install_defaults().unwrap();
        for &(name, _) in BUILT_IN_SKILLS {
            assert!(store.list().unwrap().iter().any(|skill| skill.name == name && skill.builtin));
            assert!(matches!(store.remove(name), Err((StatusCode::FORBIDDEN, _))));
            assert!(directory.join(name).join(MANIFEST).is_file());
            store.set_enabled(name, false).unwrap();
            assert!(!store.enabled(name).unwrap());
            assert!(store.paths(Some(&[name.into()])).unwrap_err().contains("disabled"));
        }
        let store = Store::new(directory.clone());
        store.install_defaults().unwrap();
        assert!(store.paths(None).unwrap().is_empty());
        for &(name, _) in BUILT_IN_SKILLS {
            assert!(!store.enabled(name).unwrap());
            store.set_enabled(name, true).unwrap();
            assert_eq!(store.paths(Some(&[name.into()])).unwrap().len(), 1);
        }
        assert!(store.remove("../outside").is_err());
    }

    #[test]
    fn imported_skills_can_be_removed_and_reinstalled() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("installed");
        let store = Store::new(directory.clone());
        store.install_defaults().unwrap();
        let upload = || vec![UploadedFile {
            path: MANIFEST.into(),
            data: STANDARD.encode("---\nname: custom\ndescription: Test\n---\n"),
        }];
        let skill = store.upload(upload()).unwrap();
        assert!(!skill.builtin);
        store.set_enabled("custom", false).unwrap();
        store.remove("custom").unwrap();
        assert!(!directory.join("custom").exists());
        let store = Store::new(directory);
        store.install_defaults().unwrap();
        assert!(!store.list().unwrap().iter().any(|skill| skill.name == "custom"));
        assert!(store.upload(upload()).unwrap().enabled);
    }

    #[test]
    fn dispatch_recommendations_and_admitted_names_share_enabled_snapshot(){
        let d=tempfile::tempdir().unwrap();
        let store=Store::new(d.path().join("skills"));
        store.install_defaults().unwrap();
        let (names,recommendations)=store.dispatch_catalog("ast-index structural symbols",5).unwrap();
        assert!(names.contains("ast-index"));
        assert!(recommendations.iter().any(|m|m.name=="ast-index"));
        assert!(recommendations.iter().all(|m|names.contains(&m.name)));
        store.set_enabled("ast-index",false).unwrap();
        let (names,recommendations)=store.dispatch_catalog("ast-index structural symbols",5).unwrap();
        assert!(!names.contains("ast-index"));
        assert!(recommendations.iter().all(|m|m.name!="ast-index"));
    }

    #[test]
    fn previously_removed_builtins_are_restored_disabled() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("installed");
        let store = Store::new(directory.clone());
        store.install_defaults().unwrap();
        fs::remove_dir_all(directory.join("ast-index")).unwrap();
        store.save_state(&SkillState {
            removed: BTreeSet::from(["ast-index".into()]),
            ..SkillState::default()
        }).unwrap();
        store.install_defaults().unwrap();
        assert!(directory.join("ast-index").join(MANIFEST).is_file());
        assert!(!store.enabled("ast-index").unwrap());
        assert!(store.state().unwrap().removed.is_empty());
    }

    #[test]
    fn bilingual_profiles_are_revision_bound_and_disabled_skills_are_not_ranked(){
        let temp=tempfile::tempdir().unwrap();
        let store=Store::new(temp.path().join("skills"));
        store.install_defaults().unwrap();
        let name="ast-index";
        store.set_enabled(name,false).unwrap();
        let pending=store.pending_profiles(20).unwrap().into_iter().find(|p|p.name==name).unwrap();
        let profile=SearchProfile{name:name.into(),revision:pending.revision,description_ru:"Поиск синтаксического дерева".into(),description_en:"Syntax tree search".into(),keywords_ru:vec!["синтаксическое дерево".into()],keywords_en:vec!["syntax tree".into()]};
        let mut incomplete=profile.clone();incomplete.keywords_ru.clear();
        assert!(store.save_profiles(vec![incomplete]).is_err());
        assert_eq!(store.save_profiles(vec![profile.clone()]).unwrap(),1);
        assert!(store.save_profiles(vec![profile.clone()]).is_err());
        assert!(store.pending_profiles(20).unwrap().iter().all(|p|p.name!=name));
        assert!(store.search("синтаксическое дерево",None,5).unwrap().iter().all(|p|p.name!=name));
        store.set_enabled(name,true).unwrap();
        assert_eq!(store.search("синтаксическое дерево",None,5).unwrap()[0].name,name);
        let file=store.directory.join(name).join(MANIFEST);
        let original=fs::read_to_string(&file).unwrap();
        fs::write(file,format!("{original}\nupdated")).unwrap();
        assert_eq!(store.pending_profiles(20).unwrap().into_iter().find(|p|p.name==name).unwrap().status,"stale");
        assert!(store.search("синтаксическое дерево",None,5).unwrap().iter().all(|p|p.name!=name));
        assert!(store.save_profiles(vec![profile.clone()]).is_err());
        let next=store.pending_profiles(20).unwrap().into_iter().find(|p|p.name==name).unwrap();
        let updated=SearchProfile{revision:next.revision,..profile};
        assert_eq!(store.save_profiles(vec![updated]).unwrap(),1);
        assert_eq!(store.search("синтаксическое дерево",None,5).unwrap()[0].name,name);
    }

    #[test]
    fn group_toggle_sets_all_members_and_preserves_independent_switches(){
        let temp=tempfile::tempdir().unwrap();
        let directory=temp.path().join("skills");
        let store=Store::new(directory.clone());store.install_defaults().unwrap();
        let first="ast-index";let second="post-code-review";
        store.set_enabled(second,false).unwrap();
        store.change_group(GroupAction::Create{name:"Dev".into(),members:vec![first.into(),second.into()]}).unwrap();
        assert!(store.enabled(first).unwrap());assert!(!store.enabled(second).unwrap());
        store.change_group(GroupAction::SetEnabled{name:"Dev".into(),enabled:false}).unwrap();
        assert!(!store.enabled(first).unwrap());assert!(!store.enabled(second).unwrap());
        assert!(store.read_text(first,MANIFEST,0).is_err());
        assert!(store.enabled_catalog().unwrap().iter().all(|(name,_)|name!=first&&name!=second));
        let reopened=Store::new(directory);
        reopened.change_group(GroupAction::SetEnabled{name:"Dev".into(),enabled:true}).unwrap();
        assert!(reopened.enabled(first).unwrap());assert!(reopened.enabled(second).unwrap());
        reopened.set_enabled(second,false).unwrap();
        assert!(reopened.enabled(first).unwrap());assert!(!reopened.enabled(second).unwrap());
        reopened.change_group(GroupAction::Create{name:"Other".into(),members:vec![first.into()]}).unwrap();
        assert!(!reopened.groups().unwrap()["Dev"].contains(first));
        reopened.change_group(GroupAction::Rename{name:"Other".into(),new_name:"Tools".into()}).unwrap();
        reopened.change_group(GroupAction::Edit{name:"Tools".into(),new_name:"Tools".into(),members:vec![second.into()]}).unwrap();
        assert!(reopened.groups().unwrap()["Tools"].contains(second));
        assert!(!reopened.groups().unwrap()["Tools"].contains(first));
        reopened.change_group(GroupAction::Delete{name:"Tools".into()}).unwrap();
        assert!(reopened.enabled(first).unwrap());
        assert!(!reopened.enabled(second).unwrap());
    }

    #[test]
    fn uploads_nested_binary_files_and_rejects_paths_outside_the_package() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::new(temp.path().join("installed"));
        let file = |path: &str, bytes: &[u8]| UploadedFile {
            path: path.into(),
            data: STANDARD.encode(bytes),
        };
        let manifest = || file(MANIFEST, b"---\nname: uploaded\ndescription: Test\n---\n");
        for path in [
            "../escape",
            "assets/../../escape",
            "/absolute",
            "C:/absolute",
            "assets\\escape",
            "NUL.txt",
        ] {
            assert!(store.upload(vec![manifest(), file(path, b"data")]).is_err());
            assert_eq!(fs::read_dir(&store.directory).unwrap().count(), 0);
        }
        let bytes = [0, 1, 128, 255];
        let skill = store
            .upload(vec![manifest(), file("assets/nested/data.bin", &bytes)])
            .unwrap();
        assert_eq!(skill.name, "uploaded");
        let paths = store.paths(None).unwrap();
        assert_eq!(
            fs::read(paths[0].parent().unwrap().join("assets/nested/data.bin")).unwrap(),
            bytes,
        );
        assert!(matches!(
            store.upload(vec![manifest()]),
            Err((StatusCode::CONFLICT, _))
        ));
    }

    #[test]
    fn installs_a_snapshot_with_supporting_files_and_rejects_duplicates() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source folder");
        fs::create_dir_all(source.join("references")).unwrap();
        fs::write(
            source.join(MANIFEST),
            "---\r\nname: project-check\r\ndescription: >-\r\n  Check the project\r\n  before release.\r\n---\r\n# Guide\r\n",
        ).unwrap();
        fs::write(source.join("references/checks.md"), "checks").unwrap();
        fs::create_dir_all(source.join("assets/fonts")).unwrap();
        let font = [0, 1, 0, 0, 128, 255, 0];
        fs::write(source.join("assets/fonts/Test.ttf"), font).unwrap();

        let store = Store::new(temp.path().join("installed"));
        assert!(store.paths(None).unwrap().is_empty());
        let installed = store.install(&source).unwrap();
        assert_eq!(installed.description, "Check the project before release.");
        assert_eq!(installed.package_files, Some(3));
        assert!(matches!(
            store.install(&source),
            Err((StatusCode::CONFLICT, _))
        ));
        fs::remove_dir_all(source).unwrap();

        let paths = store.paths(Some(&["project-check".into()])).unwrap();
        assert_eq!(paths, store.paths(None).unwrap());
        assert!(paths[0].is_file());
        let checks = paths[0].parent().unwrap().join("references/checks.md");
        assert_eq!(fs::read_to_string(checks).unwrap(), "checks");
        let resource = resource_path(&paths, "project-check", "assets/fonts/Test.ttf").unwrap();
        assert_eq!(fs::read(resource).unwrap(), font);
        assert!(resource_path(&paths, "project-check", "../outside").is_err());
        assert!(resource_path(&paths, "project-check", "assets/fonts").is_err());
        assert!(resource_path(&[], "project-check", "assets/fonts/Test.ttf").is_err());
        assert!(store.paths(Some(&[])).unwrap().is_empty());
        assert!(store.paths(Some(&["unknown".into()])).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_copy_does_not_leave_a_partial_installation() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        fs::create_dir(&source).unwrap();
        fs::write(
            source.join(MANIFEST),
            "---\nname: sample\ndescription: Example\n---\n",
        )
        .unwrap();
        std::os::unix::fs::symlink(temp.path(), source.join("link")).unwrap();
        let store = Store::new(temp.path().join("installed"));
        assert!(store.install(&source).is_err());
        assert_eq!(fs::read_dir(&store.directory).unwrap().count(), 0);
    }
}

#[cfg(test)]
mod selected_skill_tests {
    use super::*;

    #[test]
    fn catalog_and_loader_use_only_selected_names() {
        let temp = tempfile::tempdir().unwrap();
        let package = temp.path().join("canvas-design");
        fs::create_dir(&package).unwrap();
        let path = package.join("SKILL.md");
        fs::write(&path, "---\nname: canvas-design\ndescription: Compose original visual designs\n---\nUse an original composition.").unwrap();
        let paths = [path.clone()];
        let catalog = prompt_catalog(&paths).unwrap();
        assert!(catalog.contains("canvas-design: Compose original visual designs"));
        assert_eq!(selected_manifest(&paths, "canvas-design").unwrap(), path.as_path());
        assert!(selected_manifest(&paths, "../canvas-design").is_err());
        assert!(selected_manifest(&[], "canvas-design").unwrap_err().contains("SKILL_NOT_AVAILABLE"));
    }
}

#[cfg(test)]
mod client_context_tests {
    use super::*;
    #[test]fn retired_role_skills_are_ignored_and_ordinary_resources_remain_enabled(){
        let dir=tempfile::tempdir().unwrap();
        let store=Store::new(dir.path().join("skills"));
        store.install_defaults().unwrap();
        assert!(!store.directory.join("lyra-review").exists());
        let legacy=store.directory.join("lyra-review");
        fs::create_dir(&legacy).unwrap();
        let old="---\nname: lyra-review\ndescription: Old role\n---\nLegacy instructions";
        fs::write(legacy.join(MANIFEST),old).unwrap();
        let mut state=SkillState::default();
        state.disabled.insert("lyra-review".into());
        state.groups.insert("legacy".into(),BTreeSet::from(["lyra-review".into(),"ast-index".into()]));
        store.save_state(&state).unwrap();
        store.install_defaults().unwrap();
        assert_eq!(fs::read_to_string(legacy.join(MANIFEST)).unwrap(),old);
        assert!(store.list().unwrap().iter().all(|s|!is_role_skill(&s.name)));
        assert!(store.enabled_catalog().unwrap().iter().all(|(name,_)|!is_role_skill(name)));
        assert!(store.pending_profiles(20).unwrap().iter().all(|p|!is_role_skill(&p.name)));
        assert_eq!(store.groups().unwrap()["legacy"],BTreeSet::from(["ast-index".to_owned()]));
        assert!(!store.state().unwrap().disabled.contains("lyra-review"));
        assert!(!store.read_text("ast-index","SKILL.md",0).unwrap().0.is_empty());
        assert!(store.read_text("ast-index","../lyra-review/SKILL.md",0).is_err());
        assert!(store.read_text("lyra-review","SKILL.md",0).is_err());
        assert!(store.set_enabled("lyra-review",true).is_err());
        assert!(store.upload(vec![UploadedFile{path:MANIFEST.into(),data:STANDARD.encode("---\nname: lyra-fix\ndescription: Retired\n---\n")}]).is_err());
        assert!(store.export_portable().unwrap().is_empty());
        store.set_enabled("ast-index",false).unwrap();
        assert!(store.read_text("ast-index","SKILL.md",0).is_err());
    }
}
