use std::{
    collections::{HashMap, HashSet},
    path::{Component, Path},
    sync::Mutex,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use actix_web::{
    delete, get, post,
    web::{self, Data},
    HttpRequest, HttpResponse, Responder,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    docker::{run_contract_job, Job, JobOutput, Project},
    models::extract_main_source,
    queue::BUILD_QUEUE,
    stats::{Event, Outcome, Pending},
};

const SESSION_TTL: Duration = Duration::from_secs(90);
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
    session_id: String,
    last_seen: Instant,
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
}

#[derive(Serialize)]
struct BrowserHeartbeatResponse {
    ok: bool,
    projects: Vec<ProjectSummary>,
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
    pub ok: bool,
    pub revision: u64,
    pub seq: u64,
}

#[derive(Serialize)]
pub struct CommandResponse {
    pub ok: bool,
    pub command: String,
    pub output: String,
    pub revision: u64,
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
        user.projects
            .retain(|_, project| project.last_seen.elapsed() <= SESSION_TTL);
    }
    store.users.retain(|_, user| !user.projects.is_empty());
}

fn project_summary(project: &ProjectRecord, active_workspace_id: Option<&str>) -> ProjectSummary {
    ProjectSummary {
        id: project.id.clone(),
        name: project.name.clone(),
        files: project.files.len(),
        revision: project.revision,
        updated_at: project.updated_at,
        last_open_file: project.last_open_file.clone(),
        active: active_workspace_id == Some(project.id.as_str()),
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
            "Project is not connected",
        )
    })?;
    {
        let project = user.projects.get_mut(project_id).ok_or_else(|| {
            error_response(
                actix_web::http::StatusCode::NOT_FOUND,
                "Project is not connected",
            )
        })?;
        change(project)?;
    }
    user.next_seq = user.next_seq.saturating_add(1);
    let project = user.projects.get_mut(project_id).ok_or_else(|| {
        error_response(
            actix_web::http::StatusCode::NOT_FOUND,
            "Project is not connected",
        )
    })?;
    touch_project(project, user.next_seq);
    Ok(MutationResponse {
        ok: true,
        revision: project.revision,
        seq: project.change_seq,
    })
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
                .map(|project| project_summary(project, None))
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
        .ok_or_else(|| "Project is not connected".to_string())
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
    let snapshot = project_snapshot_for_user(state, user_key, project_id)?;
    snapshot
        .files
        .get(&file_path)
        .map(|content| FileContent {
            path: file_path,
            content: content.clone(),
            revision: snapshot.revision,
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
        .ok_or_else(|| "Project is not connected".to_string())?;
    {
        let project = user
            .projects
            .get_mut(project_id)
            .ok_or_else(|| "Project is not connected".to_string())?;
        if mode == "create" && project.files.contains_key(&file_path) {
            return Err("File already exists".to_string());
        }
        if mode == "replace" && !project.files.contains_key(&file_path) {
            return Err("File not found".to_string());
        }
        let mut next_files = project.files.clone();
        next_files.insert(file_path.clone(), content.to_string());
        validate_files(&next_files)?;
        project.files = next_files;
        project.last_open_file = Some(file_path);
    }
    user.next_seq = user.next_seq.saturating_add(1);
    let project = user
        .projects
        .get_mut(project_id)
        .ok_or_else(|| "Project is not connected".to_string())?;
    touch_project(project, user.next_seq);
    Ok(MutationResponse {
        ok: true,
        revision: project.revision,
        seq: project.change_seq,
    })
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
        .ok_or_else(|| "Project is not connected".to_string())?;
    {
        let project = user
            .projects
            .get_mut(project_id)
            .ok_or_else(|| "Project is not connected".to_string())?;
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
        .ok_or_else(|| "Project is not connected".to_string())?;
    touch_project(project, user.next_seq);
    Ok(MutationResponse {
        ok: true,
        revision: project.revision,
        seq: project.change_seq,
    })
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
        .ok_or_else(|| "Project is not connected".to_string())?;
    {
        let project = user
            .projects
            .get_mut(project_id)
            .ok_or_else(|| "Project is not connected".to_string())?;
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
        .ok_or_else(|| "Project is not connected".to_string())?;
    touch_project(project, user.next_seq);
    Ok(MutationResponse {
        ok: true,
        revision: project.revision,
        seq: project.change_seq,
    })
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
            return Err("Project is not connected".to_string());
        };
        (project.files.clone(), project.revision)
    };

    let Some(code) = extract_main_source(&files) else {
        pending.finish(Outcome::Invalid);
        return Err("No src/lib.rs or lib.rs file found".to_string());
    };

    // Jobs count against the connection address, like jobs started from the page.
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

    match run_mcp_job(job, &code, files, pending).await {
        Ok(output) => {
            let output = describe_job_output(&output);
            Ok(CommandResponse {
                ok: true,
                command: command_name,
                output,
                revision,
            })
        }
        Err(error) => Ok(CommandResponse {
            ok: false,
            command: command_name,
            output: error,
            revision,
        }),
    }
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
    let mut summaries = Vec::new();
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
                session_id: session_id.clone(),
                last_seen: Instant::now(),
            });

        let incoming_updated_at = workspace.updated_at.unwrap_or_else(now_ms);
        let browser_has_seen_project_changes =
            body.last_seq.unwrap_or(0) >= project.change_seq || project.change_seq == 0;
        if project.session_id != session_id
            || (browser_has_seen_project_changes && incoming_updated_at >= project.updated_at)
        {
            project.name = workspace.name.clone();
            project.files = workspace.files.clone();
            project.last_open_file = workspace.last_open_file.clone();
            project.updated_at = incoming_updated_at;
        }
        project.session_id = session_id.clone();
        project.last_seen = Instant::now();
        summaries.push(project_summary(
            project,
            body.active_workspace_id.as_deref(),
        ));
    }

    HttpResponse::Ok().json(BrowserHeartbeatResponse {
        ok: true,
        projects: summaries,
    })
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
            if project.session_id == query.session_id && project.change_seq > since {
                project.last_seen = Instant::now();
                seq = seq.max(project.change_seq);
                projects.push(project_snapshot(project));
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
                .map(|project| project_summary(project, None))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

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
        .get(&user_key)
        .and_then(|user| user.projects.get(&project_id))
    {
        Some(project) => HttpResponse::Ok().json(project_snapshot(project)),
        None => error_response(
            actix_web::http::StatusCode::NOT_FOUND,
            "Project is not connected",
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
            "Project is not connected",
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
        .get(&user_key)
        .and_then(|user| user.projects.get(&project_id))
    else {
        return error_response(
            actix_web::http::StatusCode::NOT_FOUND,
            "Project is not connected",
        );
    };

    match project.files.get(&file_path) {
        Some(content) => HttpResponse::Ok().json(FileContent {
            path: file_path,
            content: content.clone(),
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
        if mode == "create" && project.files.contains_key(&file_path) {
            return Err(error_response(
                actix_web::http::StatusCode::CONFLICT,
                "File already exists",
            ));
        }
        if mode == "replace" && !project.files.contains_key(&file_path) {
            return Err(error_response(
                actix_web::http::StatusCode::NOT_FOUND,
                "File not found",
            ));
        }
        let mut next_files = project.files.clone();
        next_files.insert(file_path.clone(), body.content.clone());
        validate_files(&next_files)
            .map_err(|error| error_response(actix_web::http::StatusCode::BAD_REQUEST, error))?;
        project.files = next_files;
        project.last_open_file = Some(file_path.clone());
        Ok(())
    }) {
        Ok(response) => HttpResponse::Ok().json(response),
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
        Ok(response) => HttpResponse::Ok().json(response),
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
        Ok(response) => HttpResponse::Ok().json(response),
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
                "Project is not connected",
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

    match run_mcp_job(job, &code, files, pending).await {
        Ok(output) => {
            let output = describe_job_output(&output);
            HttpResponse::Ok().json(CommandResponse {
                ok: true,
                command: command_name,
                output,
                revision,
            })
        }
        Err(error) => HttpResponse::Ok().json(CommandResponse {
            ok: false,
            command: command_name,
            output: error,
            revision,
        }),
    }
}

/// Runs a command's job and counts it in `pending`: invalid when the sandbox won't take the
/// project, else ok or failed. An MCP client that disconnects doesn't stop the handler (actix
/// keeps running it), so its command still runs to the end and counts as ok or failed;
/// `pending` only counts as abandoned if its future is dropped unfinished, as when the AI
/// assistant's page closes while one of its tools runs.
async fn run_mcp_job(
    job: Job,
    code: &str,
    files: HashMap<String, String>,
    pending: Pending,
) -> Result<JobOutput, String> {
    let project = match Project::prepare(code, Some(files)) {
        Ok(project) => project,
        Err(error) => {
            pending.finish(Outcome::Invalid);
            return Err(error);
        }
    };
    let result = run_contract_job(job, &project, None).await;
    pending.finish(if result.is_ok() { Outcome::Ok } else { Outcome::Failed });
    result
}

fn describe_job_output(output: &JobOutput) -> String {
    let mut text = String::from_utf8_lossy(&output.output).to_string();
    if let Some(wasm) = &output.wasm {
        text.push_str(&format!("\nBuild artifact: {} bytes of WASM\n", wasm.len()));
    }
    text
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
    use actix_web::{http::StatusCode, test as actix_test, web, App};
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
}
