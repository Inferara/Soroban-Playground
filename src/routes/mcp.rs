use std::{
    collections::{HashMap, HashSet},
    path::{Component, Path},
    sync::Mutex,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use actix_web::{
    delete, get,
    http::StatusCode,
    post,
    web::{self, Data},
    HttpRequest, HttpResponse, Responder,
};
use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    docker::{run_contract_job, Job, JobOutput, Project},
    models::extract_main_source,
    queue::BUILD_QUEUE,
    stats::{Event, Outcome, Pending},
};

const SESSION_TTL: Duration = Duration::from_secs(90);
/// How long agents' edits that no page has fetched are kept after their page went away.
const CLOSED_TTL: Duration = Duration::from_secs(10 * 60);
/// How long an agent's edit waits for the page to say what became of it, while the page is asking
/// for changes. It asks every 2 seconds, less often in the background.
const CONFIRM_WAIT: Duration = Duration::from_secs(8);
const PAGE_SILENT: Duration = Duration::from_secs(10);
/// What agents' edits lost is kept for the answers that still wait: this many entries per project,
/// for this long, and this much of each.
const MAX_NOT_APPLIED: usize = 100;
const NOT_APPLIED_TTL: Duration = Duration::from_secs(60);
const MAX_NOT_APPLIED_LINES: usize = 21;
const MAX_NOT_APPLIED_CHARS: usize = 300;
const MAX_FILES: usize = 200;
const MAX_FILE_BYTES: usize = 1024 * 1024;
const MAX_WORKSPACE_BYTES: usize = 8 * 1024 * 1024;
const MAX_USERS: usize = 2048;
const MAX_PROJECTS_PER_USER: usize = 50;

#[derive(Default)]
pub struct McpState {
    store: Mutex<McpStore>,
}

#[derive(Default)]
struct McpStore {
    users: HashMap<String, UserProjects>,
}

#[derive(Default)]
struct UserProjects {
    projects: HashMap<String, ProjectRecord>,
    /// Projects whose page went away before it fetched an agent's edits: out of agents' reach,
    /// and given to the page that shares them next.
    closed: HashMap<String, ProjectRecord>,
    next_seq: u64,
    /// Whom this key's jobs count against: the signed-in user of the page that last sent a
    /// heartbeat with it (see `auth.rs`). Only used while sign-in is on.
    client: Option<String>,
}

#[derive(Clone)]
struct ProjectRecord {
    id: String,
    name: String,
    files: HashMap<String, String>,
    last_open_file: Option<String>,
    updated_at: u64,
    revision: u64,
    change_seq: u64,
    /// The last change the page that shares the project has fetched.
    delivered_seq: u64,
    /// The last change the page has told what became of it, in a heartbeat.
    confirmed_seq: u64,
    /// When the page last asked for changes.
    last_polled: Option<Instant>,
    /// What agents' edits lost to the user's lately.
    not_applied: Vec<Lost>,
    /// The files agents have read or written, as they last knew them.
    known_to_agents: HashMap<String, [u8; 32]>,
    session_id: String,
    /// Whether it is the workspace open on that page.
    active: bool,
    last_seen: Instant,
}

impl ProjectRecord {
    fn has_undelivered_changes(&self) -> bool {
        self.change_seq > self.delivered_seq
    }

    /// The page has merged agents' changes up to `seq` with the user's, and these were `lost`.
    fn page_merged(&mut self, seq: u64, lost: &[NotApplied], page_files: &HashMap<String, String>) {
        self.not_applied.retain(|lost| lost.at.elapsed() < NOT_APPLIED_TTL);
        if seq <= self.confirmed_seq {
            return;
        }
        let edits = self.confirmed_seq + 1..=seq;
        self.confirmed_seq = seq;
        let short = |lines: &[String]| lines.iter().take(MAX_NOT_APPLIED_LINES).map(|line| line.chars().take(MAX_NOT_APPLIED_CHARS).collect()).collect();
        // The user's lines stayed, so their file is there.
        self.not_applied.extend(lost.iter().filter(|lost| page_files.contains_key(&lost.path)).map(|lost| Lost {
            edits: edits.clone(),
            at: Instant::now(),
            what: NotApplied { path: lost.path.clone(), line: lost.line, yours: short(&lost.yours), kept: short(&lost.kept) },
        }));
        let extra = self.not_applied.len().saturating_sub(MAX_NOT_APPLIED);
        self.not_applied.drain(..extra);
    }

    /// An agent reads a file.
    fn read_by_agent(&mut self, path: &str) -> Option<String> {
        let content = self.files.get(path)?.clone();
        self.known_to_agents.insert(path.to_string(), Sha256::digest(content.as_bytes()).into());
        Some(content)
    }

    /// An agent creates or replaces a file. A file that has changed in the browser since agents
    /// last saw it isn't replaced: that would undo what the user typed.
    fn write_by_agent(&mut self, path: &str, content: &str, mode: &str) -> Result<(), (StatusCode, String)> {
        match (mode, self.files.get(path)) {
            ("create", Some(_)) => return Err((StatusCode::CONFLICT, "File already exists".to_string())),
            ("replace", None) => return Err((StatusCode::NOT_FOUND, "File not found".to_string())),
            ("replace", Some(current)) => {
                let current: [u8; 32] = Sha256::digest(current.as_bytes()).into();
                if self.known_to_agents.get(path).is_some_and(|known| *known != current) {
                    return Err((StatusCode::CONFLICT, CHANGED_IN_BROWSER.to_string()));
                }
            }
            _ => {}
        }
        let mut next_files = self.files.clone();
        next_files.insert(path.to_string(), content.to_string());
        validate_files(&next_files).map_err(|error| (StatusCode::BAD_REQUEST, error))?;
        self.files = next_files;
        self.known_to_agents.insert(path.to_string(), Sha256::digest(content.as_bytes()).into());
        self.last_open_file = Some(path.to_string());
        Ok(())
    }
}

/// For a project, or a key, that no open page shares. A mistyped key looks the same as a closed
/// page: any key is only known by the pages that use it.
const NOT_CONNECTED: &str = "No open IDE tab shares this with your API key. Open the IDE, sign in, and check that the key is the one under AI > MCP Setup.";

const CHANGED_IN_BROWSER: &str =
    "The user has changed this file in the browser since you last read it. Read it again, then make your edit.";

const NOT_CONFIRMED: &str =
    "The IDE tab hasn't picked up this edit yet. If the user is changing the same lines, theirs will stay.";

/// What an agent's edit lost, because the user was changing the same lines. Without `line`, the
/// edit deleted or moved the file, which is still there.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NotApplied {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    /// The agent's lines, and the user's that are there instead.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub yours: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kept: Vec<String>,
}

/// Lost in a merge of these edits (their seqs). The page only gets the text they led to, so it can't
/// tell which of them lost it.
#[derive(Clone)]
struct Lost {
    edits: std::ops::RangeInclusive<u64>,
    at: Instant,
    what: NotApplied,
}

#[derive(Deserialize)]
pub struct BrowserHeartbeatRequest {
    pub session_id: String,
    pub active_workspace_id: Option<String>,
    #[serde(rename = "lastSeq")]
    pub last_seq: Option<u64>,
    pub workspaces: Vec<BrowserWorkspace>,
}

#[derive(Deserialize)]
pub struct BrowserWorkspace {
    pub id: String,
    pub name: String,
    pub files: HashMap<String, String>,
    #[serde(rename = "lastOpenFile")]
    pub last_open_file: Option<String>,
    #[serde(rename = "updatedAt")]
    pub updated_at: Option<u64>,
    /// What agents' edits lost when the page merged them with the user's.
    #[serde(rename = "notApplied", default)]
    pub not_applied: Vec<NotApplied>,
}

#[derive(Serialize)]
struct BrowserHeartbeatResponse {
    ok: bool,
    projects: Vec<ProjectSummary>,
    /// The workspaces whose files were taken. The others have changes from agents that the page
    /// hasn't fetched yet.
    accepted: Vec<String>,
}

#[derive(Deserialize)]
pub struct BrowserCloseRequest {
    pub session_id: String,
}

#[derive(Deserialize)]
pub struct BrowserChangesQuery {
    pub session_id: String,
    pub since: Option<u64>,
}

#[derive(Serialize)]
struct BrowserChangesResponse {
    seq: u64,
    projects: Vec<ProjectSnapshot>,
}

#[derive(Serialize)]
pub struct ProjectSummary {
    pub id: String,
    pub name: String,
    pub files: usize,
    pub revision: u64,
    #[serde(rename = "updatedAt")]
    pub updated_at: u64,
    #[serde(rename = "lastOpenFile")]
    pub last_open_file: Option<String>,
    pub active: bool,
}

#[derive(Serialize)]
pub struct ProjectSnapshot {
    pub id: String,
    pub name: String,
    pub files: HashMap<String, String>,
    pub revision: u64,
    #[serde(rename = "updatedAt")]
    pub updated_at: u64,
    #[serde(rename = "lastOpenFile")]
    pub last_open_file: Option<String>,
}

#[derive(Serialize)]
pub struct FileEntry {
    pub path: String,
    pub size: usize,
}

#[derive(Serialize)]
pub struct FileContent {
    pub path: String,
    pub content: String,
    pub revision: u64,
}

#[derive(Deserialize)]
pub struct FileQuery {
    pub path: String,
}

#[derive(Deserialize)]
pub struct UpsertFileRequest {
    pub path: String,
    pub content: String,
    pub mode: Option<String>,
}

#[derive(Deserialize)]
pub struct MoveFileRequest {
    #[serde(rename = "fromPath")]
    pub from_path: String,
    #[serde(rename = "toPath")]
    pub to_path: String,
}

