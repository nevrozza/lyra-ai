use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs,
    hash::{DefaultHasher, Hasher},
    io::{self, BufRead, BufReader, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
};

use axum::{
    Json, Router,
    extract::{Path as RoutePath, State},
    http::StatusCode,
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{benchmark, context, run::CHAT_THINKING_LIMIT, storage::FileStamp};

use super::App;

mod chat;
mod history;
pub(super) mod folder_picker;
pub(super) mod group_context;
pub(super) mod queue;
pub(super) mod write_scope;

// Stable IDs are shared by project submissions, dashboard chats and MCP sessions.
pub(super) fn is_session_id(value: &str) -> bool {
    (1..=80).contains(&value.len())
        && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

type HttpError = (StatusCode, String);
type Result<T> = std::result::Result<T, HttpError>;

pub(super) struct Store {
    directory: PathBuf,
    lock: Mutex<()>,
    cache: crate::storage::JsonCache<Catalog>,
    // One recent rendered history per view. Dashboard previews and compact
    // MCP history must never share a cached representation.
    history_cache: Mutex<[Option<Arc<HistorySnapshot>>; 2]>,
}

struct HistorySnapshot {
    project_id: u64,
    session_id: u64,
    catalog: Weak<Catalog>,
    stamp: FileStamp,
    offset: u64,
    prefix_digest: u64,
    state: HistoryState,
}

// Store the parser state before adding synthetic trailing messages. A later
// tool result may update an earlier tool card, and new timestamps may move
// stop notices into the middle of the visible history.
#[derive(Clone, Default)]
struct HistoryState {
    messages: VecDeque<Message>,
    pending_origin: Option<MessageOriginEntry>,
    skill_reads: SkillReads,
    turn_model: Option<String>,
    model_aliases: Option<HashMap<String, String>>,
    saw_queued_prompt: bool,
    consumed_stops: usize,
}

impl HistoryState {
    fn render(&self, queued: Option<Message>, status: Option<Message>, stops: &[u64]) -> VecDeque<Message> {
        let mut messages = self.messages.clone();
        if !self.saw_queued_prompt && messages.len() < 100
            && let Some(message) = queued
        {
            messages.push_front(message);
        }
        for &timestamp in &stops[self.consumed_stops..] {
            push_user_stop(&mut messages, timestamp);
        }
        if let Some(message) = status {
            if messages.len() == 100 { messages.pop_front(); }
            messages.push_back(message);
        }
        messages
    }
}

fn history_aliases(benchmarks: &benchmark::Store) -> io::Result<HashMap<String, String>> {
    Ok(benchmarks.known_models()?.into_iter().map(|name| (context::alias(&name), name)).collect())
}

#[derive(Clone, Default, Deserialize, Serialize)]
pub(super) struct Catalog {
    next_id: u64,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    user_stops: HashMap<u64, Vec<u64>>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    group_memory: HashMap<u64, group_context::GroupMemory>,
    pub(super) projects: Vec<Project>,
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Project {
    pub(super) id: u64,
    pub(super) name: String,
    pub(super) folders: Vec<PathBuf>,
    pub(super) sessions: Vec<Session>,
    #[serde(default)]
    archived: bool,
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct ChatGroup {
    id: u64,
    name: String,
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Session {
    pub(super) id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    group: Option<ChatGroup>,
    name: String,
    folder: PathBuf,
    #[serde(default)]
    archived: bool,
    #[serde(default)]
    mode: ChatMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    job: Option<queue::Job>,
}

#[derive(Clone, Copy, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ChatMode {
    Chat,
    #[default]
    Work,
}

impl ChatMode {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Work => "work",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SaveProject {
    id: Option<u64>,
    name: String,
    folders: Option<Vec<PathBuf>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NewSession {
    project_id: u64,
    group_id: Option<u64>,
    group_name: Option<String>,
    group_brief: Option<String>,
    name: String,
    #[serde(default)]
    mode: ChatMode,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SessionSettings {
    project_id: u64,
    project_session_id: u64,
    name: String,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SessionKey {
    pub(super) project_id: u64,
    pub(super) project_session_id: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SetSessionMode {
    project_id: u64,
    project_session_id: u64,
    mode: ChatMode,
}

#[derive(Serialize)]
pub(super) struct SessionMode {
    project_id: u64,
    project_session_id: u64,
    mode: ChatMode,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Archive {
    project_id: u64,
    project_session_id: Option<u64>,
    group_id: Option<u64>,
    archived: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteArchived {
    project_id: u64,
    project_session_id: Option<u64>,
    group_id: Option<u64>,
    #[serde(default)]
    archived_chats_only: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RestoreArchivedChats {
    project_id: u64,
}

#[derive(Serialize)]
struct DeletedArchive {
    deleted_session_ids: Vec<u64>,
    history_cleanup_failed: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GroupSettings {
    project_id: u64,
    group_id: u64,
    name: String,
}

#[derive(Clone, Serialize)]
pub(super) struct Message {
    role: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    usage: Option<MessageUsage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    timestamp: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool: Option<ToolTrace>,
    text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    origin: Option<MessageOrigin>,
    #[serde(skip_serializing_if = "Option::is_none")]
    request_id: Option<String>,
}

#[derive(Clone, Copy, Serialize)]
struct MessageUsage {
    #[serde(skip_serializing_if = "Option::is_none")]
    input_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_tokens: Option<u64>,
}

fn message_usage(message: &Value) -> Option<MessageUsage> {
    let usage = &message["usage"];
    // Use the same total-input definition as the Pi diagnostics.
    let input_tokens = usage["input"].as_u64().map(|input| input
        .saturating_add(usage["cacheRead"].as_u64().unwrap_or_default())
        .saturating_add(usage["cacheWrite"].as_u64().unwrap_or_default()));
    let output_tokens = usage["output"].as_u64();
    (input_tokens.is_some() || output_tokens.is_some()).then_some(MessageUsage { input_tokens, output_tokens })
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum MessageOrigin {
    Dashboard,
    Orchestrator,
    Lyra,
}

impl MessageOrigin {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Dashboard => "dashboard",
            Self::Orchestrator => "orchestrator",
            Self::Lyra => "lyra",
        }
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MessageOriginEntry {
    message_timestamp: u64,
    origin: MessageOrigin,
    request_id: Option<String>,
    model: Option<String>,
}

pub(super) struct Task {
    pub(super) project: Project,
    pub(super) workspace: PathBuf,
    pub(super) folders: Vec<PathBuf>,
    pub(super) session_file: Option<PathBuf>,
    pub(super) mode: Option<ChatMode>,
    pub(super) session_id: Option<u64>,
}

pub(super) fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/projects", get(list).post(save))
        .route("/projects/pick-folder", post(folder_picker::pick))
        .route("/projects/sessions", post(create_session))
        .route("/projects/sessions/settings", post(update_session_settings))
        .route("/projects/sessions/mode", post(update_session_mode))
        .route("/projects/archive", post(archive))
        .route("/projects/archive/delete", post(delete_archived))
        .route("/projects/archive/restore-chats", post(restore_archived_chats))
        .route("/projects/groups/settings", post(update_group))
        .route("/projects/{project_id}/groups/{group_id}/context", get(read_group_context))
        .route("/projects/groups/context", post(update_group_context))
        .route("/projects/{project_id}/sessions/{session_id}", get(history))
        .route("/projects/run", post(chat::run_project_chat))
        .route("/projects/run/stop", post(chat::stop_project_chat))
        .route("/projects/tasks", post(queue::enqueue_http))
        .route("/projects/tasks/cancel", post(queue::cancel_http))
        .route("/projects/tasks/retry", post(queue::retry_http))
}

async fn read_group_context(
    State(app): State<Arc<App>>,
    RoutePath((project_id, group_id)): RoutePath<(u64, u64)>,
) -> Result<Json<group_context::Document>> {
    work(app, move |app| app.projects.group_context(group_context::GroupKey { project_id, group_id })).await.map(Json)
}

async fn update_group_context(
    State(app): State<Arc<App>>,
    Json(input): Json<group_context::UpdateBrief>,
) -> Result<Json<group_context::Document>> {
    work(app, move |app| set_group_context(app, input)).await.map(Json)
}

pub(super) fn set_group_context(app: &App, input: group_context::UpdateBrief) -> Result<group_context::Document> {
    let document = app.projects.update_group_brief(input)?;
    app.task.send_modify(crate::run::Snapshot::projects_changed);
    Ok(document)
}

async fn list(State(app): State<Arc<App>>) -> Result<Json<Catalog>> {
    work(app, |app| app.projects.catalog_summary())
        .await
        .map(Json)
}

async fn save(
    State(app): State<Arc<App>>,
    Json(input): Json<SaveProject>,
) -> Result<Json<Project>> {
    work(app, |app| save_project(app, input)).await.map(Json)
}

async fn create_session(
    State(app): State<Arc<App>>,
    Json(input): Json<NewSession>,
) -> Result<Json<Session>> {
    work(app, |app| add_session(app, input)).await.map(Json)
}

async fn update_session_settings(
    State(app): State<Arc<App>>,
    Json(input): Json<SessionSettings>,
) -> Result<Json<Session>> {
    work(app, |app| set_session_settings(app, input))
        .await
        .map(Json)
}

async fn update_session_mode(
    State(app): State<Arc<App>>,
    Json(input): Json<SetSessionMode>,
) -> Result<Json<SessionMode>> {
    work(app, |app| set_session_mode(app, input))
        .await
        .map(Json)
}

async fn update_group(State(app): State<Arc<App>>, Json(input): Json<GroupSettings>) -> Result<Json<Project>> {
    work(app, |app| {
        let project = app.projects.rename_group(input)?;
        app.task.send_modify(crate::run::Snapshot::projects_changed);
        Ok(Json(project.summary()))
    }).await
}

async fn archive(State(app): State<Arc<App>>, Json(input): Json<Archive>) -> Result<Json<Project>> {
    work(app, |app| set_archive(app, input)).await.map(Json)
}

async fn restore_archived_chats(State(app): State<Arc<App>>, Json(input): Json<RestoreArchivedChats>) -> Result<Json<Project>> {
    work(app, move |app| {
        let project = app.projects.restore_archived_chats(input.project_id)?;
        app.task.send_modify(crate::run::Snapshot::projects_changed);
        Ok(Json(project.summary()))
    }).await
}

async fn delete_archived(State(app): State<Arc<App>>, Json(input): Json<DeleteArchived>) -> Result<Json<DeletedArchive>> {
    work(app, move |app| {
        let deleted = app.projects.delete_archived(input, |id| app.task.borrow().project_chat_active(id))?;
        app.task.send_modify(crate::run::Snapshot::projects_changed);
        Ok(Json(deleted))
    }).await
}

async fn history(
    State(app): State<Arc<App>>,
    RoutePath((project_id, project_session_id)): RoutePath<(u64, u64)>,
) -> Result<Json<VecDeque<Message>>> {
    work(app, move |app| {
        app.projects.history(
            SessionKey {
                project_id,
                project_session_id,
            },
            &app.benchmarks,
            true,
        )
    })
    .await
    .map(Json)
}

pub(super) async fn work<T: Send + 'static>(
    app: Arc<App>,
    job: impl FnOnce(&App) -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(move || job(&app))
        .await
        .map_err(storage)?
}

pub(super) fn save_project(app: &App, input: SaveProject) -> Result<Project> {
    let project = app.projects.save(input)?;
    app.task.send_modify(crate::run::Snapshot::projects_changed);
    Ok(project.summary())
}

pub(super) fn add_session(app: &App, input: NewSession) -> Result<Session> {
    let session = app.projects.create_session(input)?;
    app.task.send_modify(crate::run::Snapshot::projects_changed);
    Ok(session.summary())
}

pub(super) fn set_session_settings(app: &App, input: SessionSettings) -> Result<Session> {
    if app.task.borrow().project_chat_active(input.project_session_id) {
        return Err(invalid("Дождитесь завершения ответа перед изменением настроек."));
    }
    let session = app.projects.set_session_settings(input)?;
    app.task.send_modify(crate::run::Snapshot::projects_changed);
    Ok(session.summary())
}

pub(super) fn set_session_mode(app: &App, input: SetSessionMode) -> Result<SessionMode> {
    let mode = app.projects.set_session_mode(input)?;
    app.task.send_modify(crate::run::Snapshot::projects_changed);
    Ok(mode)
}

pub(super) fn set_archive(app: &App, input: Archive) -> Result<Project> {
    if input.archived {
        let catalog = app.projects.list()?;
        let project = catalog.projects.iter().find(|project| project.id == input.project_id)
            .ok_or_else(|| missing("Project"))?;
        let snapshot = app.task.borrow();
        if project.sessions.iter().any(|session| {
            input.project_session_id.is_none_or(|id| session.id == id)
                && input.group_id.is_none_or(|id| session.group.as_ref().is_some_and(|group| group.id == id))
                && snapshot.project_chat_active(session.id)
        }) {
            return Err(invalid("Дождитесь завершения работы чатов перед архивацией."));
        }
    }
    let project = app.projects.set_archive(input)?;
    app.task.send_modify(crate::run::Snapshot::projects_changed);
    Ok(project.summary())
}

impl Store {
    pub(super) fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            lock: Mutex::new(()),
            cache: Default::default(),
            history_cache: Default::default(),
        }
    }

    // A compute-only catalog is separate from all desktop projects and cannot
    // be repurposed as local work. The server pins its Node binding at startup.
    pub(super) fn ensure_compute_project(&self) -> Result<u64> {
        let catalog = self.snapshot()?;
        match catalog.projects.as_slice() {
            [] => self.save(SaveProject { id: None, name: "Remote workspace".into(), folders: None }).map(|p| p.id),
            [project] if project.folders.is_empty() && !project.archived => Ok(project.id),
            _ => Err(invalid("Compute-only catalog must contain exactly one active folderless project")),
        }
    }

    pub(super) fn add_compute_project(&self, name: String) -> Result<u64> {
        self.save(SaveProject { id: None, name, folders: None }).map(|project| project.id)
    }

    fn snapshot(&self) -> Result<Arc<Catalog>> {
        let path = self.directory.join("projects.json");
        self.cache.read(&path, || self.read_disk()).map_err(storage)
    }

    pub(super) fn list(&self) -> Result<Catalog> {
        self.snapshot().map(|value| (*value).clone())
    }

    fn read_disk(&self) -> io::Result<Catalog> {
        match fs::read(self.directory.join("projects.json")) {
            Ok(bytes) => {
                let mut catalog: Catalog = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
                for project in &mut catalog.projects {
                    project.restore_legacy_groups();
                }
                Ok(catalog)
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Catalog::default()),
            Err(error) => Err(error),
        }
    }

    pub(super) fn catalog_summary(&self) -> Result<Catalog> {
        let catalog = self.snapshot()?;
        Ok(Catalog {
            next_id: catalog.next_id,
            user_stops: catalog.user_stops.clone(),
            group_memory: HashMap::new(),
            projects: catalog.projects.iter().cloned().map(Project::summary).collect(),
        })
    }

    fn change<T>(&self, update: impl FnOnce(&mut Catalog) -> Result<T>) -> Result<T> {
        let _guard = self.lock.lock().expect("project store lock");
        let mut catalog = self.read_disk().map_err(storage)?;
        let result = update(&mut catalog)?;
        self.persist_catalog(&catalog)?;
        Ok(result)
    }

    fn persist_catalog(&self, catalog: &Catalog) -> Result<()> {
        crate::storage::write_json(&self.directory.join("projects.json"), catalog).map_err(storage)?;
        self.cache.invalidate();
        Ok(())
    }

    // Hold the same catalog lock as save/enqueue across scope validation,
    // folder creation and publication. A stale worker cannot mutate its old
    // workspace after another chat has claimed the first project directory.
    pub(super) fn guarded_mutation(
        &self,
        task: &Task,
        skills: &[PathBuf],
        versions: &mut write_scope::FileVersions,
        request: &str,
        claim: impl FnOnce(&Path) -> io::Result<bool>,
        release: impl FnOnce(&Path),
    ) -> io::Result<Option<PathBuf>> {
        let _guard = self.lock.lock().expect("project store lock");
        let as_io = |(_, message): HttpError| io::Error::other(message);
        let mut catalog = self.read_disk()?;
        let index = catalog.projects.iter().position(|project| project.id == task.project.id)
            .ok_or_else(|| io::Error::other("Project not found"))?;
        let project = &catalog.projects[index];
        project.ensure_active().map_err(as_io)?;
        let session_id = task.session_id.ok_or_else(|| io::Error::other("Saved Work chat required"))?;
        let session = project.session(session_id).map_err(as_io)?;
        session.ensure_active().map_err(as_io)?;
        if session.mode != ChatMode::Work {
            return Err(io::Error::other("Chat is no longer in Work mode"));
        }
        if project.folders != task.project.folders {
            return Err(io::Error::other("WORKSPACE_CHANGED: the project working folder changed. Finish this run and continue in the saved chat with the new workspace."));
        }
        let value: Value = serde_json::from_str(request)?;
        let bootstrap = value["tool"] == "mkdir"
            && project.folders.is_empty()
            && !project.sessions.iter().any(|session| session.job.as_ref().is_some_and(queue::Job::pending))
            && fs::read_dir(&task.workspace)?.next().is_none();
        if !bootstrap {
            write_scope::mutate_with_skills(&task.workspace, &task.folders, skills, versions, request, claim, release)?;
            return Ok(None);
        }

        let raw = value["path"].as_str().ok_or_else(|| io::Error::other("mkdir requires path"))?;
        let path = Path::new(raw);
        if path.as_os_str().is_empty() || path.components().any(|part| match part {
            std::path::Component::ParentDir | std::path::Component::CurDir => true,
            std::path::Component::Prefix(_) | std::path::Component::RootDir => !path.is_absolute(),
            _ => false,
        }) {
            return Err(io::Error::other("Use a concrete directory path without . or .."));
        }
        let requested = if path.is_absolute() { path.to_path_buf() } else { task.workspace.join(path) };
        let parent = requested.parent().ok_or_else(|| io::Error::other("Choose a new directory under an existing parent"))?;
        let leaf = requested.file_name().ok_or_else(|| io::Error::other("Choose a new directory, not a filesystem root"))?;
        // The parent must already exist. Resolve it first, then validate the
        // new leaf with the same guarded path rules used for ordinary mkdir.
        let parent = canonical_folder(parent).map_err(as_io)?;
        let target = write_scope::resolve(&parent, Path::new(leaf), true)?;
        let data = self.directory.parent().unwrap_or(&self.directory).canonicalize()?;
        let own_workspace = task.workspace.canonicalize()?;
        if target.starts_with(&data) && !target.starts_with(&own_workspace) {
            return Err(io::Error::other("Cannot initialize a workspace inside Lyra's private data directory"));
        }
        // Do not claim an existing directory via the bootstrap exception.
        match fs::symlink_metadata(&target) {
            Ok(_) => return Err(io::Error::other("The directory already exists; register it explicitly instead")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let newly_claimed = claim(&target)?;
        let result = (|| {
            fs::create_dir(&target)?;
            let result: io::Result<PathBuf> = (|| {
                let folder = canonical_folder(&target).map_err(as_io)?;
                catalog.projects[index].folders = vec![folder.clone()];
                self.persist_catalog(&catalog).map_err(as_io)?;
                Ok(folder)
            })();
            if result.is_err() {
                // Never recursively delete anything on failure.
                let _ = fs::remove_dir(&target);
            }
            result
        })();
        if newly_claimed { release(&target); }
        result.map(Some)
    }

    fn save(&self, input: SaveProject) -> Result<Project> {
        let name = checked_name(input.name)?;
        let folders = if let Some(paths) = input.folders {
            if paths.len() > 16 {
                return Err(invalid("Specify at most 16 project folders"));
            }
            let mut folders = Vec::new();
            for path in paths {
                let folder = canonical_folder(&path)?;
                if !folders.contains(&folder) {
                    folders.push(folder);
                }
            }
            Some(folders)
        } else {
            None
        };

        self.change(|catalog| {
            if let Some(id) = input.id {
                let project = catalog
                    .projects
                    .iter_mut()
                    .find(|project| project.id == id)
                    .ok_or_else(|| missing("Project"))?;
                project.ensure_active()?;
                if let Some(folders) = folders {
                    let keeps_internal_workspace = project.folders.is_empty() && folders.is_empty();
                    if !keeps_internal_workspace && project.sessions.iter().any(|session|
                        session.job.as_ref().is_some_and(queue::Job::pending) && !folders.contains(&session.folder))
                    {
                        return Err(invalid("Нельзя убрать рабочую папку незавершённой задачи."));
                    }
                    project.folders = folders;
                }
                project.name = name;
                return Ok(project.clone());
            }
            catalog.next_id += 1;
            let project = Project {
                id: catalog.next_id,
                name,
                folders: folders.unwrap_or_default(),
                sessions: Vec::new(),
                archived: false,
            };
            catalog.projects.push(project.clone());
            Ok(project)
        })
    }

    fn workspace(&self, project: &Project, requested: Option<&Path>) -> Result<PathBuf> {
        if !project.folders.is_empty() {
            return project.registered_workspace(requested);
        }

        // Project names can change and are not filesystem paths. Keep the
        // fallback stable by ID and separate from project metadata and chats.
        let relative = Path::new("workspaces").join(project.id.to_string());
        let workspace = write_scope::resolve(&self.directory, &relative, true).map_err(storage)?;
        if let Some(requested) = requested {
            let requested = canonical_folder(requested)?;
            if canonical_folder(&workspace).ok().as_ref() != Some(&requested) {
                return Err(invalid("Choose the project's internal workspace or register a folder first"));
            }
            return Ok(requested);
        }
        fs::create_dir_all(&workspace).map_err(storage)?;
        canonical_folder(&workspace)
    }

    fn create_session(&self, input: NewSession) -> Result<Session> {
        let name = checked_name(input.name)?;
        self.change(|catalog| {
            let project = catalog
                .projects
                .iter_mut()
                .find(|project| project.id == input.project_id)
                .ok_or_else(|| missing("Project"))?;
            project.ensure_active()?;
            let folder = self.workspace(project, None)?;
            let group = choose_group(project, &mut catalog.next_id, input.group_id, input.group_name)?;
            group_context::initialize_brief(&mut catalog.group_memory, group.as_ref(), input.group_id, input.group_brief)?;
            catalog.next_id += 1;
            let session = Session {
                id: catalog.next_id,
                group,
                name,
                folder,
                archived: false,
                mode: input.mode,
                job: None,
            };
            project.sessions.push(session.clone());
            Ok(session)
        })
    }

    fn set_session_settings(&self, input: SessionSettings) -> Result<Session> {
        self.change(|catalog| {
            let project = catalog
                .projects
                .iter_mut()
                .find(|project| project.id == input.project_id)
                .ok_or_else(|| missing("Project"))?;
            project.ensure_active()?;
            if project.has_pending_task(input.project_session_id) {
                return Err(invalid("Дождитесь завершения задачи перед изменением настроек."));
            }
            let session = project
                .sessions
                .iter_mut()
                .find(|session| session.id == input.project_session_id)
                .ok_or_else(|| missing("Session"))?;
            session.ensure_active()?;
            session.name = checked_name(input.name)?;
            Ok(session.clone())
        })
    }

    pub(super) fn session_mode(&self, key: SessionKey) -> Result<SessionMode> {
        let catalog = self.snapshot()?;
        let project = catalog
            .projects
            .iter()
            .find(|project| project.id == key.project_id)
            .ok_or_else(|| missing("Project"))?;
        Ok(SessionMode {
            project_id: key.project_id,
            project_session_id: key.project_session_id,
            mode: project.session(key.project_session_id)?.mode,
        })
    }

    fn set_session_mode(&self, input: SetSessionMode) -> Result<SessionMode> {
        self.change(|catalog| {
            let project = catalog
                .projects
                .iter_mut()
                .find(|project| project.id == input.project_id)
                .ok_or_else(|| missing("Project"))?;
            project.ensure_active()?;
            if input.mode == ChatMode::Chat && project.has_pending_task(input.project_session_id) {
                return Err((
                    StatusCode::CONFLICT,
                    "Задача в очереди использует Work до завершения или отмены.".into(),
                ));
            }
            let session = project
                .sessions
                .iter_mut()
                .find(|session| session.id == input.project_session_id)
                .ok_or_else(|| missing("Session"))?;
            session.ensure_active()?;
            session.mode = input.mode;
            Ok(SessionMode {
                project_id: input.project_id,
                project_session_id: input.project_session_id,
                mode: session.mode,
            })
        })
    }

    fn rename_group(&self, input: GroupSettings) -> Result<Project> {
        let name = checked_name(input.name)?;
        self.change(|catalog| {
            let project = catalog.projects.iter_mut().find(|project| project.id == input.project_id)
                .ok_or_else(|| missing("Project"))?;
            project.ensure_active()?;
            let mut found = false;
            for session in &mut project.sessions {
                if let Some(group) = &mut session.group
                    && group.id == input.group_id
                {
                    found = true;
                    group.name = name.clone();
                }
            }
            if !found { return Err(missing("Group")); }
            Ok(project.clone())
        })
    }

    fn set_archive(&self, input: Archive) -> Result<Project> {
        self.change(|catalog| {
            let project = catalog
                .projects
                .iter_mut()
                .find(|project| project.id == input.project_id)
                .ok_or_else(|| missing("Project"))?;
            if input.group_id.is_some() && input.project_session_id.is_some() {
                return Err(invalid("Укажите group_id или project_session_id, но не оба."));
            }
            if let Some(id) = input.group_id {
                project.ensure_active()?;
                let members: Vec<_> = project.sessions.iter()
                    .filter(|session| session.group.as_ref().is_some_and(|group| group.id == id))
                    .map(|session| session.id).collect();
                if members.is_empty() { return Err(missing("Group")); }
                if input.archived && members.iter().any(|id| project.has_pending_task(*id)) {
                    return Err(invalid("Остановите задачи группы перед архивацией."));
                }
                for session in &mut project.sessions {
                    if members.contains(&session.id) {
                        session.archived = input.archived;
                    }
                }
            } else if let Some(id) = input.project_session_id {
                project.ensure_active()?;
                if input.archived && project.has_pending_task(id) {
                    return Err(invalid("Остановите задачу перед архивацией."));
                }
                let session = project
                    .sessions
                    .iter_mut()
                    .find(|session| session.id == id)
                    .ok_or_else(|| missing("Session"))?;
                session.archived = input.archived;
            } else {
                if input.archived
                    && project
                        .sessions
                        .iter()
                        .any(|session| session.job.as_ref().is_some_and(queue::Job::pending))
                {
                    return Err(invalid("Остановите задачи проекта перед архивацией."));
                }
                project.archived = input.archived;
            }
            Ok(project.clone())
        })
    }

    fn restore_archived_chats(&self, project_id: u64) -> Result<Project> {
        self.change(|catalog| {
            let project = catalog.projects.iter_mut().find(|project| project.id == project_id)
                .ok_or_else(|| missing("Project"))?;
            project.ensure_active()?;
            for session in &mut project.sessions {
                session.archived = false;
            }
            Ok(project.clone())
        })
    }

    // Only Lyra metadata and session logs are deleted. Never remove registered
    // folders, internal workspaces, artifacts, or paths supplied by a client.
    fn delete_archived(&self, input: DeleteArchived, active: impl Fn(u64) -> bool) -> Result<DeletedArchive> {
        let ids = self.change(|catalog| {
            if input.project_session_id.is_some() && input.group_id.is_some() {
                return Err(invalid("Укажите чат или группу, но не оба."));
            }
            let index = catalog.projects.iter().position(|project| project.id == input.project_id)
                .ok_or_else(|| missing("Project"))?;
            let project = &catalog.projects[index];
            if input.archived_chats_only {
                if input.project_session_id.is_some() || input.group_id.is_some() {
                    return Err(invalid("Массовое удаление архивных чатов не принимает чат или группу."));
                }
                project.ensure_active()?;
            }
            let whole_project = !input.archived_chats_only && input.project_session_id.is_none() && input.group_id.is_none();
            if whole_project && !project.archived {
                return Err(invalid("Сначала переместите проект в архив."));
            }
            let mut ids: HashSet<u64> = project.sessions.iter().filter(|session| {
                (!input.archived_chats_only || session.archived)
                    && input.project_session_id.is_none_or(|id| session.id == id)
                    && input.group_id.is_none_or(|id| session.group.as_ref().is_some_and(|group| group.id == id))
            }).map(|session| session.id).collect();
            if !whole_project && ids.is_empty() {
                if input.archived_chats_only { return Ok(Vec::new()); }
                return Err(missing("Chat or group"));
            }
            // Queue owners and their execution chats are one logical record.
            // Expand the deletion set before validating archival and activity.
            loop {
                let before = ids.len();
                for session in &project.sessions {
                    if let Some(chat) = session.job.as_ref().and_then(|job| job.chat_session_id) {
                        if ids.contains(&session.id) || ids.contains(&chat) {
                            ids.insert(session.id);
                            ids.insert(chat);
                        }
                    }
                }
                if ids.len() == before { break; }
            }
            for session in &project.sessions {
                if ids.contains(&session.id) {
                    if !project.archived && !session.archived {
                        return Err(invalid("Сначала архивируйте все связанные чаты и задачи."));
                    }
                    if active(session.id) || project.has_pending_task(session.id) {
                        return Err(invalid("Дождитесь завершения связанных задач перед удалением."));
                    }
                } else if session.job.as_ref().is_some_and(|job| {
                    job.prerequisites().iter().any(|id| ids.contains(id))
                        || job.workflow_root().is_some_and(|id| ids.contains(&id))
                }) {
                    return Err(invalid("На этот чат ссылаются другие задачи. Удалите их сначала или удалите всю архивную группу."));
                }
            }
            let groups: HashSet<u64> = project.sessions.iter()
                .filter(|session| ids.contains(&session.id))
                .filter_map(|session| session.group.as_ref().map(|group| group.id)).collect();
            if whole_project {
                catalog.projects.remove(index);
            } else {
                catalog.projects[index].sessions.retain(|session| !ids.contains(&session.id));
            }
            catalog.user_stops.retain(|id, _| !ids.contains(id));
            for group_id in groups {
                let retained = catalog.projects.iter().flat_map(|project| &project.sessions)
                    .any(|session| session.group.as_ref().is_some_and(|group| group.id == group_id));
                if !retained {
                    catalog.group_memory.remove(&group_id);
                } else if let Some(memory) = catalog.group_memory.get_mut(&group_id) {
                    memory.remove_chats(&ids);
                }
            }
            let mut ids: Vec<_> = ids.into_iter().collect();
            ids.sort_unstable();
            Ok(ids)
        })?;

        // Commit the catalog first: on a storage error, never destroy history
        // for a chat that remains registered. IDs are monotonic, never reused.
        let mut history_cleanup_failed = 0;
        for id in &ids {
            match fs::remove_file(self.session_file(*id)) {
                Ok(()) => {},
                Err(error) if error.kind() == io::ErrorKind::NotFound => {},
                Err(error) => {
                    history_cleanup_failed += 1;
                    eprintln!("Could not remove deleted chat history {id}: {error}");
                }
            }
        }
        Ok(DeletedArchive { deleted_session_ids: ids, history_cleanup_failed })
    }

    pub(super) fn task(
        &self,
        project_id: u64,
        session_id: Option<u64>,
        workspace: Option<&Path>,
    ) -> Result<Task> {
        let catalog = self.snapshot()?;
        let project = catalog
            .projects
            .iter()
            .find(|project| project.id == project_id)
            .cloned()
            .ok_or_else(|| missing("Project"))?;
        project.ensure_active()?;
        let (workspace, folders, session_file, mode) = if let Some(id) = session_id {
            let session = project.session(id)?;
            session.ensure_active()?;
            // Ordinary chats inherit the current project folders. Queue steps keep
            // their execution root so relative reservations and artifacts remain valid.
            let owner = if session.job.is_some() { Some(session) } else {
                project.sessions.iter().find(|candidate| candidate.job.as_ref().is_some_and(|job| job.chat_session_id == Some(id)))
            };
            let folder = if let Some(owner) = owner.filter(|owner| owner.job.as_ref().is_some_and(queue::Job::pending)) {
                let folder = self.workspace(&project, Some(&owner.folder))?;
                if let Some(requested) = workspace
                    && self.workspace(&project, Some(requested))? != folder
                {
                    return Err(invalid("Use the queued task's workspace"));
                }
                folder
            } else {
                self.workspace(&project, workspace)?
            };
            (
                folder.clone(),
                project.folders_with_primary(&folder),
                Some(self.session_file(id)),
                Some(session.mode),
            )
        } else {
            let folder = self.workspace(&project, workspace)?;
            (
                folder.clone(),
                project.folders_with_primary(&folder),
                None,
                None,
            )
        };
        Ok(Task {
            project,
            workspace,
            folders,
            session_file,
            mode,
            session_id,
        })
    }

    // Record the UI stop independently of Pi's JSONL. Killing a child may prevent
    // it from flushing an assistant message; the cancellation must still survive.
    pub(super) fn record_user_stop(&self, owner_id: u64) -> Result<()> {
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
        self.change(|catalog| {
            let session = catalog.projects.iter().find_map(|project| project.session(owner_id).ok())
                .ok_or_else(|| missing("Session"))?;
            let chat_id = session.job.as_ref().and_then(|job| job.chat_session_id).unwrap_or(owner_id);
            for id in std::iter::once(owner_id).chain((chat_id != owner_id).then_some(chat_id)) {
                let stops = catalog.user_stops.entry(id).or_default();
                stops.push(timestamp);
                if stops.len() > 100 { stops.remove(0); }
            }
            Ok(())
        })
    }

    fn session_file(&self, id: u64) -> PathBuf {
        self.directory.join("sessions").join(format!("{id}.jsonl"))
    }

    pub(super) fn history(
        &self,
        key: SessionKey,
        benchmarks: &benchmark::Store,
        dashboard: bool,
    ) -> Result<VecDeque<Message>> {
        let catalog = self.snapshot()?;
        let project = catalog
            .projects
            .iter()
            .find(|project| project.id == key.project_id)
            .ok_or_else(|| missing("Project"))?;
        let session = project.session(key.project_session_id)?;
        let queued_message = session
            .job
            .as_ref()
            .and_then(|job| job.initial_message(session.id));
        let all_stops = catalog.user_stops.get(&key.project_session_id)
            .map(Vec::as_slice).unwrap_or_default();
        let status_message = session.job.as_ref().and_then(|job| {
            job.status_message()
        });
        // Running cancellations have an independently persisted timestamped notice.
        let status_message = status_message.filter(|message| {
            !(!all_stops.is_empty() && message.text == USER_STOP_TEXT)
        });
        let path = self.session_file(key.project_session_id);
        let file = match fs::File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let mut messages = VecDeque::new();
                messages.extend(queued_message);
                for &timestamp in all_stops { push_user_stop(&mut messages, timestamp); }
                messages.extend(status_message);
                return Ok(messages);
            }
            Err(error) => return Err(storage(error)),
        };
        let metadata = file.metadata().ok();
        let stamp = metadata.as_ref().and_then(FileStamp::from_metadata);
        let slot = usize::from(dashboard);
        let cached = self.history_cache.lock().ok().and_then(|cache| cache[slot].clone())
            .filter(|cached| cached.project_id == key.project_id
                && cached.session_id == key.project_session_id
                && cached.catalog.ptr_eq(&Arc::downgrade(&catalog))
                && cached.state.model_aliases.as_ref().is_none_or(|aliases|
                    history_aliases(benchmarks).is_ok_and(|current| &current == aliases)));
        if let Some(cached) = &cached
            && Some(cached.stamp) == stamp
            && FileStamp::read(&path) == stamp
        {
            return Ok(cached.state.render(queued_message, status_message, all_stops));
        }

        let mut reader = BufReader::new(file);
        let mut hasher = DefaultHasher::new();
        let mut offset = 0;
        let mut state = HistoryState::default();
        if let Some(cached) = cached
            && metadata.as_ref().is_some_and(|metadata| metadata.len() > cached.offset)
        {
            match history::verified_prefix(&mut reader, cached.offset, cached.prefix_digest).map_err(storage)? {
                Some(prefix) => {
                    hasher = prefix;
                    offset = cached.offset;
                    state = cached.state.clone();
                }
                None => { reader.seek(SeekFrom::Start(0)).map_err(storage)?; }
            }
        }
        let HistoryState {
            mut messages, mut pending_origin, mut skill_reads, mut turn_model,
            mut model_aliases, mut saw_queued_prompt, consumed_stops,
        } = state;
        let mut stops = all_stops.iter().copied().skip(consumed_stops).peekable();
        let mut cacheable = true;
        let mut line = Vec::new();
        loop {
            line.clear();
            let read = reader.read_until(b'\n', &mut line).map_err(storage)?;
            if read == 0 { break; }
            offset += read as u64;
            // Do not resume from an unterminated line, even if it is valid JSON.
            cacheable &= line.ends_with(b"\n");
            hasher.write(&line);
            // Preserve the original BufRead::lines invalid UTF-8 behavior.
            let line = std::str::from_utf8(&line).map_err(|error|
                storage(io::Error::new(io::ErrorKind::InvalidData, error)))?;
            let Ok(entry) = serde_json::from_str::<Value>(line) else {
                cacheable = false;
                continue;
            };
            if let Some(timestamp) = entry_timestamp(&entry) {
                while stops.peek().is_some_and(|stopped| *stopped < timestamp) {
                    push_user_stop(&mut messages, stops.next().expect("peeked stop"));
                }
            }
            if entry["type"] == "custom" && entry["customType"] == "lyra-message-origin" {
                pending_origin =
                    serde_json::from_value::<MessageOriginEntry>(entry["data"].clone()).ok();
                continue;
            }
            if dashboard && entry["type"] == "compaction" {
                if messages.len() == 100 {
                    messages.pop_front();
                }
                messages.push_back(Message {
                    tool: None,
                    usage: None,
                    role: "notice",
                    timestamp: entry_timestamp(&entry),
                    text: "История сжата для модели. Исходная переписка сохранена.".into(),
                    thinking: None,
                    model: None,
                    origin: None,
                    request_id: None,
                });
                continue;
            }
            if entry["type"] != "message" {
                continue;
            }
            let message = &entry["message"];
            if dashboard && let Some(skill) = skill_reads.observe(message) {
                // Keep failed explicit loads visible as tool cards; successful loads become notices.
                if message["toolName"] == "load_skill" {
                    messages.retain(|entry| !entry.tool.as_ref().is_some_and(|tool|
                        tool.name == "load_skill" && message["toolCallId"].as_str() == Some(tool.id.as_str())));
                }
                if messages.len() == 100 {
                    messages.pop_front();
                }
                messages.push_back(Message {
                    tool: None,
                    usage: None,
                    role: "notice",
                    timestamp: entry_timestamp(&entry),
                    text: format!("Использован скилл: {skill}"),
                    thinking: None,
                    model: None,
                    origin: None,
                    request_id: None,
                });
            }
            if message["role"] == "toolResult" {
                finish_tool(&mut messages, message, entry_timestamp(&entry), dashboard);
            }
            let role = match message["role"].as_str() {
                Some("user") => "user",
                Some("assistant") => "assistant",
                _ => continue,
            };
            let metadata = if role == "user" {
                pending_origin.take().filter(|origin| {
                    Some(origin.message_timestamp) == message["timestamp"].as_u64()
                })
            } else {
                None
            };
            if role == "user" {
                if let Some(queued) = &queued_message {
                    saw_queued_prompt |= metadata
                        .as_ref()
                        .is_some_and(|meta| meta.request_id == queued.request_id);
                }
                turn_model = metadata
                    .as_ref()
                    .and_then(|metadata| metadata.model.clone());
            }
            let content = &message["content"];
            let text = content.as_str().map(str::to_owned).unwrap_or_else(|| {
                content
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|part| part["type"] == "text")
                    .filter_map(|part| part["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            });
            let thinking = (dashboard && role == "assistant")
                .then(|| {
                    content
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|part| part["type"] == "thinking")
                        .filter_map(|part| part["thinking"].as_str())
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .filter(|thinking| !thinking.trim().is_empty());
            let displayed_message = !text.is_empty() || thinking.is_some();
            let usage = if dashboard && role == "assistant" { message_usage(message) } else { None };
            if displayed_message {
                if messages.len() == 100 {
                    messages.pop_front();
                }
                let model = if role == "assistant" {
                    turn_model.clone().or_else(|| {
                        let model = message["model"].as_str()?;
                        if !context::is_alias(model) {
                            return Some(model.to_owned());
                        }
                        model_aliases
                            .get_or_insert_with(|| {
                                history_aliases(benchmarks).unwrap_or_else(|_| {
                                    cacheable = false;
                                    HashMap::new()
                                })
                            })
                            .get(context::profile_base(model)?)
                            .cloned()
                    })
                } else {
                    None
                };
                messages.push_back(Message {
                    tool: None,
                    usage,
                    role,
                    timestamp: entry_timestamp(&entry),
                    text: text[..text.floor_char_boundary(24_000)].to_owned(),
                    thinking: thinking.map(|mut text| {
                        text.truncate(text.floor_char_boundary(CHAT_THINKING_LIMIT));
                        text
                    }),
                    model,
                    origin: metadata.as_ref().map(|metadata| metadata.origin),
                    request_id: metadata.and_then(|metadata| metadata.request_id),
                });
            }
            if role == "assistant" {
                let appended = append_tool_calls(&mut messages, content, entry_timestamp(&entry), dashboard);
                if !displayed_message && usage.is_some() && appended > 0 {
                    // A tool-only generation belongs to the first retained call, not every call.
                    let first = messages.len().saturating_sub(appended);
                    if let Some(message) = messages.get_mut(first) { message.usage = usage; }
                }
            }
        }
        let state = HistoryState {
            messages, pending_origin, skill_reads, turn_model, model_aliases,
            saw_queued_prompt, consumed_stops: all_stops.len() - stops.count(),
        };
        let rendered = state.render(queued_message, status_message, all_stops);
        if cacheable
            && let Some(stamp) = stamp
            && metadata.as_ref().is_some_and(|metadata| metadata.len() == offset)
            && FileStamp::read(&path) == Some(stamp)
            && let Ok(mut cache) = self.history_cache.lock()
        {
            cache[slot] = Some(Arc::new(HistorySnapshot {
                project_id: key.project_id,
                session_id: key.project_session_id,
                catalog: Arc::downgrade(&catalog),
                stamp, offset, prefix_digest: hasher.finish(), state,
            }));
        }
        Ok(rendered)
    }
}

pub(super) const USER_STOP_REASON: &str = "cancelled_by_user";
pub(super) const USER_STOP_TEXT: &str = "Остановлено пользователем. Работа намеренно прервана; не возобновляйте её автоматически без нового запроса пользователя.";

fn push_user_stop(messages: &mut VecDeque<Message>, timestamp: u64) {
    if messages.len() == 100 { messages.pop_front(); }
    // A pending call at the time of the interruption is not a model failure.
    for message in messages.iter_mut() {
        if let Some(tool) = &mut message.tool
            && tool.status == "pending"
        {
            tool.status = "cancelled";
            tool.finished_at = Some(timestamp);
        }
    }
    messages.push_back(Message {
        role: "notice", tool: None, usage: None, timestamp: Some(timestamp),
        text: USER_STOP_TEXT.into(), thinking: None, model: None,
        origin: None, request_id: None,
    });
}

// Pi messages use Unix milliseconds; session entries also carry an ISO timestamp.
fn entry_timestamp(entry: &Value) -> Option<u64> {
    entry["message"]["timestamp"].as_u64().or_else(|| {
        let timestamp = chrono::DateTime::parse_from_rfc3339(entry["timestamp"].as_str()?).ok()?;
        u64::try_from(timestamp.timestamp_millis()).ok()
    })
}

const TOOL_PREVIEW_LIMIT: usize = 8_000;

#[derive(Clone, Serialize)]
struct ToolTrace {
    id: String,
    name: String,
    arguments: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    write_preview: Option<WritePreview>,
    #[serde(skip_serializing_if = "Option::is_none")]
    edit_preview: Option<EditPreview>,
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    finished_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<String>,
}

const WRITE_PREVIEW_LIMIT: usize = 16 * 1024;

#[derive(Clone, Serialize)]
struct WritePreview {
    text: String,
    truncated: bool,
}

fn write_preview(name: &str, arguments: &Value) -> Option<WritePreview> {
    if name != "write" { return None; }
    let text = arguments["content"].as_str()?;
    let end = text.floor_char_boundary(WRITE_PREVIEW_LIMIT);
    Some(WritePreview { text: text[..end].to_owned(), truncated: end < text.len() })
}

#[derive(Clone, Serialize)]
struct EditReplacementPreview {
    before: String,
    after: String,
    truncated: bool,
}

#[derive(Clone, Serialize)]
struct EditPreview {
    replacements: Vec<EditReplacementPreview>,
    total: usize,
}

fn edit_preview(name: &str, arguments: &Value) -> Option<EditPreview> {
    if name != "edit" { return None; }
    let edits = arguments["edits"].as_array()?;
    let mut replacements = Vec::new();
    // Keep a bounded preview of both sides of each replacement. Full payloads
    // remain in the saved session log, not in the dashboard response.
    let mut budget = WRITE_PREVIEW_LIMIT;
    for edit in edits.iter().take(8) {
        let before = edit["oldText"].as_str()?;
        let after = edit["newText"].as_str()?;
        let a = before.floor_char_boundary((budget / 2).min(4096));
        let b = after.floor_char_boundary((budget - a).min(4096));
        replacements.push(EditReplacementPreview {
            before: before[..a].to_owned(),
            after: after[..b].to_owned(),
            truncated: a < before.len() || b < after.len(),
        });
        budget -= a + b;
        if budget == 0 { break; }
    }
    Some(EditPreview { replacements, total: edits.len() })
}

fn tool_preview(mut text: String) -> String {
    if text.len() > TOOL_PREVIEW_LIMIT {
        text.truncate(text.floor_char_boundary(TOOL_PREVIEW_LIMIT));
        text.push_str("\n… (вывод сокращён)");
    }
    text
}

fn skill_read_name(part: &Value) -> Option<&str> {
    if part["name"] == "load_skill" {
        return part["arguments"]["name"].as_str().filter(|name| !name.is_empty());
    }
    if part["name"] != "read" {
        return None;
    }
    let path = part["arguments"]["path"].as_str()?;
    let mut parts = path.rsplit(['/', '\\']);
    if !parts.next()?.eq_ignore_ascii_case("SKILL.md") {
        return None;
    }
    parts.next().filter(|name| !name.is_empty() && *name != "." && *name != "..")
}

const MCP_TOOL_PREVIEW_LIMIT: usize = 600;

fn compact_tool_preview(mut text: String) -> String {
    if text.len() > MCP_TOOL_PREVIEW_LIMIT {
        text.truncate(text.floor_char_boundary(MCP_TOOL_PREVIEW_LIMIT));
        text.push_str("…");
    }
    text
}

fn compact_tool_arguments(arguments: &Value) -> String {
    // Keep useful identifiers and status, never repeat entire file bodies or edit payloads.
    let mut compact = serde_json::Map::new();
    for key in ["path", "name", "status", "summary", "command", "offset", "limit"] {
        if let Some(value) = arguments.get(key).filter(|value| value.is_string() || value.is_number()) {
            compact.insert(key.to_owned(), value.clone());
        }
    }
    compact_tool_preview(serde_json::to_string(&compact).unwrap_or_default())
}

// Extract the useful label before preview truncation can make argument JSON
// invalid. Do not use file contents, edit bodies or arbitrary argument values.
fn tool_target(name: &str, arguments: &Value) -> Option<String> {
    let field = |key: &str| arguments.get(key).and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty());
    let value = match name {
        "read" | "write" | "edit" | "mkdir" | "ls" | "copy_skill_resource" => field("path"),
        "grep" | "find" => field("pattern").or_else(|| field("path")),
        "run_command" | "start_background_command" | "bash" => field("command"),
        "load_skill" => field("name"),
        "finish_task" => field("status"),
        _ => ["path", "file", "file_path", "name", "query", "pattern", "url", "uri", "command"]
            .into_iter().find_map(field),
    }?;
    let mut target: String = value.chars().map(|ch| if ch.is_control() { ' ' } else { ch }).collect();
    if target.len() > 240 {
        target.truncate(target.floor_char_boundary(240));
        target.push('…');
    }
    Some(target)
}

fn append_tool_calls(messages: &mut VecDeque<Message>, content: &Value, timestamp: Option<u64>, dashboard: bool) -> usize {
    let mut appended = 0;
    for part in content.as_array().into_iter().flatten() {
        if part["type"] != "toolCall" || (dashboard && part["name"] == "read" && skill_read_name(part).is_some()) {
            continue;
        }
        let (Some(id), Some(name)) = (part["id"].as_str(), part["name"].as_str()) else {
            continue;
        };
        if messages.len() == 100 {
            messages.pop_front();
        }
        messages.push_back(Message {
            role: "tool",
            usage: None,
            timestamp,
            tool: Some(ToolTrace {
                id: id.to_owned(),
                name: name.to_owned(),
                arguments: if dashboard && (name != "write" || !part["arguments"]["content"].is_string()) {
                    tool_preview(serde_json::to_string_pretty(&part["arguments"]).unwrap_or_default())
                } else { compact_tool_arguments(&part["arguments"]) },
                target: if dashboard { tool_target(name, &part["arguments"]) } else { None },
                write_preview: if dashboard { write_preview(name, &part["arguments"]) } else { None },
                edit_preview: if dashboard { edit_preview(name, &part["arguments"]) } else { None },
                status: "pending",
                finished_at: None,
                result: None,
            }),
            text: String::new(),
            thinking: None,
            model: None,
            origin: None,
            request_id: None,
        });
        appended += 1;
    }
    appended
}

fn finish_tool(messages: &mut VecDeque<Message>, message: &Value, timestamp: Option<u64>, dashboard: bool) {
    let (Some(id), Some(name)) = (message["toolCallId"].as_str(), message["toolName"].as_str()) else {
        return;
    };
    let Some(tool) = messages.iter_mut().rev().filter_map(|entry| entry.tool.as_mut())
        .find(|tool| tool.id == id && tool.name == name && tool.status == "pending") else {
        return;
    };
    tool.status = if message["isError"] == true { "error" }
        else if !dashboard && message["isError"] != false { "unknown" }
        else { "ok" };
    let content = &message["content"];
    let text = content.as_str().map(str::to_owned).unwrap_or_else(|| {
        content.as_array().into_iter().flatten().map(|part| {
            match part["type"].as_str() {
                Some("text") => part["text"].as_str().unwrap_or_default(),
                Some("image") => "[изображение]",
                _ => "[нетекстовый результат]",
            }
        }).collect::<Vec<_>>().join("\n")
    });
    tool.result = Some(if dashboard { tool_preview(text) }
        else if tool.status == "ok" && matches!(name, "read" | "load_skill") {
            "Tool succeeded; full contents omitted from compact history.".into()
        } else { compact_tool_preview(text) });
    tool.finished_at = timestamp;
}

// Match explicit skill loads or direct SKILL.md reads to their successful results
// so failed reads and mere mentions never create a dashboard notice.
#[derive(Clone, Default)]
struct SkillReads {
    pending: HashMap<String, String>,
}

impl SkillReads {
    fn observe(&mut self, message: &Value) -> Option<String> {
        match message["role"].as_str()? {
            "user" => self.pending.clear(),
            "assistant" => {
                for part in message["content"].as_array().into_iter().flatten() {
                    if part["type"] != "toolCall" || !matches!(part["name"].as_str(), Some("read" | "load_skill")) {
                        continue;
                    }
                    let Some(id) = part["id"].as_str() else { continue };
                    if let Some(name) = skill_read_name(part) {
                        self.pending.insert(id.to_owned(), name.to_owned());
                    }
                }
            }
            "toolResult" => {
                let skill = self.pending.remove(message["toolCallId"].as_str()?)?;
                if matches!(message["toolName"].as_str(), Some("read" | "load_skill")) && message["isError"] == false {
                    return Some(skill);
                }
            }
            _ => {}
        }
        None
    }
}

impl Project {
    fn summary(mut self) -> Self {
        self.sessions = self.sessions.into_iter().map(Session::summary).collect();
        self
    }

    pub(super) fn has_pending_task(&self, id: u64) -> bool {
        self.sessions.iter().any(|session| {
            session.job.as_ref().is_some_and(|job| {
                job.pending() && (session.id == id || job.chat_session_id == Some(id))
            })
        })
    }

    fn ensure_active(&self) -> Result<()> {
        if self.archived {
            return Err((
                StatusCode::CONFLICT,
                "Проект в архиве. Восстановите его, чтобы продолжить.".into(),
            ));
        }
        Ok(())
    }

    fn session(&self, id: u64) -> Result<&Session> {
        self.sessions
            .iter()
            .find(|session| session.id == id)
            .ok_or_else(|| missing("Session"))
    }

    fn folders_with_primary(&self, primary: &Path) -> Vec<PathBuf> {
        std::iter::once(primary.to_path_buf())
            .chain(self.folders.iter().filter(|path| *path != primary).cloned())
            .collect()
    }

    fn registered_workspace(&self, requested: Option<&Path>) -> Result<PathBuf> {
        let folder = requested
            .or_else(|| self.folders.first().map(PathBuf::as_path))
            .ok_or_else(|| invalid("Project has no registered folders"))?;
        let folder = canonical_folder(folder)?;
        if self.folders.contains(&folder) {
            Ok(folder)
        } else {
            Err(invalid("Choose one of the project's registered folders"))
        }
    }
}

impl Session {
    fn summary(mut self) -> Self {
        if let Some(job) = &mut self.job {
            job.omit_payload();
        }
        self
    }

    fn ensure_active(&self) -> Result<()> {
        if self.archived {
            return Err((
                StatusCode::CONFLICT,
                "Чат в архиве. Восстановите его, чтобы продолжить.".into(),
            ));
        }
        Ok(())
    }
}

fn canonical_folder(path: &Path) -> Result<PathBuf> {
    if !path.is_absolute() {
        return Err(invalid("Project folders must be absolute paths"));
    }
    let folder =
        fs::canonicalize(path).map_err(|error| invalid(format!("{}: {error}", path.display())))?;
    if !folder.is_dir() {
        return Err(invalid(format!("{} is not a directory", path.display())));
    }
    // Rust uses verbatim paths on Windows. Pi and the dashboard use normal paths.
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if let Some(Component::Prefix(prefix)) = folder.components().next() {
            let base = match prefix.kind() {
                Prefix::VerbatimDisk(disk) => {
                    Some(PathBuf::from(format!("{}:\\", char::from(disk))))
                }
                Prefix::VerbatimUNC(server, share) => {
                    Some(Path::new(r"\\").join(server).join(share))
                }
                _ => None,
            };
            if let Some(mut base) = base {
                base.extend(folder.components().skip(2));
                return Ok(base);
            }
        }
    }
    Ok(folder)
}

fn choose_group(
    project: &Project,
    next_id: &mut u64,
    id: Option<u64>,
    name: Option<String>,
) -> Result<Option<ChatGroup>> {
    match (id, name) {
        (Some(_), Some(_)) => Err(invalid("Укажите group_id или group_name, но не оба.")),
        (Some(id), None) => project.sessions.iter()
            .filter(|session| !session.archived)
            .filter_map(|session| session.group.as_ref())
            .find(|group| group.id == id)
            .cloned()
            .map(Some)
            .ok_or_else(|| missing("Group")),
        (None, Some(name)) => {
            let name = checked_name(name)?;
            *next_id += 1;
            Ok(Some(ChatGroup { id: *next_id, name }))
        }
        (None, None) => Ok(None),
    }
}

fn checked_name(name: String) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 120 {
        return Err(invalid("Enter a name of between 1 and 120 characters"));
    }
    Ok(name.into())
}

fn invalid(error: impl Into<String>) -> HttpError {
    (StatusCode::BAD_REQUEST, error.into())
}

fn missing(label: &str) -> HttpError {
    (StatusCode::NOT_FOUND, format!("{label} not found"))
}

fn storage(error: impl std::fmt::Display) -> HttpError {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("Project storage error: {error}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deletion_requires_archive_and_preserves_workspaces() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("data"));
        let project = store.save(serde_json::from_str(r#"{"name":"Project"}"#).unwrap()).unwrap();
        let chat = store.create_session(serde_json::from_value(serde_json::json!({
            "project_id": project.id, "name": "Chat",
        })).unwrap()).unwrap();
        let other = store.create_session(serde_json::from_value(serde_json::json!({
            "project_id": project.id, "name": "Other",
        })).unwrap()).unwrap();
        let file = chat.folder.join("keep.txt");
        fs::write(&file, "work").unwrap();
        let history = store.session_file(chat.id);
        fs::create_dir_all(history.parent().unwrap()).unwrap();
        fs::write(&history, "history").unwrap();
        let target = || DeleteArchived { project_id: project.id, project_session_id: Some(chat.id), group_id: None, archived_chats_only: false };
        assert!(store.delete_archived(target(), |_| false).is_err());
        store.set_archive(Archive { project_id: project.id, project_session_id: Some(chat.id), group_id: None, archived: true }).unwrap();
        assert!(store.delete_archived(target(), |_| true).is_err());
        assert!(history.exists());
        let result = store.delete_archived(target(), |_| false).unwrap();
        assert_eq!(result.deleted_session_ids, vec![chat.id]);
        assert_eq!(result.history_cleanup_failed, 0);
        assert!(!history.exists());
        assert!(file.exists());
        let remaining = store.list().unwrap();
        assert_eq!(remaining.projects[0].sessions[0].id, other.id);
        let whole = || DeleteArchived { project_id: project.id, project_session_id: None, group_id: None, archived_chats_only: false };
        assert!(store.delete_archived(whole(), |_| false).is_err());
        store.set_archive(Archive { project_id: project.id, project_session_id: None, group_id: None, archived: true }).unwrap();
        assert_eq!(store.delete_archived(whole(), |_| false).unwrap().deleted_session_ids, vec![other.id]);
        assert!(store.list().unwrap().projects.is_empty());
        assert!(file.exists());
    }

    #[test]
    fn bulk_archive_actions_preserve_working_project_and_chats() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("data"));
        let project = store.save(serde_json::from_str(r#"{"name":"Project"}"#).unwrap()).unwrap();
        let create = |name: &str| store.create_session(serde_json::from_value(serde_json::json!({
            "project_id": project.id, "name": name,
        })).unwrap()).unwrap();
        let working = create("Working");
        let first = create("First");
        let second = create("Second");
        let archive_chat = |id| store.set_archive(Archive {
            project_id: project.id, project_session_id: Some(id), group_id: None, archived: true,
        }).unwrap();
        archive_chat(first.id);
        archive_chat(second.id);
        let restored = store.restore_archived_chats(project.id).unwrap();
        assert!(!restored.archived);
        assert!(restored.sessions.iter().all(|chat| !chat.archived));
        archive_chat(first.id);
        archive_chat(second.id);
        let target = || DeleteArchived {
            project_id: project.id, project_session_id: None, group_id: None, archived_chats_only: true,
        };
        assert!(store.delete_archived(target(), |id| id == first.id).is_err());
        let deleted = store.delete_archived(target(), |id| id == working.id).unwrap();
        assert_eq!(deleted.deleted_session_ids, vec![first.id, second.id]);
        let catalog = store.list().unwrap();
        assert_eq!(catalog.projects.len(), 1);
        assert!(!catalog.projects[0].archived);
        assert_eq!(catalog.projects[0].sessions.len(), 1);
        assert_eq!(catalog.projects[0].sessions[0].id, working.id);
        assert!(store.delete_archived(target(), |_| false).unwrap().deleted_session_ids.is_empty());
        store.set_archive(Archive { project_id: project.id, project_session_id: None, group_id: None, archived: true }).unwrap();
        assert!(store.delete_archived(target(), |_| false).is_err());
        assert!(store.restore_archived_chats(project.id).is_err());
    }

    #[test]
    fn folderless_project_can_create_a_directory_in_its_first_chat() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let store = Store::new(data.clone());
        let project = store.save(serde_json::from_str(r#"{"name":"First"}"#).unwrap()).unwrap();
        let other = store.save(SaveProject {
            id: None, name: "Second".into(), folders: Some(vec![]),
        }).unwrap();
        assert!(project.folders.is_empty());
        assert!(!data.join("workspaces").exists());
        assert!(store.task(project.id, None, Some(dir.path())).is_err());
        assert!(!data.join("workspaces").exists());

        let chat = store.create_session(serde_json::from_value(serde_json::json!({
            "project_id": project.id, "name": "First chat",
        })).unwrap()).unwrap();
        let task = store.task(project.id, Some(chat.id), None).unwrap();
        assert_eq!(task.workspace, chat.folder);
        assert_eq!(task.folders, [task.workspace.clone()]);
        let mut versions = write_scope::FileVersions::default();
        let mkdir = |path: &Path, versions: &mut write_scope::FileVersions| {
            write_scope::mutate(&task.workspace, &task.folders, versions,
                &serde_json::json!({"tool": "mkdir", "path": path}).to_string(),
                |_| Ok(true), |_| {})
        };
        mkdir(Path::new("site"), &mut versions).unwrap();
        let created = task.workspace.join("site");
        assert!(created.is_dir());
        let other_root = store.task(other.id, None, None).unwrap().workspace;
        assert_ne!(task.workspace, other_root);
        assert!(mkdir(&other_root.join("outside"), &mut versions).is_err());

        store.save(SaveProject { id: Some(project.id), name: project.name, folders: Some(vec![created.clone()]) }).unwrap();
        let attached = store.task(project.id, Some(chat.id), None).unwrap();
        assert_eq!(attached.workspace, created);
        let renamed = store.save(serde_json::from_value(serde_json::json!({
            "id": project.id, "name": "Renamed",
        })).unwrap()).unwrap();
        assert_eq!(renamed.folders, [created]);
    }

    #[test]
    fn first_mkdir_claims_workspace_and_rejects_stale_runs_and_external_writes() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let store = Store::new(data.join("projects"));
        let outside = dir.path().join("destination");
        fs::create_dir(&outside).unwrap();
        let project = store.save(SaveProject { id: None, name: "Test19".into(), folders: None }).unwrap();
        let chat = store.create_session(serde_json::from_value(serde_json::json!({
            "project_id": project.id, "name": "Prepare", "mode": "work"
        })).unwrap()).unwrap();
        let stale = store.task(project.id, Some(chat.id), None).unwrap();
        let second = store.create_session(serde_json::from_value(serde_json::json!({
            "project_id": project.id, "name": "Other", "mode": "work"
        })).unwrap()).unwrap();
        let concurrent = store.task(project.id, Some(second.id), None).unwrap();
        let mut versions = write_scope::FileVersions::default();
        let mutate = |task: &Task, versions: &mut write_scope::FileVersions, tool: Value| {
            store.guarded_mutation(task, &[], versions, &tool.to_string(), |_| Ok(true), |_| {})
        };
        let target = outside.join("Test19");
        assert!(mutate(&stale, &mut versions, serde_json::json!({"tool":"write","path":outside.join("bad.txt"),"content":"no"})).is_err());
        assert!(mutate(&stale, &mut versions, serde_json::json!({"tool":"mkdir","path":outside})).is_err());
        let bound = mutate(&stale, &mut versions, serde_json::json!({"tool":"mkdir","path":target})).unwrap().unwrap();
        assert_eq!(bound, canonical_folder(&target).unwrap());
        assert!(target.is_dir());
        assert!(mutate(&concurrent, &mut versions, serde_json::json!({"tool":"mkdir","path":outside.join("second")})).is_err());
        assert!(!outside.join("second").exists());
        assert!(mutate(&stale, &mut versions, serde_json::json!({"tool":"write","path":"old.txt","content":"no"})).is_err());
        let current = store.task(project.id, Some(chat.id), None).unwrap();
        assert_eq!(current.workspace, bound);
        assert_eq!(current.folders, vec![bound.clone()]);
        assert!(mutate(&current, &mut versions, serde_json::json!({"tool":"mkdir","path":outside.join("escape")})).is_err());
        assert!(mutate(&current, &mut versions, serde_json::json!({"tool":"write","path":"index.html","content":"ok"})).unwrap().is_none());
        assert_eq!(fs::read_to_string(target.join("index.html")).unwrap(), "ok");
    }

    #[test]
    fn first_relative_mkdir_binds_and_failed_creation_does_not_claim() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("data").join("projects"));
        let project = store.save(SaveProject { id: None, name: "Relative".into(), folders: None }).unwrap();
        let chat = store.create_session(serde_json::from_value(serde_json::json!({
            "project_id": project.id, "name": "Prepare"
        })).unwrap()).unwrap();
        let task = store.task(project.id, Some(chat.id), None).unwrap();
        let mut versions = write_scope::FileVersions::default();
        let mkdir = |path: &Path, versions: &mut write_scope::FileVersions| store.guarded_mutation(
            &task, &[], versions, &serde_json::json!({"tool":"mkdir","path":path}).to_string(),
            |_| Ok(true), |_| {}
        );
        assert!(mkdir(Path::new("missing/child"), &mut versions).is_err());
        assert!(mkdir(&store.directory.join("private"), &mut versions).is_err());
        assert!(store.list().unwrap().projects[0].folders.is_empty());
        let bound = mkdir(Path::new("site"), &mut versions).unwrap().unwrap();
        assert_eq!(bound, canonical_folder(&task.workspace.join("site")).unwrap());
        assert_eq!(store.list().unwrap().projects[0].folders, [bound]);
    }

    #[test]
    fn existing_internal_content_prevents_automatic_rebinding() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("data").join("projects"));
        let project = store.save(SaveProject { id: None, name: "Existing".into(), folders: None }).unwrap();
        let chat = store.create_session(serde_json::from_value(serde_json::json!({
            "project_id": project.id, "name": "Work",
        })).unwrap()).unwrap();
        let task = store.task(project.id, Some(chat.id), None).unwrap();
        fs::write(task.workspace.join("existing.txt"), "keep").unwrap();
        let mut versions = write_scope::FileVersions::default();
        let target = dir.path().join("outside");
        assert!(store.guarded_mutation(&task, &[], &mut versions,
            &serde_json::json!({"tool":"mkdir","path":target}).to_string(), |_| Ok(true), |_| {}).is_err());
        assert!(!target.exists());
        assert!(store.guarded_mutation(&task, &[], &mut versions,
            r#"{"tool":"mkdir","path":"assets"}"#, |_| Ok(true), |_| {}).unwrap().is_none());
        assert!(task.workspace.join("assets").is_dir());
    }

    #[test]
    fn ordinary_chats_inherit_current_project_folders() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first");
        let second = dir.path().join("second");
        fs::create_dir(&first).unwrap();
        fs::create_dir(&second).unwrap();
        let store = Store::new(dir.path().join("data"));
        let project = store.save(SaveProject {
            id: None, name: "Project".into(), folders: Some(vec![first.clone(), second.clone()]),
        }).unwrap();
        let chat = store.create_session(serde_json::from_value(serde_json::json!({
            "project_id":project.id, "name":"Chat"
        })).unwrap()).unwrap();
        let second = canonical_folder(&second).unwrap();
        let first = canonical_folder(&first).unwrap();
        let task = store.task(project.id, Some(chat.id), Some(&second)).unwrap();
        assert_eq!(task.workspace, second);
        assert_eq!(task.folders, vec![second.clone(), first.clone()]);
        store.save(SaveProject {
            id: Some(project.id), name: project.name, folders: Some(vec![second.clone()]),
        }).unwrap();
        let task = store.task(project.id, Some(chat.id), None).unwrap();
        assert_eq!(task.workspace, second);
        assert_eq!(task.folders, vec![second]);
        assert!(store.task(project.id, Some(chat.id), Some(&first)).is_err());
    }

    #[test]
    fn group_settings_and_archive_apply_to_all_members_only() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("data"));
        let project = store.save(SaveProject {
            id: None, name: "Project".into(),
            folders: Some(vec![dir.path().to_path_buf()]),
        }).unwrap();
        let create = |name: &str, group: serde_json::Value| {
            let mut input = serde_json::json!({"project_id": project.id, "name": name});
            input.as_object_mut().unwrap().extend(group.as_object().unwrap().clone());
            store.create_session(serde_json::from_value(input).unwrap()).unwrap()
        };
        let first = create("First", serde_json::json!({"group_name":"Feature"}));
        let group_id = first.group.as_ref().unwrap().id;
        let second = create("Second", serde_json::json!({"group_id":group_id}));
        let ordinary = create("Ordinary", serde_json::json!({}));
        let updated = store.rename_group(GroupSettings {
            project_id: project.id, group_id, name: "Renamed".into(),
        }).unwrap();
        for id in [first.id, second.id] {
            assert_eq!(updated.session(id).unwrap().group.as_ref().unwrap().name, "Renamed");
        }
        let archive = |archived| Archive {
            project_id: project.id, project_session_id: None, group_id: Some(group_id), archived,
        };
        let archived = store.set_archive(archive(true)).unwrap();
        assert!(archived.session(first.id).unwrap().archived);
        assert!(archived.session(second.id).unwrap().archived);
        assert!(!archived.session(ordinary.id).unwrap().archived);
        let restored = store.set_archive(archive(false)).unwrap();
        assert!(!restored.session(first.id).unwrap().archived);
        assert!(!restored.session(second.id).unwrap().archived);
        let renamed = store.set_session_settings(SessionSettings {
            project_id: project.id, project_session_id: second.id,
            name: "New chat name".into(),
        }).unwrap();
        assert_eq!(renamed.name, "New chat name");
        assert_eq!(renamed.group.unwrap().id, group_id);
    }

    #[test]
    fn user_stop_is_visible_in_both_history_views_after_restart() {
        let dir = tempfile::tempdir().unwrap();
        let directory = dir.path().join("data");
        let store = Store::new(directory.clone());
        let project = store.save(SaveProject {
            id: None, name: "Project".into(), folders: Some(vec![dir.path().to_path_buf()]),
        }).unwrap();
        let chat = store.create_session(serde_json::from_value(serde_json::json!({
            "project_id": project.id, "name": "Chat"
        })).unwrap()).unwrap();
        store.record_user_stop(chat.id).unwrap();
        let store = Store::new(directory);
        let benchmarks = benchmark::Store::new(None);
        for dashboard in [false, true] {
            let messages = store.history(SessionKey {
                project_id: project.id, project_session_id: chat.id,
            }, &benchmarks, dashboard).unwrap();
            assert_eq!(messages.len(), 1);
            assert_eq!(messages[0].role, "notice");
            assert_eq!(messages[0].text, USER_STOP_TEXT);
            assert!(messages[0].timestamp.is_some());
        }
    }

    #[test]
    fn user_stop_marks_only_pending_tools_as_cancelled() {
        let mut messages = VecDeque::new();
        append_tool_calls(&mut messages, &serde_json::json!([
            {"type":"toolCall","id":"a","name":"read","arguments":{}},
            {"type":"toolCall","id":"b","name":"write","arguments":{}}
        ]), Some(1000), true);
        finish_tool(&mut messages, &serde_json::json!({
            "toolCallId":"a","toolName":"read","content":"ok"
        }), Some(2000), true);
        push_user_stop(&mut messages, 3000);
        assert_eq!(messages[0].tool.as_ref().unwrap().status, "ok");
        assert_eq!(messages[1].tool.as_ref().unwrap().status, "cancelled");
        assert_eq!(messages[2].text, USER_STOP_TEXT);
    }

    #[test]
    fn dashboard_usage_counts_cached_input_and_preserves_missing_fields() {
        let message = serde_json::json!({"usage":{"input":10,"cacheRead":30,"cacheWrite":5,"output":12}});
        let usage = message_usage(&message).unwrap();
        assert_eq!(usage.input_tokens, Some(45));
        assert_eq!(usage.output_tokens, Some(12));
        assert!(message_usage(&serde_json::json!({})).is_none());
        let partial = message_usage(&serde_json::json!({"usage":{"output":0}})).unwrap();
        assert_eq!(partial.input_tokens, None);
        assert_eq!(partial.output_tokens, Some(0));
    }

    #[test]
    fn history_timestamp_uses_pi_message_or_saved_entry_time() {
        assert_eq!(entry_timestamp(&serde_json::json!({"message":{"timestamp":1234}})), Some(1234));
        assert_eq!(entry_timestamp(&serde_json::json!({"timestamp":"1970-01-01T00:00:02Z"})), Some(2000));
        assert_eq!(entry_timestamp(&serde_json::json!({})), None);
    }

    #[test]
    fn tool_labels_survive_truncated_arguments_without_file_contents() {
        let mut messages = VecDeque::new();
        append_tool_calls(&mut messages, &serde_json::json!([
            {"type":"toolCall","id":"a","name":"write","arguments":{"content":"x".repeat(10_000),"path":"src/main.rs"}},
            {"type":"toolCall","id":"b","name":"run_command","arguments":{"command":"cargo test"}},
            {"type":"toolCall","id":"c","name":"grep","arguments":{"pattern":"TODO"}}
        ]), Some(1000), true);
        assert_eq!(messages[0].tool.as_ref().unwrap().target.as_deref(), Some("src/main.rs"));
        assert_eq!(messages[1].tool.as_ref().unwrap().target.as_deref(), Some("cargo test"));
        assert_eq!(messages[2].tool.as_ref().unwrap().target.as_deref(), Some("TODO"));
    }

    #[test]
    fn tool_calls_match_results_by_id_and_hide_skill_reads() {
        let mut messages = VecDeque::new();
        let calls = serde_json::json!([
            {"type":"toolCall","id":"a","name":"read","arguments":{"path":"src/main.rs"}},
            {"type":"toolCall","id":"b","name":"run_command","arguments":{"command":"cargo test"}},
            {"type":"toolCall","id":"c","name":"read","arguments":{"path":"skills/review/SKILL.md"}}
        ]);
        append_tool_calls(&mut messages, &calls, Some(1000), true);
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].tool.as_ref().unwrap().status, "pending");
        assert_eq!(messages[0].timestamp, Some(1000));
        finish_tool(&mut messages, &serde_json::json!({
            "toolCallId":"b","toolName":"run_command","isError":true,
            "content":[{"type":"text","text":"failed"}]
        }), Some(2000), true);
        assert_eq!(messages[1].tool.as_ref().unwrap().status, "error");
        assert_eq!(messages[1].tool.as_ref().unwrap().result.as_deref(), Some("failed"));
        finish_tool(&mut messages, &serde_json::json!({
            "toolCallId":"a","toolName":"read","isError":false,
            "content":[{"type":"text","text":"code"}]
        }), Some(2000), true);
        assert_eq!(messages[0].tool.as_ref().unwrap().status, "ok");
        assert_eq!(messages[0].tool.as_ref().unwrap().finished_at, Some(2000));
        assert_eq!(messages[0].tool.as_ref().unwrap().result.as_deref(), Some("code"));
    }

    #[test]
    fn saved_mcp_history_exposes_compact_tool_results_without_file_bodies() {
        let dir = tempfile::tempdir().unwrap();
        let directory = dir.path().join("data");
        let store = Store::new(directory.clone());
        let project = store.save(SaveProject {
            id: None, name: "Project".into(), folders: Some(vec![dir.path().to_path_buf()]),
        }).unwrap();
        let chat = store.create_session(serde_json::from_value(serde_json::json!({
            "project_id": project.id, "name": "Chat"
        })).unwrap()).unwrap();
        let path = store.session_file(chat.id);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let entries = [
            serde_json::json!({"type":"message","message":{"role":"assistant","timestamp":1000,"content":[
                {"type":"toolCall","id":"a","name":"load_skill","arguments":{"name":"canvas-design"}},
                {"type":"toolCall","id":"b","name":"write","arguments":{"path":"index.html","content":"large file body"}},
                {"type":"toolCall","id":"c","name":"edit","arguments":{"path":"index.html","edits":[{"oldText":"a","newText":"b"}]}},
                {"type":"toolCall","id":"d","name":"finish_task","arguments":{"status":"completed","summary":"written"}}
            ]}}),
            serde_json::json!({"type":"message","message":{"role":"toolResult","timestamp":2000,"toolCallId":"a","toolName":"load_skill","isError":false,"content":"skill instructions"}}),
            serde_json::json!({"type":"message","message":{"role":"toolResult","timestamp":2001,"toolCallId":"b","toolName":"write","isError":false,"content":"Updated index.html"}}),
            serde_json::json!({"type":"message","message":{"role":"toolResult","timestamp":2002,"toolCallId":"c","toolName":"edit","isError":true,"content":"FILE_LOCKED"}})
        ];
        fs::write(path, entries.iter().map(Value::to_string).collect::<Vec<_>>().join("\n")).unwrap();
        let store = Store::new(directory);
        let messages = store.history(SessionKey { project_id: project.id, project_session_id: chat.id },
            &benchmark::Store::new(None), false).unwrap();
        let tools = messages.iter().filter_map(|message| message.tool.as_ref()).collect::<Vec<_>>();
        assert_eq!(tools.len(), 4);
        assert_eq!(tools[0].name, "load_skill");
        assert_eq!(tools[0].status, "ok");
        assert_eq!(tools[1].status, "ok");
        assert!(tools[1].arguments.contains("index.html"));
        assert!(!tools[1].arguments.contains("large file body"));
        assert!(tools[1].write_preview.is_none());
        assert!(tools[2].edit_preview.is_none());
        assert_eq!(tools[2].status, "error");
        assert_eq!(tools[2].result.as_deref(), Some("FILE_LOCKED"));
        assert_eq!(tools[3].status, "pending");
    }

    #[test]
    fn dashboard_edit_preview_is_bounded_and_preserves_both_sides() {
        let edits = (0..12).map(|_| serde_json::json!({"oldText":"я".repeat(5000),"newText":"new\nline"})).collect::<Vec<_>>();
        let args = serde_json::json!({"path":"a.rs","edits":edits});
        let preview = edit_preview("edit", &args).unwrap();
        assert_eq!(preview.total, 12);
        assert!(preview.replacements.len() <= 8);
        assert!(preview.replacements[0].truncated);
        assert_eq!(preview.replacements[0].after, "new\nline");
        assert!(preview.replacements.iter().map(|edit| edit.before.len() + edit.after.len()).sum::<usize>() <= WRITE_PREVIEW_LIMIT);
        assert!(edit_preview("read", &args).is_none());
    }

    #[test]
    fn dashboard_write_preview_preserves_code_and_marks_truncation() {
        let code = "const text = \"hello\";\n\t// мир\n";
        let mut messages = VecDeque::new();
        let calls = serde_json::json!([
            {"type":"toolCall","id":"a","name":"write","arguments":{"path":"src/app.js","content":code}},
            {"type":"toolCall","id":"b","name":"write","arguments":{"path":"large.txt","content":"я".repeat(WRITE_PREVIEW_LIMIT)}},
            {"type":"toolCall","id":"c","name":"write","arguments":{"path":"empty.txt","content":""}}
        ]);
        append_tool_calls(&mut messages, &calls, Some(1000), true);
        let first = messages[0].tool.as_ref().unwrap();
        assert_eq!(first.write_preview.as_ref().unwrap().text, code);
        assert!(!first.write_preview.as_ref().unwrap().truncated);
        assert!(!first.arguments.contains("content"));
        let large = messages[1].tool.as_ref().unwrap().write_preview.as_ref().unwrap();
        assert!(large.truncated);
        assert!(large.text.len() <= WRITE_PREVIEW_LIMIT);
        assert_eq!(messages[2].tool.as_ref().unwrap().write_preview.as_ref().unwrap().text, "");
    }

    #[test]
    fn explicit_skill_load_notices_require_success() {
        let mut reads = SkillReads::default();
        let call = serde_json::json!({"role":"assistant","content":[
            {"type":"toolCall","id":"a","name":"load_skill","arguments":{"name":"canvas-design"}},
            {"type":"toolCall","id":"b","name":"load_skill","arguments":{"name":"missing"}}
        ]});
        assert_eq!(reads.observe(&call), None);
        let result = |id: &str, error: bool| serde_json::json!({
            "role":"toolResult","toolCallId":id,"toolName":"load_skill","isError":error
        });
        assert_eq!(reads.observe(&result("b", true)), None);
        assert_eq!(reads.observe(&result("a", false)).as_deref(), Some("canvas-design"));
    }

    #[test]
    fn skill_notices_follow_successful_reads_only() {
        let mut reads = SkillReads::default();
        let call = serde_json::json!({"role":"assistant","content":[
            {"type":"text","text":"Use a skill"},
            {"type":"toolCall","id":"a","name":"read","arguments":{"path":r"C:\skills\ast-index\SKILL.md"}},
            {"type":"toolCall","id":"b","name":"read","arguments":{"path":"/skills/review/SKILL.md"}},
            {"type":"toolCall","id":"c","name":"read","arguments":{"path":"/skills/review/reference.md"}}
        ]});
        assert_eq!(reads.observe(&call), None);
        let result = |id: &str, error: bool| serde_json::json!({
            "role":"toolResult","toolCallId":id,"toolName":"read","isError":error
        });
        assert_eq!(reads.observe(&result("b", true)), None);
        assert_eq!(reads.observe(&result("c", false)), None);
        assert_eq!(reads.observe(&result("a", false)).as_deref(), Some("ast-index"));
        assert_eq!(reads.observe(&result("a", false)), None);
    }

    #[test]
    fn project_chat_modes_default_to_work_and_are_saved_per_session() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data");
        let store = Store::new(path.clone());
        let project = store
            .save(SaveProject {
                id: None,
                name: "Project".into(),
                folders: Some(vec![dir.path().to_path_buf()]),
            })
            .unwrap();
        let create = |name: &str| {
            let input = serde_json::from_value(serde_json::json!({
                "project_id": project.id,
                "name": name,
            }))
            .unwrap();
            store.create_session(input).unwrap()
        };
        let first = create("First");
        let second = create("Second");
        assert!(first.mode == ChatMode::Work);
        let mut legacy = serde_json::to_value(&first).unwrap();
        legacy.as_object_mut().unwrap().remove("mode");
        assert!(serde_json::from_value::<Session>(legacy).unwrap().mode == ChatMode::Work);

        store
            .set_session_mode(SetSessionMode {
                project_id: project.id,
                project_session_id: first.id,
                mode: ChatMode::Chat,
            })
            .unwrap();
        let reopened = Store::new(path);
        let mode = |session| {
            reopened
                .session_mode(SessionKey {
                    project_id: project.id,
                    project_session_id: session,
                })
                .unwrap()
                .mode
        };
        assert!(mode(first.id) == ChatMode::Chat);
        assert!(mode(second.id) == ChatMode::Work);
    }
}