#[derive(Deserialize)]
pub struct RunCommandRequest {
    pub command: String,
}

#[derive(Serialize)]
pub struct MutationResponse {
    /// Whether all of the edit was applied, as far as is known.
    pub ok: bool,
    pub revision: u64,
    pub seq: u64,
    #[serde(rename = "notApplied", skip_serializing_if = "Vec::is_empty")]
    pub not_applied: Vec<NotApplied>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl MutationResponse {
    /// The answer to the edit that `project` has just taken.
    fn taken(project: &ProjectRecord) -> Self {
        Self { ok: true, revision: project.revision, seq: project.change_seq, not_applied: Vec::new(), message: None }
    }
}

#[derive(Serialize)]
pub struct CommandResponse {
    pub ok: bool,
    pub command: String,
    pub output: String,
    pub revision: u64,
    /// How long it waited in the build queue, and how long it then ran.
    pub queue_seconds: u64,
    pub run_seconds: u64,
}

#[derive(Serialize)]
struct ErrorResponse {
    error: String,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn error_response(status: actix_web::http::StatusCode, message: impl Into<String>) -> HttpResponse {
    HttpResponse::build(status).json(ErrorResponse {
        error: message.into(),
    })
}

pub(crate) fn bearer_hash(req: &HttpRequest) -> Result<String, HttpResponse> {
    let header = req
        .headers()
        .get(actix_web::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();

    let Some(token) = header.strip_prefix("Bearer ") else {
        return Err(error_response(
            actix_web::http::StatusCode::UNAUTHORIZED,
            "Missing bearer token",
        ));
    };

    let token = token.trim();
    if token.len() < 32 {
        return Err(error_response(
            actix_web::http::StatusCode::UNAUTHORIZED,
            "Bearer token is too short",
        ));
    }

    let mut hash = Sha256::new();
    hash.update(token.as_bytes());
    Ok(hex::encode(hash.finalize()))
}

fn is_safe_relative_path(path: &str) -> bool {
    if path.is_empty() {
        return false;
    }

    let candidate = Path::new(path);
    if candidate.is_absolute() {
        return false;
    }

    let mut saw_segment = false;
    for component in candidate.components() {
        match component {
            Component::Normal(segment) => {
                let Some(segment) = segment.to_str() else {
                    return false;
                };
                if segment == "." || segment == ".." {
                    return false;
                }
                if !segment
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
                {
                    return false;
                }
                saw_segment = true;
            }
            _ => return false,
        }
    }

    saw_segment
}

fn validate_files(files: &HashMap<String, String>) -> Result<(), String> {
    if files.len() > MAX_FILES {
        return Err(format!("Workspace exceeds {} files", MAX_FILES));
    }

    let mut total = 0usize;
    for (path, content) in files {
        if !is_safe_relative_path(path) {
            return Err(format!("Invalid file path: {}", path));
        }
        let size = content.len();
        if size > MAX_FILE_BYTES {
            return Err(format!("File exceeds 1 MiB: {}", path));
        }
        total = total.saturating_add(size);
    }

    if total > MAX_WORKSPACE_BYTES {
        return Err("Workspace exceeds 8 MiB".to_string());
    }

    Ok(())
}

fn cleanup_expired(store: &mut McpStore) {
    for user in store.users.values_mut() {
        user.close_projects(|project| project.last_seen.elapsed() > SESSION_TTL);
        user.closed.retain(|_, project| project.last_seen.elapsed() <= CLOSED_TTL);
    }
    store.users.retain(|_, user| !user.projects.is_empty() || !user.closed.is_empty());
}

impl UserProjects {
    /// Takes the projects that `is_gone` out of agents' reach, and keeps the edits that would be
    /// lost with them.
    fn close_projects(&mut self, is_gone: impl Fn(&ProjectRecord) -> bool) {
        let gone = self.projects.iter().filter(|(_, project)| is_gone(project)).map(|(id, _)| id.clone()).collect::<Vec<_>>();
        for id in gone {
            if let Some(mut project) = self.projects.remove(&id) {
                if project.has_undelivered_changes() {
                    project.last_seen = Instant::now();
                    self.closed.insert(id, project);
                }
            }
        }
    }
}

fn project_summary(project: &ProjectRecord) -> ProjectSummary {
    ProjectSummary {
        id: project.id.clone(),
        name: project.name.clone(),
        files: project.files.len(),
        revision: project.revision,
        updated_at: project.updated_at,
        last_open_file: project.last_open_file.clone(),
        active: project.active,
    }
}

fn project_snapshot(project: &ProjectRecord) -> ProjectSnapshot {
    ProjectSnapshot {
        id: project.id.clone(),
        name: project.name.clone(),
        files: project.files.clone(),
        revision: project.revision,
        updated_at: project.updated_at,
        last_open_file: project.last_open_file.clone(),
    }
}

fn touch_project(project: &mut ProjectRecord, seq: u64) {
    project.updated_at = now_ms();
    project.revision = project.revision.saturating_add(1);
    project.change_seq = seq;
    project.last_seen = Instant::now();
}

/// Finishes the answer to an agent's edit of `paths`: waits until the page has merged the edit with
/// what the user was typing, and says what was lost. When several edits of a file were merged at once,
/// each one's answer has all that was lost in the file.
pub(crate) async fn confirm_edit(
    state: &Data<McpState>,
    user_key: &str,
    project_id: &str,
    paths: &[&str],
    mut response: MutationResponse,
) -> MutationResponse {
    let paths = paths.iter().filter_map(|path| normalize_mcp_path(path).ok()).collect::<Vec<_>>();
    let asked = Instant::now();
    loop {
        {
            let Ok(store) = state.store.lock() else { break };
            // The page may be closed by now.
            let Some(project) = store.users.get(user_key).and_then(|user| user.projects.get(project_id)) else { break };
            if project.confirmed_seq >= response.seq {
                response.not_applied = project
                    .not_applied
                    .iter()
                    .filter(|lost| lost.edits.contains(&response.seq) && paths.contains(&lost.what.path))
                    .map(|lost| lost.what.clone())
                    .collect();
                if !response.not_applied.is_empty() {
                    response.ok = false;
                    response.message = Some(describe_not_applied(&response.not_applied));
                }
                return response;
            }
            if asked.elapsed() >= CONFIRM_WAIT || !project.last_polled.is_some_and(|polled| polled.elapsed() < PAGE_SILENT) {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    response.message = Some(NOT_CONFIRMED.to_string());
    response
}

fn describe_not_applied(lost: &[NotApplied]) -> String {
    let mut sentences = Vec::new();
    if lost.iter().any(|lost| lost.line.is_some()) {
        sentences.push(
            "The user was changing the lines in notApplied, so theirs (kept) stayed and yours were not applied. Any other changes in your edit were. Read the file again before you change it."
                .to_string(),
        );
    }
    sentences.extend(lost.iter().filter(|lost| lost.line.is_none()).map(|lost| format!("{} is still there, because the user was changing it.", lost.path)));
    sentences.join(" ")
}

fn mutate_project<F>(
    state: &Data<McpState>,
    user_key: &str,
    project_id: &str,
    mut change: F,
) -> Result<MutationResponse, HttpResponse>
where
    F: FnMut(&mut ProjectRecord) -> Result<(), HttpResponse>,
{
    let mut store = state.store.lock().map_err(|_| {
        error_response(
            actix_web::http::StatusCode::INTERNAL_SERVER_ERROR,
            "MCP store lock failed",
        )
    })?;
    cleanup_expired(&mut store);
    let user = store.users.get_mut(user_key).ok_or_else(|| {
        error_response(
            actix_web::http::StatusCode::NOT_FOUND,
            NOT_CONNECTED,
        )
    })?;
    {
        let project = user.projects.get_mut(project_id).ok_or_else(|| {
            error_response(
                actix_web::http::StatusCode::NOT_FOUND,
                NOT_CONNECTED,
            )
        })?;
        change(project)?;
    }
    user.next_seq = user.next_seq.saturating_add(1);
    let project = user.projects.get_mut(project_id).ok_or_else(|| {
        error_response(
            actix_web::http::StatusCode::NOT_FOUND,
            NOT_CONNECTED,
        )
    })?;
    touch_project(project, user.next_seq);
    Ok(MutationResponse::taken(project))
}

pub(crate) fn project_summaries_for_user(
    state: &Data<McpState>,
    user_key: &str,
) -> Result<Vec<ProjectSummary>, String> {
    let mut store = state
        .store
        .lock()
        .map_err(|_| "MCP store lock failed".to_string())?;
    cleanup_expired(&mut store);
    Ok(store
        .users
        .get(user_key)
        .map(|user| {
            user.projects
                .values()
                .map(project_summary)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default())
}

pub(crate) fn project_snapshot_for_user(
    state: &Data<McpState>,
    user_key: &str,
    project_id: &str,
) -> Result<ProjectSnapshot, String> {
    let mut store = state
        .store
        .lock()
        .map_err(|_| "MCP store lock failed".to_string())?;
    cleanup_expired(&mut store);
    store
        .users
        .get(user_key)
        .and_then(|user| user.projects.get(project_id))
        .map(project_snapshot)
        .ok_or_else(|| NOT_CONNECTED.to_string())
}

pub(crate) fn list_project_files_for_user(
    state: &Data<McpState>,
    user_key: &str,
    project_id: &str,
) -> Result<Vec<FileEntry>, String> {
    let snapshot = project_snapshot_for_user(state, user_key, project_id)?;
    let mut files = snapshot
        .files
        .iter()
        .map(|(path, content)| FileEntry {
            path: path.clone(),
            size: content.len(),
        })
        .collect::<Vec<_>>();
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

pub(crate) fn read_project_file_for_user(
    state: &Data<McpState>,
    user_key: &str,
    project_id: &str,
    path: &str,
) -> Result<FileContent, String> {
    let file_path = normalize_mcp_path(path)?;
    let mut store = state
        .store
        .lock()
        .map_err(|_| "MCP store lock failed".to_string())?;
    cleanup_expired(&mut store);
    let project = store
        .users
        .get_mut(user_key)
        .and_then(|user| user.projects.get_mut(project_id))
        .ok_or_else(|| NOT_CONNECTED.to_string())?;
    project
        .read_by_agent(&file_path)
        .map(|content| FileContent {
            path: file_path,
            content,
            revision: project.revision,
        })
        .ok_or_else(|| "File not found".to_string())
}

pub(crate) fn upsert_project_file_for_user(
    state: &Data<McpState>,
    user_key: &str,
    project_id: &str,
    path: &str,
    content: &str,
    mode: &str,
) -> Result<MutationResponse, String> {
    let file_path = normalize_mcp_path(path)?;
    if content.len() > MAX_FILE_BYTES {
        return Err("File exceeds 1 MiB".to_string());
    }
    if mode != "create" && mode != "replace" {
        return Err("mode must be create or replace".to_string());
    }

    let mut store = state
        .store
        .lock()
        .map_err(|_| "MCP store lock failed".to_string())?;
    cleanup_expired(&mut store);
    let user = store
        .users
        .get_mut(user_key)
        .ok_or_else(|| NOT_CONNECTED.to_string())?;
    {
        let project = user
            .projects
            .get_mut(project_id)
            .ok_or_else(|| NOT_CONNECTED.to_string())?;
        project.write_by_agent(&file_path, content, mode).map_err(|(_, error)| error)?;
    }
    user.next_seq = user.next_seq.saturating_add(1);
    let project = user
        .projects
        .get_mut(project_id)
        .ok_or_else(|| NOT_CONNECTED.to_string())?;
    touch_project(project, user.next_seq);
    Ok(MutationResponse::taken(project))
}

pub(crate) fn delete_project_file_for_user(
    state: &Data<McpState>,
    user_key: &str,
    project_id: &str,
    path: &str,
) -> Result<MutationResponse, String> {
    let file_path = normalize_mcp_path(path)?;
    let mut store = state
        .store
        .lock()
        .map_err(|_| "MCP store lock failed".to_string())?;
    cleanup_expired(&mut store);
    let user = store
        .users
        .get_mut(user_key)
        .ok_or_else(|| NOT_CONNECTED.to_string())?;
    {
        let project = user
            .projects
            .get_mut(project_id)
            .ok_or_else(|| NOT_CONNECTED.to_string())?;
        if file_path == "Cargo.toml" {
            return Err("Cargo.toml cannot be deleted".to_string());
        }
        if project.files.len() <= 1 {
            return Err("Cannot delete the last file".to_string());
        }
        if project.files.remove(&file_path).is_none() {
            return Err("File not found".to_string());
        }
        if project.last_open_file.as_deref() == Some(&file_path) {
            project.last_open_file = project.files.keys().min().cloned();
        }
    }
    user.next_seq = user.next_seq.saturating_add(1);
    let project = user
        .projects
        .get_mut(project_id)
        .ok_or_else(|| NOT_CONNECTED.to_string())?;
    touch_project(project, user.next_seq);
    Ok(MutationResponse::taken(project))
}

pub(crate) fn move_project_file_for_user(
    state: &Data<McpState>,
    user_key: &str,
    project_id: &str,
    from_path: &str,
    to_path: &str,
) -> Result<MutationResponse, String> {
    let from_path = normalize_mcp_path(from_path)?;
    let to_path = normalize_mcp_path(to_path)?;
    let mut store = state
        .store
        .lock()
        .map_err(|_| "MCP store lock failed".to_string())?;
    cleanup_expired(&mut store);
    let user = store
        .users
        .get_mut(user_key)
        .ok_or_else(|| NOT_CONNECTED.to_string())?;
    {
        let project = user
            .projects
            .get_mut(project_id)
            .ok_or_else(|| NOT_CONNECTED.to_string())?;
        if from_path == "Cargo.toml" {
            return Err("Cargo.toml cannot be moved".to_string());
        }
        if project.files.contains_key(&to_path) {
            return Err("Destination file already exists".to_string());
        }
        let Some(content) = project.files.remove(&from_path) else {
            return Err("Source file not found".to_string());
        };
        project.files.insert(to_path.clone(), content);
        if project.last_open_file.as_deref() == Some(&from_path) {
            project.last_open_file = Some(to_path);
        }
    }
    user.next_seq = user.next_seq.saturating_add(1);
    let project = user
        .projects
        .get_mut(project_id)
        .ok_or_else(|| NOT_CONNECTED.to_string())?;
    touch_project(project, user.next_seq);
    Ok(MutationResponse::taken(project))
}

pub(crate) async fn run_project_command_for_user(
    state: &Data<McpState>,
    user_key: &str,
    client: &str,
    project_id: &str,
    command: &str,
) -> Result<CommandResponse, String> {
    // The AI assistant's builds, tests and audits, counted apart from MCP clients' commands.
    let pending = Pending::new(Event::AiCommand);
    let command_name = command.trim().to_ascii_lowercase();
    if command_name == "deploy" {
        pending.finish(Outcome::Invalid);
        return Err("Deploy is not supported by the MCP API in v1".to_string());
    }
    let job = match command_name.as_str() {
        "build" => Job::Build,
        "test" => Job::Test,
        "audit" => Job::Scout,
        _ => {
            pending.finish(Outcome::Invalid);
            return Err("Unsupported command. Allowed commands: build, test, audit, deploy".to_string());
        }
    };

    let (files, revision) = {
        let mut store = match state.store.lock() {
            Ok(store) => store,
            Err(_) => {
                pending.finish(Outcome::Failed);
                return Err("MCP store lock failed".to_string());
            }
        };
        cleanup_expired(&mut store);
        let Some(project) = store
            .users
            .get(user_key)
            .and_then(|user| user.projects.get(project_id))
        else {
            pending.finish(Outcome::Invalid);
            return Err(NOT_CONNECTED.to_string());
        };
        (project.files.clone(), project.revision)
    };

    let Some(code) = extract_main_source(&files) else {
        pending.finish(Outcome::Invalid);
        return Err("No src/lib.rs or lib.rs file found".to_string());
    };

    // Jobs count against the connection address, like jobs started from the page.
    let asked = Instant::now();
    let mut ticket = match BUILD_QUEUE.enqueue(client) {
        Ok(ticket) => ticket,
        Err(e) => {
            pending.finish(Outcome::Refused);
            return Err(e.user_message().trim().to_string());
        }
    };
    let Some(_permit) = ticket.turn().await else {
        pending.finish(Outcome::Refused);
        return Err("Server shutting down".to_string());
    };

    Ok(run_mcp_job(job, command_name, &code, files, revision, asked, pending).await)
}

#[post("/api/mcp/v1/browser/heartbeat")]
pub async fn browser_heartbeat(
    req: HttpRequest,
    state: Data<McpState>,
    auth: Data<crate::auth::AuthState>,
    body: web::Json<BrowserHeartbeatRequest>,
) -> impl Responder {
    let user_key = match bearer_hash(&req) {
        Ok(key) => key,
        Err(response) => return response,
    };
    // The page shares its projects with MCP clients only while someone is signed in on it.
    // Signed out (or disabled on the portal), the key's projects go at once, so its MCP
    // clients can't run anything more.
    let client = match auth.require(&req).await {
        Ok(client) => client,
        Err(response) => {
            if let Ok(mut store) = state.store.lock() {
                store.users.remove(&user_key);
            }
            return response;
        }
    };

    if body.session_id.trim().len() < 8 {
        return error_response(
            actix_web::http::StatusCode::BAD_REQUEST,
            "session_id is required",
        );
    }

    let mut store = match state.store.lock() {
        Ok(store) => store,
        Err(_) => {
            return error_response(
                actix_web::http::StatusCode::INTERNAL_SERVER_ERROR,
                "MCP store lock failed",
            )
        }
    };
    cleanup_expired(&mut store);

    let is_new_user = !store.users.contains_key(&user_key);
    if is_new_user && store.users.len() >= MAX_USERS {
        return error_response(
            actix_web::http::StatusCode::SERVICE_UNAVAILABLE,
            "MCP relay is at capacity",
        );
    }

    let user = store.users.entry(user_key).or_default();
    user.client = Some(client);
    // After a restart (or a long pause) the numbering starts over here, but not on the page.
    user.next_seq = user.next_seq.max(body.last_seq.unwrap_or(0));
    let mut summaries = Vec::new();
    let mut accepted = Vec::new();
    let session_id = body.session_id.trim().to_string();
    if body.workspaces.len() > MAX_PROJECTS_PER_USER {
        return error_response(
            actix_web::http::StatusCode::BAD_REQUEST,
            format!("Session exceeds {} projects", MAX_PROJECTS_PER_USER),
        );
    }
    let published_ids = body
        .workspaces
        .iter()
        .map(|workspace| workspace.id.clone())
        .collect::<HashSet<_>>();
    user.projects.retain(|_, project| {
        project.session_id != session_id || published_ids.contains(&project.id)
    });

    for workspace in &body.workspaces {
        if workspace.id.trim().is_empty() {
            return error_response(
                actix_web::http::StatusCode::BAD_REQUEST,
                "Workspace id is required",
            );
        }
        if let Err(error) = validate_files(&workspace.files) {
            return error_response(actix_web::http::StatusCode::BAD_REQUEST, error);
        }

        if let Some(closed) = user.closed.remove(&workspace.id) {
            user.projects.entry(workspace.id.clone()).or_insert(closed);
        }
        let project = user
            .projects
            .entry(workspace.id.clone())
            .or_insert_with(|| ProjectRecord {
                id: workspace.id.clone(),
                name: workspace.name.clone(),
                files: workspace.files.clone(),
                last_open_file: workspace.last_open_file.clone(),
                updated_at: workspace.updated_at.unwrap_or_else(now_ms),
                revision: 0,
                change_seq: 0,
                delivered_seq: 0,
                confirmed_seq: 0,
                last_polled: None,
                not_applied: Vec::new(),
                known_to_agents: HashMap::new(),
                session_id: session_id.clone(),
                active: false,
                last_seen: Instant::now(),
            });

        if project.session_id == session_id {
            if body.last_seq.unwrap_or(0) >= project.change_seq {
                project.delivered_seq = project.change_seq;
            }
            project.page_merged(body.last_seq.unwrap_or(0), &workspace.not_applied, &workspace.files);
        } else if project.has_undelivered_changes() {
            // Another page shares the project now, which hasn't seen these changes either.
            user.next_seq = user.next_seq.saturating_add(1);
            project.change_seq = user.next_seq;
        }
        // The page's files replace the ones here, unless agents' changes to them would be lost.
        if !project.has_undelivered_changes() {
            project.name = workspace.name.clone();
            project.files = workspace.files.clone();
            project.last_open_file = workspace.last_open_file.clone();
            project.updated_at = workspace.updated_at.unwrap_or_else(now_ms);
            accepted.push(workspace.id.clone());
        }
        project.session_id = session_id.clone();
        project.active = body.active_workspace_id.as_deref() == Some(project.id.as_str());
        project.last_seen = Instant::now();
        summaries.push(project_summary(project));
    }

    HttpResponse::Ok().json(BrowserHeartbeatResponse {
        ok: true,
        projects: summaries,
        accepted,
    })
}

/// The page is going away (it was closed or reloaded). Agents' edits are refused from now on,
/// rather than taken with nobody there to save them.
#[post("/api/mcp/v1/browser/close")]
pub async fn browser_close(
    req: HttpRequest,
    state: Data<McpState>,
    body: web::Json<BrowserCloseRequest>,
) -> impl Responder {
    let user_key = match bearer_hash(&req) {
        Ok(key) => key,
        Err(response) => return response,
    };
    if let Ok(mut store) = state.store.lock() {
        if let Some(user) = store.users.get_mut(&user_key) {
            user.close_projects(|project| project.session_id == body.session_id.trim());
        }
        cleanup_expired(&mut store);
    }
    HttpResponse::NoContent().finish()
}

#[get("/api/mcp/v1/browser/changes")]
pub async fn browser_changes(
    req: HttpRequest,
    state: Data<McpState>,
    query: web::Query<BrowserChangesQuery>,
) -> impl Responder {
    let user_key = match bearer_hash(&req) {
        Ok(key) => key,
        Err(response) => return response,
    };
    let since = query.since.unwrap_or(0);

    let mut store = match state.store.lock() {
        Ok(store) => store,
        Err(_) => {
            return error_response(
                actix_web::http::StatusCode::INTERNAL_SERVER_ERROR,
                "MCP store lock failed",
            )
        }
    };
    cleanup_expired(&mut store);

    let mut seq = since;
    let mut projects = Vec::new();
    if let Some(user) = store.users.get_mut(&user_key) {
        for project in user.projects.values_mut() {
            if project.session_id != query.session_id {
                continue;
            }
            project.last_polled = Some(Instant::now());
            if project.change_seq > since {
                project.last_seen = Instant::now();
                seq = seq.max(project.change_seq);
                projects.push(project_snapshot(project));
            } else {
                project.delivered_seq = project.change_seq;
            }
        }
    }

    HttpResponse::Ok().json(BrowserChangesResponse { seq, projects })
}

#[get("/api/mcp/v1/projects")]
pub async fn list_projects(req: HttpRequest, state: Data<McpState>) -> impl Responder {
    if let Err(response) = crate::mcp_package::require_supported_client(&req) {
        return response;
    }
    let user_key = match bearer_hash(&req) {
        Ok(key) => key,
        Err(response) => return response,
    };

    let mut store = match state.store.lock() {
        Ok(store) => store,
        Err(_) => {
            return error_response(
                actix_web::http::StatusCode::INTERNAL_SERVER_ERROR,
                "MCP store lock failed",
            )
        }
    };
    cleanup_expired(&mut store);
    let projects = store
        .users
        .get(&user_key)
        .map(|user| {
            user.projects
                .values()
                .map(project_summary)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    if projects.is_empty() {
        return error_response(StatusCode::NOT_FOUND, NOT_CONNECTED);
    }
    HttpResponse::Ok().json(projects)
}

#[get("/api/mcp/v1/projects/{project_id}")]
pub async fn get_project(
    req: HttpRequest,
    state: Data<McpState>,
    path: web::Path<String>,
) -> impl Responder {
    if let Err(response) = crate::mcp_package::require_supported_client(&req) {
        return response;
    }
    let user_key = match bearer_hash(&req) {
        Ok(key) => key,
        Err(response) => return response,
    };
    let project_id = path.into_inner();

    let mut store = match state.store.lock() {
        Ok(store) => store,
        Err(_) => {
            return error_response(
                actix_web::http::StatusCode::INTERNAL_SERVER_ERROR,
                "MCP store lock failed",
            )
        }
    };
    cleanup_expired(&mut store);
    match store
        .users
        .get_mut(&user_key)
        .and_then(|user| user.projects.get_mut(&project_id))
    {
        Some(project) => {
            for path in project.files.keys().cloned().collect::<Vec<_>>() {
                project.read_by_agent(&path);
            }
            HttpResponse::Ok().json(project_snapshot(project))
        }
        None => error_response(
            actix_web::http::StatusCode::NOT_FOUND,
            NOT_CONNECTED,
        ),
    }
}

#[get("/api/mcp/v1/projects/{project_id}/files")]
pub async fn list_files(
    req: HttpRequest,
    state: Data<McpState>,
    path: web::Path<String>,
) -> impl Responder {
    if let Err(response) = crate::mcp_package::require_supported_client(&req) {
        return response;
    }
    let user_key = match bearer_hash(&req) {
        Ok(key) => key,
        Err(response) => return response,
    };
    let project_id = path.into_inner();

    let mut store = match state.store.lock() {
        Ok(store) => store,
        Err(_) => {
            return error_response(
                actix_web::http::StatusCode::INTERNAL_SERVER_ERROR,
                "MCP store lock failed",
            )
        }
    };
    cleanup_expired(&mut store);
    let Some(project) = store
        .users
        .get(&user_key)
        .and_then(|user| user.projects.get(&project_id))
    else {
        return error_response(
            actix_web::http::StatusCode::NOT_FOUND,
            NOT_CONNECTED,
        );
    };

    let mut files = project
        .files
        .iter()
        .map(|(path, content)| FileEntry {
            path: path.clone(),
            size: content.len(),
        })
        .collect::<Vec<_>>();
    files.sort_by(|a, b| a.path.cmp(&b.path));

    HttpResponse::Ok().json(files)
}

#[get("/api/mcp/v1/projects/{project_id}/file")]
pub async fn read_file(
    req: HttpRequest,
    state: Data<McpState>,
    path: web::Path<String>,
    query: web::Query<FileQuery>,
) -> impl Responder {
    if let Err(response) = crate::mcp_package::require_supported_client(&req) {
        return response;
    }
    let user_key = match bearer_hash(&req) {
        Ok(key) => key,
        Err(response) => return response,
    };
    let project_id = path.into_inner();
    let file_path = match normalize_mcp_path(&query.path) {
        Ok(path) => path,
        Err(error) => return error_response(actix_web::http::StatusCode::BAD_REQUEST, error),
    };

    let mut store = match state.store.lock() {
        Ok(store) => store,
        Err(_) => {
            return error_response(
                actix_web::http::StatusCode::INTERNAL_SERVER_ERROR,
                "MCP store lock failed",
            )
        }
    };
    cleanup_expired(&mut store);
    let Some(project) = store
        .users
        .get_mut(&user_key)
        .and_then(|user| user.projects.get_mut(&project_id))
    else {
        return error_response(
            actix_web::http::StatusCode::NOT_FOUND,
            NOT_CONNECTED,
        );
    };

    match project.read_by_agent(&file_path) {
        Some(content) => HttpResponse::Ok().json(FileContent {
            path: file_path,
            content,
            revision: project.revision,
        }),
        None => error_response(actix_web::http::StatusCode::NOT_FOUND, "File not found"),
    }
}

#[post("/api/mcp/v1/projects/{project_id}/file")]
pub async fn upsert_file(
    req: HttpRequest,
    state: Data<McpState>,
    path: web::Path<String>,
    body: web::Json<UpsertFileRequest>,
) -> impl Responder {
    if let Err(response) = crate::mcp_package::require_supported_client(&req) {
        return response;
    }
    let user_key = match bearer_hash(&req) {
        Ok(key) => key,
        Err(response) => return response,
    };
    let project_id = path.into_inner();
    let file_path = match normalize_mcp_path(&body.path) {
        Ok(path) => path,
        Err(error) => return error_response(actix_web::http::StatusCode::BAD_REQUEST, error),
    };
    if body.content.len() > MAX_FILE_BYTES {
        return error_response(
            actix_web::http::StatusCode::BAD_REQUEST,
            "File exceeds 1 MiB",
        );
    }
    let mode = body.mode.as_deref().unwrap_or("replace");
    if mode != "create" && mode != "replace" {
        return error_response(
            actix_web::http::StatusCode::BAD_REQUEST,
            "mode must be create or replace",
        );
    }

    match mutate_project(&state, &user_key, &project_id, |project| {
        project
            .write_by_agent(&file_path, &body.content, mode)
            .map_err(|(status, error)| error_response(status, error))
    }) {
        Ok(response) => HttpResponse::Ok().json(confirm_edit(&state, &user_key, &project_id, &[&file_path], response).await),
        Err(response) => response,
    }
}

#[delete("/api/mcp/v1/projects/{project_id}/file")]
pub async fn delete_file(
    req: HttpRequest,
    state: Data<McpState>,
    path: web::Path<String>,
    query: web::Query<FileQuery>,
) -> impl Responder {
    if let Err(response) = crate::mcp_package::require_supported_client(&req) {
        return response;
    }
    let user_key = match bearer_hash(&req) {
        Ok(key) => key,
        Err(response) => return response,
    };
    let project_id = path.into_inner();
    let file_path = match normalize_mcp_path(&query.path) {
        Ok(path) => path,
        Err(error) => return error_response(actix_web::http::StatusCode::BAD_REQUEST, error),
    };

    match mutate_project(&state, &user_key, &project_id, |project| {
        if file_path == "Cargo.toml" {
            return Err(error_response(
                actix_web::http::StatusCode::BAD_REQUEST,
                "Cargo.toml cannot be deleted",
            ));
        }
        if project.files.len() <= 1 {
            return Err(error_response(
                actix_web::http::StatusCode::BAD_REQUEST,
                "Cannot delete the last file",
            ));
        }
        if project.files.remove(&file_path).is_none() {
            return Err(error_response(
                actix_web::http::StatusCode::NOT_FOUND,
                "File not found",
            ));
        }
        if project.last_open_file.as_deref() == Some(&file_path) {
            project.last_open_file = project.files.keys().min().cloned();
        }
        Ok(())
    }) {
        Ok(response) => HttpResponse::Ok().json(confirm_edit(&state, &user_key, &project_id, &[&file_path], response).await),
        Err(response) => response,
    }
}

#[post("/api/mcp/v1/projects/{project_id}/move")]
pub async fn move_file(
    req: HttpRequest,
    state: Data<McpState>,
    path: web::Path<String>,
    body: web::Json<MoveFileRequest>,
) -> impl Responder {
    if let Err(response) = crate::mcp_package::require_supported_client(&req) {
        return response;
    }
    let user_key = match bearer_hash(&req) {
        Ok(key) => key,
        Err(response) => return response,
    };
    let project_id = path.into_inner();
    let from_path = match normalize_mcp_path(&body.from_path) {
        Ok(path) => path,
        Err(error) => return error_response(actix_web::http::StatusCode::BAD_REQUEST, error),
    };
    let to_path = match normalize_mcp_path(&body.to_path) {
        Ok(path) => path,
        Err(error) => return error_response(actix_web::http::StatusCode::BAD_REQUEST, error),
    };

    match mutate_project(&state, &user_key, &project_id, |project| {
        if from_path == "Cargo.toml" {
            return Err(error_response(
                actix_web::http::StatusCode::BAD_REQUEST,
                "Cargo.toml cannot be moved",
            ));
        }
        if project.files.contains_key(&to_path) {
            return Err(error_response(
                actix_web::http::StatusCode::CONFLICT,
                "Destination file already exists",
            ));
        }
        let Some(content) = project.files.remove(&from_path) else {
            return Err(error_response(
                actix_web::http::StatusCode::NOT_FOUND,
                "Source file not found",
            ));
        };
        project.files.insert(to_path.clone(), content);
        if project.last_open_file.as_deref() == Some(&from_path) {
            project.last_open_file = Some(to_path.clone());
        }
        Ok(())
    }) {
        Ok(response) => HttpResponse::Ok().json(confirm_edit(&state, &user_key, &project_id, &[&from_path, &to_path], response).await),
        Err(response) => response,
    }
}

#[post("/api/mcp/v1/projects/{project_id}/commands")]
pub async fn run_command(
    req: HttpRequest,
    state: Data<McpState>,
    auth: Data<crate::auth::AuthState>,
    path: web::Path<String>,
    body: web::Json<RunCommandRequest>,
) -> impl Responder {
    let pending = Pending::new(Event::McpCommand);
    if let Err(response) = crate::mcp_package::require_supported_client(&req) {
        pending.finish(Outcome::Refused);
        return response;
    }
    let user_key = match bearer_hash(&req) {
        Ok(key) => key,
        Err(response) => {
            pending.finish(Outcome::Invalid);
            return response;
        }
    };
    let project_id = path.into_inner();
    let command_name = body.command.trim().to_ascii_lowercase();

    if command_name == "deploy" {
        pending.finish(Outcome::Invalid);
        return error_response(
            actix_web::http::StatusCode::NOT_IMPLEMENTED,
            "Deploy is not supported by the MCP API in v1",
        );
    }

    let job = match command_name.as_str() {
        "build" => Job::Build,
        "test" => Job::Test,
        "audit" => Job::Scout,
        _ => {
            pending.finish(Outcome::Invalid);
            return error_response(
                actix_web::http::StatusCode::BAD_REQUEST,
                "Unsupported command. Allowed commands: build, test, audit, deploy",
            );
        }
    };

    let (files, revision, signed_in_client) = {
        let mut store = match state.store.lock() {
            Ok(store) => store,
            Err(_) => {
                pending.finish(Outcome::Failed);
                return error_response(
                    actix_web::http::StatusCode::INTERNAL_SERVER_ERROR,
                    "MCP store lock failed",
                );
            }
        };
        cleanup_expired(&mut store);
        let Some((user, project)) = store
            .users
            .get(&user_key)
            .and_then(|user| user.projects.get(&project_id).map(|project| (user, project)))
        else {
            pending.finish(Outcome::Invalid);
            return error_response(
                actix_web::http::StatusCode::NOT_FOUND,
                NOT_CONNECTED,
            );
        };
        (project.files.clone(), project.revision, user.client.clone())
    };

    let Some(code) = extract_main_source(&files) else {
        pending.finish(Outcome::Invalid);
        return error_response(
            actix_web::http::StatusCode::BAD_REQUEST,
            "No src/lib.rs or lib.rs file found",
        );
    };

    // Jobs count against the user signed in on the page that shares the project (the
    // heartbeat refuses keys without one). With sign-in off, against the connection address.
    let client = if auth.required() {
        match signed_in_client {
            Some(client) => client,
            None => {
                pending.finish(Outcome::Refused);
                return crate::auth::sign_in_refusal();
            }
        }
    } else {
        crate::client_address::client_key(&req)
    };
    let asked = Instant::now();
    let mut ticket = match BUILD_QUEUE.enqueue(&client) {
        Ok(ticket) => ticket,
        Err(error) => {
            pending.finish(Outcome::Refused);
            return error_response(
                actix_web::http::StatusCode::TOO_MANY_REQUESTS,
                error.user_message().trim(),
            );
        }
    };
    let Some(_permit) = ticket.turn().await else {
        pending.finish(Outcome::Refused);
        return error_response(
            actix_web::http::StatusCode::SERVICE_UNAVAILABLE,
            "Server shutting down",
        );
    };

    HttpResponse::Ok().json(run_mcp_job(job, command_name, &code, files, revision, asked, pending).await)
}

/// Runs a command's job and counts it in `pending`: invalid when the sandbox won't take the
/// project, else ok or failed. An MCP client that disconnects doesn't stop the handler (actix
/// keeps running it), so its command still runs to the end and counts as ok or failed;
/// `pending` only counts as abandoned if its future is dropped unfinished, as when the AI
/// assistant's page closes while one of its tools runs.
async fn run_mcp_job(
    job: Job,
    command: String,
    code: &str,
    files: HashMap<String, String>,
    revision: u64,
    asked: Instant,
    pending: Pending,
) -> CommandResponse {
    let started = Instant::now();
    let result = match Project::prepare(code, Some(files)) {
        Ok(project) => {
            let result = run_contract_job(job, &project, None).await;
            pending.finish(if result.is_ok() { Outcome::Ok } else { Outcome::Failed });
            result
        }
        Err(error) => {
            pending.finish(Outcome::Invalid);
            Err(error)
        }
    };
    let (ok, output) = match result {
        Ok(output) => (true, describe_job_output(&output)),
        Err(error) => (false, error),
    };
    CommandResponse {
        ok,
        command,
        output: plain_text(&output),
        revision,
        queue_seconds: started.duration_since(asked).as_secs(),
        run_seconds: started.elapsed().as_secs(),
    }
}

fn describe_job_output(output: &JobOutput) -> String {
    let mut text = String::from_utf8_lossy(&output.output).to_string();
    if let Some(wasm) = &output.wasm {
        text.push_str(&format!("\nBuild artifact: {} bytes of WASM\n", wasm.len()));
    }
    text
}

/// A terminal's output as text: without its colours and other control sequences, and with what a
/// line last showed where a progress display wrote over it (`\r`).
fn plain_text(output: &str) -> String {
    static CONTROL: Lazy<Regex> = Lazy::new(|| Regex::new(r"\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\)|[@-Z\\^_])").unwrap());
    let text = CONTROL.replace_all(output, "");
    text.split('\n')
        .map(|line| line.trim_end_matches('\r').rsplit('\r').next().unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n")
}

fn normalize_mcp_path(path: &str) -> Result<String, String> {
    let normalized = path
        .trim()
        .replace('\\', "/")
        .trim_start_matches('/')
        .to_string();
    if !is_safe_relative_path(&normalized) {
        return Err(format!("Invalid file path: {}", path));
    }
    Ok(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;
    use actix_web::{test as actix_test, web, App};
    use serde_json::json;

    #[test]
    fn validates_safe_paths() {
        assert!(is_safe_relative_path("src/lib.rs"));
        assert!(is_safe_relative_path("contracts/hello_world/src/lib.rs"));
        assert!(!is_safe_relative_path("../src/lib.rs"));
        assert!(!is_safe_relative_path("/src/lib.rs"));
        assert!(!is_safe_relative_path("src/lib rs"));
        assert!(!is_safe_relative_path(""));
    }

    #[test]
    fn enforces_workspace_limits() {
        let mut files = HashMap::new();
        files.insert("Cargo.toml".to_string(), "x".to_string());
        assert!(validate_files(&files).is_ok());

        files.insert("../bad".to_string(), "x".to_string());
        assert!(validate_files(&files).is_err());
    }

    /// MCP clients' commands and the AI assistant's own are counted apart, and a command that
    /// can't run counts as invalid (src/stats.rs).
    #[actix_web::test]
    async fn commands_are_counted_by_who_asked_and_how_they_ended() {
        use crate::stats::{today, Event};
        let state = web::Data::new(McpState::default());
        let app = actix_test::init_service(App::new().app_data(state.clone()).app_data(web::Data::new(crate::auth::AuthState::new(None))).service(run_command)).await;
        let token = "c".repeat(40);
        let mcp_before = today(Event::McpCommand);
        let ai_before = today(Event::AiCommand);

        let no_key = actix_test::TestRequest::post()
            .uri("/api/mcp/v1/projects/p1/commands")
            .set_json(json!({ "command": "build" }))
            .to_request();
        assert_eq!(actix_test::call_service(&app, no_key).await.status(), StatusCode::UNAUTHORIZED);
        let unknown_project = actix_test::TestRequest::post()
            .uri("/api/mcp/v1/projects/p1/commands")
            .insert_header(("Authorization", format!("Bearer {token}")))
            .set_json(json!({ "command": "test" }))
            .to_request();
        assert_eq!(actix_test::call_service(&app, unknown_project).await.status(), StatusCode::NOT_FOUND);
        let deploy = actix_test::TestRequest::post()
            .uri("/api/mcp/v1/projects/p1/commands")
            .insert_header(("Authorization", format!("Bearer {token}")))
            .set_json(json!({ "command": "deploy" }))
            .to_request();
        assert_eq!(actix_test::call_service(&app, deploy).await.status(), StatusCode::NOT_IMPLEMENTED);
        let mcp = today(Event::McpCommand);
        assert_eq!(mcp.invalid - mcp_before.invalid, 3);

        // The assistant's tool goes through run_project_command_for_user: its own event.
        assert!(run_project_command_for_user(&state, "user", "client", "p1", "lint").await.is_err());
        assert!(run_project_command_for_user(&state, "user", "client", "p1", "build").await.is_err());
        let ai = today(Event::AiCommand);
        assert_eq!(ai.invalid - ai_before.invalid, 2);
        assert_eq!(today(Event::McpCommand), mcp, "the assistant's commands aren't MCP commands");
    }

    #[actix_web::test]
    async fn with_sign_in_on_a_signed_out_page_shares_nothing() {
        let state = web::Data::new(McpState::default());
        let auth = web::Data::new(crate::auth::AuthState::new(Some(crate::auth::AuthConfig {
            portal: "https://portal.example".into(),
            client_id: "SorobanSecurityPortal".into(),
            public_url: "https://ide.example".into(),
            egress_proxy: None,
            auto_sign_in: false,
        })));
        let app = actix_test::init_service(App::new().app_data(state.clone()).app_data(auth).service(browser_heartbeat)).await;
        let token = "d".repeat(40);
        let key = hex::encode(Sha256::digest(token.as_bytes()));
        // Projects shared while someone was signed in...
        state.store.lock().unwrap().users.insert(key.clone(), UserProjects::default());

        let response = actix_test::call_service(
            &app,
            actix_test::TestRequest::post()
                .uri("/api/mcp/v1/browser/heartbeat")
                .insert_header(("Authorization", format!("Bearer {token}")))
                .set_json(serde_json::json!({ "session_id": "session-1", "workspaces": [] }))
                .to_request(),
        )
        .await;
        assert_eq!(response.status(), 401);
        let body: serde_json::Value = actix_test::read_body_json(response).await;
        assert_eq!(body["code"], "sign_in_required");
        // ...go as soon as the page is signed out.
        assert!(!state.store.lock().unwrap().users.contains_key(&key));
    }

    #[actix_web::test]
    async fn authenticated_relay_updates_project_files() {
        let app = actix_test::init_service(
            App::new()
                .app_data(web::Data::new(McpState::default()))
                .app_data(web::Data::new(crate::auth::AuthState::new(None)))
                .service(browser_heartbeat)
                .service(list_projects)
                .service(upsert_file)
                .service(read_file),
        )
        .await;
        let token = "a".repeat(40);

        let publish = actix_test::TestRequest::post()
            .uri("/api/mcp/v1/browser/heartbeat")
            .insert_header(("Authorization", format!("Bearer {}", token)))
            .set_json(json!({
                "session_id": "session-123",
                "active_workspace_id": "workspace-1",
                "workspaces": [{
                    "id": "workspace-1",
                    "name": "Demo",
                    "files": {
                        "Cargo.toml": "[package]\nname = \"project\"\n",
                        "src/lib.rs": "pub fn old() {}\n"
                    },
                    "lastOpenFile": "src/lib.rs",
                    "updatedAt": 1
                }]
            }))
            .to_request();
        let publish_response = actix_test::call_service(&app, publish).await;
        assert_eq!(publish_response.status(), StatusCode::OK);

        let replace = actix_test::TestRequest::post()
            .uri("/api/mcp/v1/projects/workspace-1/file")
            .insert_header(("Authorization", format!("Bearer {}", token)))
            .set_json(json!({
                "path": "src/lib.rs",
                "content": "pub fn new() {}\n",
                "mode": "replace"
            }))
            .to_request();
        let replace_response = actix_test::call_service(&app, replace).await;
        assert_eq!(replace_response.status(), StatusCode::OK);

        let read = actix_test::TestRequest::get()
            .uri("/api/mcp/v1/projects/workspace-1/file?path=src%2Flib.rs")
            .insert_header(("Authorization", format!("Bearer {}", token)))
            .to_request();
        let read_response: serde_json::Value =
            actix_test::call_and_read_body_json(&app, read).await;
        assert_eq!(read_response["content"], "pub fn new() {}\n");
    }

    #[actix_web::test]
    async fn stale_browser_heartbeat_does_not_overwrite_mcp_mutation() {
        let app = actix_test::init_service(
            App::new()
                .app_data(web::Data::new(McpState::default()))
                .app_data(web::Data::new(crate::auth::AuthState::new(None)))
                .service(browser_heartbeat)
                .service(upsert_file)
                .service(read_file),
        )
        .await;
        let token = "b".repeat(40);

        let publish = actix_test::TestRequest::post()
            .uri("/api/mcp/v1/browser/heartbeat")
            .insert_header(("Authorization", format!("Bearer {}", token)))
            .set_json(json!({
                "session_id": "session-123",
                "active_workspace_id": "workspace-1",
                "lastSeq": 0,
                "workspaces": [{
                    "id": "workspace-1",
                    "name": "Demo",
                    "files": {
                        "Cargo.toml": "[package]\nname = \"project\"\n",
                        "src/lib.rs": "pub fn old() {}\n"
                    },
                    "lastOpenFile": "src/lib.rs",
                    "updatedAt": 100
                }]
            }))
            .to_request();
        let publish_response = actix_test::call_service(&app, publish).await;
        assert_eq!(publish_response.status(), StatusCode::OK);

        let replace = actix_test::TestRequest::post()
            .uri("/api/mcp/v1/projects/workspace-1/file")
            .insert_header(("Authorization", format!("Bearer {}", token)))
            .set_json(json!({
                "path": "src/lib.rs",
                "content": "pub fn new() {}\n",
                "mode": "replace"
            }))
            .to_request();
        let replace_response: serde_json::Value =
            actix_test::call_and_read_body_json(&app, replace).await;
        assert_eq!(replace_response["seq"], 1);

        let stale_publish = actix_test::TestRequest::post()
            .uri("/api/mcp/v1/browser/heartbeat")
            .insert_header(("Authorization", format!("Bearer {}", token)))
            .set_json(json!({
                "session_id": "session-123",
                "active_workspace_id": "workspace-1",
                "lastSeq": 0,
                "workspaces": [{
                    "id": "workspace-1",
                    "name": "Demo",
                    "files": {
                        "Cargo.toml": "[package]\nname = \"project\"\n",
                        "src/lib.rs": "pub fn old() {}\n"
                    },
                    "lastOpenFile": "src/lib.rs",
                    "updatedAt": now_ms() + 10_000
                }]
            }))
            .to_request();
        let stale_publish_response = actix_test::call_service(&app, stale_publish).await;
        assert_eq!(stale_publish_response.status(), StatusCode::OK);

        let read = actix_test::TestRequest::get()
            .uri("/api/mcp/v1/projects/workspace-1/file?path=src%2Flib.rs")
            .insert_header(("Authorization", format!("Bearer {}", token)))
            .to_request();
        let read_response: serde_json::Value =
            actix_test::call_and_read_body_json(&app, read).await;
        assert_eq!(read_response["content"], "pub fn new() {}\n");
    }

    #[actix_web::test]
    async fn acknowledged_browser_heartbeat_can_update_after_mcp_mutation() {
        let app = actix_test::init_service(
            App::new()
                .app_data(web::Data::new(McpState::default()))
                .app_data(web::Data::new(crate::auth::AuthState::new(None)))
                .service(browser_heartbeat)
                .service(upsert_file)
                .service(read_file),
        )
        .await;
        let token = "c".repeat(40);

        let publish = actix_test::TestRequest::post()
            .uri("/api/mcp/v1/browser/heartbeat")
            .insert_header(("Authorization", format!("Bearer {}", token)))
            .set_json(json!({
                "session_id": "session-123",
                "active_workspace_id": "workspace-1",
                "lastSeq": 0,
                "workspaces": [{
                    "id": "workspace-1",
                    "name": "Demo",
                    "files": {
                        "Cargo.toml": "[package]\nname = \"project\"\n",
                        "src/lib.rs": "pub fn old() {}\n"
                    },
                    "lastOpenFile": "src/lib.rs",
                    "updatedAt": 100
                }]
            }))
            .to_request();
        let publish_response = actix_test::call_service(&app, publish).await;
        assert_eq!(publish_response.status(), StatusCode::OK);

        let replace = actix_test::TestRequest::post()
            .uri("/api/mcp/v1/projects/workspace-1/file")
            .insert_header(("Authorization", format!("Bearer {}", token)))
            .set_json(json!({
                "path": "src/lib.rs",
                "content": "pub fn new() {}\n",
                "mode": "replace"
            }))
            .to_request();
        let replace_response: serde_json::Value =
            actix_test::call_and_read_body_json(&app, replace).await;
        let seq = replace_response["seq"].as_u64().unwrap();

        let acknowledged_publish = actix_test::TestRequest::post()
            .uri("/api/mcp/v1/browser/heartbeat")
            .insert_header(("Authorization", format!("Bearer {}", token)))
            .set_json(json!({
                "session_id": "session-123",
                "active_workspace_id": "workspace-1",
                "lastSeq": seq,
                "workspaces": [{
                    "id": "workspace-1",
                    "name": "Demo",
                    "files": {
                        "Cargo.toml": "[package]\nname = \"project\"\n",
                        "src/lib.rs": "pub fn browser_edit() {}\n"
                    },
                    "lastOpenFile": "src/lib.rs",
                    "updatedAt": now_ms() + 10_000
                }]
            }))
            .to_request();
        let acknowledged_publish_response =
            actix_test::call_service(&app, acknowledged_publish).await;
        assert_eq!(acknowledged_publish_response.status(), StatusCode::OK);

        let read = actix_test::TestRequest::get()
            .uri("/api/mcp/v1/projects/workspace-1/file?path=src%2Flib.rs")
            .insert_header(("Authorization", format!("Bearer {}", token)))
            .to_request();
        let read_response: serde_json::Value =
            actix_test::call_and_read_body_json(&app, read).await;
        assert_eq!(read_response["content"], "pub fn browser_edit() {}\n");
    }

    /// Every MCP route, as `token`'s page and agents use them.
    macro_rules! relay {
        () => {
            actix_test::init_service(
                App::new()
                    .app_data(web::Data::new(McpState::default()))
                    .app_data(web::Data::new(crate::auth::AuthState::new(None)))
                    .service(browser_heartbeat)
                    .service(browser_changes)
                    .service(browser_close)
                    .service(list_projects)
                    .service(get_project)
                    .service(upsert_file)
                    .service(read_file),
            )
            .await
        };
    }

    fn call(method: &str, path: &str, body: Option<serde_json::Value>) -> actix_test::TestRequest {
        let request = match method {
            "POST" => actix_test::TestRequest::post(),
            _ => actix_test::TestRequest::get(),
        };
        let request = request
            .uri(&format!("/api/mcp/v1/{path}"))
            .insert_header(("Authorization", format!("Bearer {}", "e".repeat(40))));
        match body {
            Some(body) => request.set_json(body),
            None => request,
        }
    }

    fn share(session: &str, last_seq: u64, lib: &str) -> actix_test::TestRequest {
        call("POST", "browser/heartbeat", Some(json!({
            "session_id": session,
            "lastSeq": last_seq,
            "workspaces": [{ "id": "w", "name": "Demo", "files": { "src/lib.rs": lib, "Cargo.toml": "x" }, "updatedAt": 1 }]
        })))
    }

    fn replace(lib: &str) -> actix_test::TestRequest {
        call("POST", "projects/w/file", Some(json!({ "path": "src/lib.rs", "content": lib, "mode": "replace" })))
    }

    const READ: &str = "projects/w/file?path=src%2Flib.rs";

    #[actix_web::test]
    async fn a_closed_page_takes_no_more_edits_and_the_next_one_gets_the_last_ones() {
        let app = relay!();
        let shared: serde_json::Value = actix_test::read_body_json(share("session-1", 0, "v1").send_request(&app).await).await;
        assert_eq!(shared["accepted"], json!(["w"]));
        assert_eq!(replace("by the agent").send_request(&app).await.status(), StatusCode::OK);

        let close = |session: &str| call("POST", "browser/close", Some(json!({ "session_id": session })));
        assert_eq!(close("session-other").send_request(&app).await.status(), StatusCode::NO_CONTENT);
        assert_eq!(replace("another page closed").send_request(&app).await.status(), StatusCode::OK);
        assert_eq!(close("session-1").send_request(&app).await.status(), StatusCode::NO_CONTENT);
        assert_eq!(replace("nobody is there").send_request(&app).await.status(), StatusCode::NOT_FOUND);
        assert_eq!(call("GET", READ, None).send_request(&app).await.status(), StatusCode::NOT_FOUND);

        // The reopened page still has the old text. It gets the edits the closed one didn't fetch.
        let shared: serde_json::Value = actix_test::read_body_json(share("session-2", 0, "v1").send_request(&app).await).await;
        assert_eq!(shared["accepted"], json!([]));
        let changes: serde_json::Value =
            actix_test::read_body_json(call("GET", "browser/changes?session_id=session-2&since=0", None).send_request(&app).await).await;
        assert_eq!(changes["projects"][0]["files"]["src/lib.rs"], "another page closed");

        // From then on its own text counts.
        let seq = changes["seq"].as_u64().unwrap();
        let shared: serde_json::Value = actix_test::read_body_json(share("session-2", seq, "v2").send_request(&app).await).await;
        assert_eq!(shared["accepted"], json!(["w"]));
        let read: serde_json::Value = actix_test::read_body_json(call("GET", READ, None).send_request(&app).await).await;
        assert_eq!(read["content"], "v2");
    }

    #[actix_web::test]
    async fn a_page_that_fetched_the_edits_leaves_nothing_behind() {
        let app = relay!();
        share("session-1", 0, "v1").send_request(&app).await;
        replace("by the agent").send_request(&app).await;
        call("GET", "browser/changes?session_id=session-1&since=1", None).send_request(&app).await;
        call("POST", "browser/close", Some(json!({ "session_id": "session-1" }))).send_request(&app).await;

        let shared: serde_json::Value = actix_test::read_body_json(share("session-2", 0, "v2").send_request(&app).await).await;
        assert_eq!(shared["accepted"], json!(["w"]));
    }

    #[actix_web::test]
    async fn an_agent_cannot_undo_what_it_has_not_seen() {
        let app = relay!();
        share("session-1", 0, "v1").send_request(&app).await;
        call("GET", READ, None).send_request(&app).await;
        // The user goes on typing.
        share("session-1", 0, "v1, and more").send_request(&app).await;

        let response = replace("v1 by the agent").send_request(&app).await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let body: serde_json::Value = actix_test::read_body_json(response).await;
        assert_eq!(body["error"], CHANGED_IN_BROWSER);

        // Reading the file again, or the whole project, is enough; so is the agent's own last edit.
        for path in [READ, "projects/w"] {
            call("GET", path, None).send_request(&app).await;
            assert_eq!(replace("v2").send_request(&app).await.status(), StatusCode::OK);
            assert_eq!(replace("v3").send_request(&app).await.status(), StatusCode::OK);
        }
    }

    /// The page fetches the agents' changes after `since` and, like the real one, at once shares what
    /// it made of them: `lib`, and what of the agents' it left out.
    macro_rules! page_merges {
        ($app:expr, $since:expr, $lib:expr, $not_applied:expr) => {{
            let uri = format!("browser/changes?session_id=session-1&since={}", $since);
            let changes: serde_json::Value = actix_test::read_body_json(call("GET", &uri, None).send_request($app).await).await;
            let heartbeat = json!({
                "session_id": "session-1",
                "lastSeq": changes["seq"],
                "workspaces": [{ "id": "w", "name": "Demo", "files": { "src/lib.rs": $lib, "Cargo.toml": "x" }, "notApplied": $not_applied }]
            });
            assert_eq!(call("POST", "browser/heartbeat", Some(heartbeat)).send_request($app).await.status(), StatusCode::OK);
        }};
    }

    #[actix_web::test]
    async fn an_agent_is_told_which_lines_were_not_applied() {
        let app = relay!();
        share("session-1", 0, "a\nb").send_request(&app).await;
        call("GET", "browser/changes?session_id=session-1&since=0", None).send_request(&app).await;

        let lost = json!([
            { "path": "src/lib.rs", "line": 1, "yours": ["agent"], "kept": ["user"] },
            { "path": "Cargo.toml" }
        ]);
        let asked = Instant::now();
        let (response, _) = tokio::join!(replace("agent\nb2").send_request(&app), async {
            tokio::time::sleep(Duration::from_millis(400)).await;
            page_merges!(&app, 0, "user\nb2", lost);
        });
        assert!(asked.elapsed() >= Duration::from_millis(400), "the answer waits for the page");
        assert_eq!(response.status(), StatusCode::OK);
        let edit: serde_json::Value = actix_test::read_body_json(response).await;
        assert_eq!(edit["ok"], false);
        assert_eq!(edit["notApplied"], json!([lost[0]]), "only what this edit lost");
        assert!(edit["message"].as_str().unwrap().contains("yours were not applied"), "{edit}");
        // And the agent can see what is there now.
        let read: serde_json::Value = actix_test::read_body_json(call("GET", READ, None).send_request(&app).await).await;
        assert_eq!(read["content"], "user\nb2");

        // An edit that went in whole.
        let (response, _) = tokio::join!(replace("user\nb3").send_request(&app), async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            page_merges!(&app, 1, "user\nb3", json!([]));
        });
        let edit: serde_json::Value = actix_test::read_body_json(response).await;
        assert_eq!(edit, json!({ "ok": true, "revision": 2, "seq": 2 }));
    }

    #[actix_web::test]
    async fn edits_merged_at_once_are_all_told_what_was_lost() {
        let app = relay!();
        share("session-1", 0, "a\nb").send_request(&app).await;
        call("GET", "browser/changes?session_id=session-1&since=0", None).send_request(&app).await;

        let lost = json!([{ "path": "src/lib.rs", "line": 2, "yours": ["b2"], "kept": ["user"] }]);
        let cargo = call("POST", "projects/w/file", Some(json!({ "path": "Cargo.toml", "content": "y", "mode": "replace" })));
        let (first, second, other, _) = tokio::join!(
            replace("a1\nb").send_request(&app),
            async {
                tokio::time::sleep(Duration::from_millis(50)).await;
                replace("a1\nb2").send_request(&app).await
            },
            cargo.send_request(&app),
            async {
                tokio::time::sleep(Duration::from_millis(300)).await;
                page_merges!(&app, 0, "a1\nuser", lost);
            }
        );
        for response in [first, second] {
            let edit: serde_json::Value = actix_test::read_body_json(response).await;
            assert_eq!((&edit["ok"], &edit["notApplied"]), (&json!(false), &lost), "{edit}");
        }
        let edit: serde_json::Value = actix_test::read_body_json(other).await;
        assert_eq!(edit["ok"], true, "another file: {edit}");

        // The next edit of the file isn't told about it again.
        call("GET", READ, None).send_request(&app).await;
        let (response, _) = tokio::join!(replace("a3\nuser").send_request(&app), async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            page_merges!(&app, 3, "a3\nuser", json!([]));
        });
        let edit: serde_json::Value = actix_test::read_body_json(response).await;
        assert_eq!(edit, json!({ "ok": true, "revision": 4, "seq": 4 }));
    }

    #[actix_web::test]
    async fn a_page_cannot_fill_the_memory_with_what_was_lost() {
        let app = relay!();
        share("session-1", 0, "a").send_request(&app).await;
        call("GET", "browser/changes?session_id=session-1&since=0", None).send_request(&app).await;
        let entry = json!({ "path": "src/lib.rs", "line": 1, "yours": vec!["é".repeat(310); 22], "kept": [] });
        let mut lost = vec![entry; 110];
        lost.push(json!({ "path": "src/not-there.rs" }));
        let (response, _) = tokio::join!(replace("b").send_request(&app), async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            page_merges!(&app, 0, "user", json!(lost));
        });
        let edit: serde_json::Value = actix_test::read_body_json(response).await;
        let told = edit["notApplied"].as_array().unwrap();
        assert_eq!(told.len(), MAX_NOT_APPLIED);
        assert_eq!(told[0]["yours"], json!(vec!["é".repeat(MAX_NOT_APPLIED_CHARS); MAX_NOT_APPLIED_LINES]));
    }

    #[actix_web::test]
    async fn an_edit_the_page_has_not_taken_says_so() {
        let app = relay!();
        share("session-1", 0, "v1").send_request(&app).await;
        // A page that doesn't ask for changes (one in the background) isn't waited for.
        let asked = Instant::now();
        let edit: serde_json::Value = actix_test::read_body_json(replace("v2").send_request(&app).await).await;
        assert!(asked.elapsed() < Duration::from_secs(1));
        assert_eq!(edit, json!({ "ok": true, "revision": 1, "seq": 1, "message": NOT_CONFIRMED }));

        // Its merge comes later. The next edit isn't told about it: that one lost nothing.
        page_merges!(&app, 0, "user", json!([{ "path": "src/lib.rs", "line": 1, "yours": ["v2"], "kept": ["user"] }]));
        call("GET", READ, None).send_request(&app).await;
        let (response, _) = tokio::join!(replace("v3").send_request(&app), async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            page_merges!(&app, 1, "v3", json!([]));
        });
        let edit: serde_json::Value = actix_test::read_body_json(response).await;
        assert_eq!(edit, json!({ "ok": true, "revision": 2, "seq": 2 }));

        // A page that goes away isn't waited for either.
        let (response, _) = tokio::join!(replace("v4").send_request(&app), async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            call("POST", "browser/close", Some(json!({ "session_id": "session-1" }))).send_request(&app).await;
        });
        let edit: serde_json::Value = actix_test::read_body_json(response).await;
        assert_eq!(edit["message"], NOT_CONFIRMED);
    }

    #[test]
    fn what_was_not_applied_in_words() {
        let lines = NotApplied { path: "src/lib.rs".into(), line: Some(1), yours: vec!["a".into()], kept: vec![] };
        let file = NotApplied { path: "src/a.rs".into(), line: None, yours: vec![], kept: vec![] };
        assert_eq!(describe_not_applied(&[file.clone()]), "src/a.rs is still there, because the user was changing it.");
        let both = describe_not_applied(&[lines, file]);
        assert!(both.starts_with("The user was changing the lines") && both.ends_with("src/a.rs is still there, because the user was changing it."), "{both}");
    }

    /// Each user has one job running at a time, so the second of two waits for the first.
    #[actix_web::test]
    async fn a_command_says_how_long_it_waited_for_the_job_before_it() {
        let app = actix_test::init_service(
            App::new()
                .app_data(web::Data::new(McpState::default()))
                .app_data(web::Data::new(crate::auth::AuthState::new(None)))
                .service(browser_heartbeat)
                .service(run_command),
        )
        .await;
        let heartbeat = json!({
            "session_id": "session-1",
            // No Cargo.toml, so the job ends before it needs a container.
            "workspaces": [{ "id": "w", "name": "Demo", "files": { "src/lib.rs": "fn a() {}" } }]
        });
        assert_eq!(call("POST", "browser/heartbeat", Some(heartbeat)).send_request(&app).await.status(), StatusCode::OK);

        let command = || call("POST", "projects/w/commands", Some(json!({ "command": "build" }))).peer_addr("192.0.2.77:1".parse().unwrap());
        let client = crate::client_address::client_key(&command().to_http_request());
        let first = BUILD_QUEUE.enqueue(&client).unwrap().turn().await.unwrap();
        let (response, _) = tokio::join!(command().send_request(&app), async {
            tokio::time::sleep(Duration::from_millis(1200)).await;
            drop(first);
        });
        let result: serde_json::Value = actix_test::read_body_json(response).await;
        assert!(result["queue_seconds"].as_u64().unwrap() >= 1, "{result}");
        assert_eq!(result["run_seconds"], 0, "{result}");

        // With nothing before it, it doesn't wait.
        let result: serde_json::Value = actix_test::read_body_json(command().send_request(&app).await).await;
        assert_eq!(result["queue_seconds"], 0, "{result}");
    }

    #[actix_web::test]
    async fn after_a_restart_the_numbering_goes_on_where_the_page_is() {
        let app = relay!();
        share("session-1", 7, "v1").send_request(&app).await;
        let edit: serde_json::Value = actix_test::read_body_json(replace("by the agent").send_request(&app).await).await;
        assert_eq!(edit["seq"], 8);
        let changes: serde_json::Value =
            actix_test::read_body_json(call("GET", "browser/changes?session_id=session-1&since=7", None).send_request(&app).await).await;
        assert_eq!(changes["projects"][0]["files"]["src/lib.rs"], "by the agent");
    }

    #[actix_web::test]
    async fn an_agent_sees_which_workspace_is_open() {
        let app = relay!();
        for (open, expected) in [("w", true), ("another", false)] {
            let heartbeat = json!({
                "session_id": "session-1",
                "active_workspace_id": open,
                "lastSeq": 0,
                "workspaces": [{ "id": "w", "name": "Demo", "files": { "src/lib.rs": "a", "Cargo.toml": "x" } }]
            });
            assert_eq!(call("POST", "browser/heartbeat", Some(heartbeat)).send_request(&app).await.status(), StatusCode::OK);
            let projects: serde_json::Value = actix_test::read_body_json(call("GET", "projects", None).send_request(&app).await).await;
            assert_eq!(projects[0]["active"], expected);
        }
    }

    #[actix_web::test]
    async fn a_key_that_no_page_uses_gets_a_hint() {
        let app = relay!();
        let response = call("GET", "projects", None).send_request(&app).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let body: serde_json::Value = actix_test::read_body_json(response).await;
        assert_eq!(body["error"], NOT_CONNECTED);
    }

    #[test]
    fn terminal_output_becomes_plain_text() {
        assert_eq!(plain_text("\x1b[0m\x1b[1m\x1b[33mwarning\x1b[0m: unused\r\nnext\n"), "warning: unused\nnext\n");
        assert_eq!(plain_text("Building 1/3\rBuilding 2/3\rBuilding 3/3\ndone"), "Building 3/3\ndone");
        assert_eq!(plain_text("\x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\ [1m] 5% é\n"), "link [1m] 5% é\n");
    }
}
