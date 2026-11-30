use std::{env, fs, future::Future, net::SocketAddr, sync::Arc, time::Duration};

use actix_web::{
    post,
    web::{self, Data},
    HttpRequest, HttpResponse, Responder,
};
use bytes::Bytes;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_stream::wrappers::UnboundedReceiverStream;

use crate::ai_limits::{month_key, now_unix, AiLimitConfig, AiLimits, AiPermit, Refusal};
use crate::routes::mcp::{
    bearer_hash, delete_project_file_for_user, list_project_files_for_user,
    move_project_file_for_user, project_snapshot_for_user, project_summaries_for_user,
    read_project_file_for_user, run_project_command_for_user, upsert_project_file_for_user,
    McpState,
};

const OPENROUTER_MODEL: &str = "deepseek/deepseek-v4-flash";
const OPENROUTER_HOST: &str = "openrouter.ai";
/// OpenRouter's API. `OPENROUTER_API_BASE` replaces it (a stand-in for tests, or a gateway).
const OPENROUTER_API_BASE: &str = "https://openrouter.ai/api/v1";
/// The most one model call may write, which also bounds what one call can cost.
const MAX_COMPLETION_TOKENS: u32 = 8192;
const MODEL_CALL_TIMEOUT: Duration = Duration::from_secs(120);
const KEY_READ_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_MODEL_TURNS: usize = 6;
const MAX_TOOL_CALLS: usize = 12;
const MAX_USER_MESSAGE_BYTES: usize = 12 * 1024;
const KEEPALIVE: Duration = Duration::from_secs(5);
/// What of the project the system prompt (sent with every model call) may hold.
const MAX_PROMPT_NAME_CHARS: usize = 100;
const MAX_PROMPT_PATH_CHARS: usize = 200;
const MAX_PROMPT_FILES: usize = 100;
/// How much of one tool result goes into the next model call, and how much of all of them in
/// one request: every byte is input the next call pays for.
const MAX_TOOL_RESULT_BYTES: usize = 32 * 1024;
const MAX_TOOL_RESULTS_BYTES: usize = 128 * 1024;
const CONTEXT_PATH: &str = "ai-context.md";

const NOT_SET_UP: &str = "The AI assistant isn't set up on this server.";
const SERVICE_FAILED: &str = "The AI service didn't answer. Try again in a minute.";

pub struct AiState {
    limits: Arc<AiLimits>,
    /// One read of the monthly spend from OpenRouter at a time.
    spend_read: tokio::sync::Mutex<()>,
}

impl AiState {
    /// The limits from the environment (see `ai_limits.rs`). Fails on a value that doesn't parse.
    pub fn from_env() -> Result<Self, String> {
        Ok(Self::new(AiLimitConfig::from_env()?))
    }

    pub fn new(config: AiLimitConfig) -> Self {
        Self { limits: AiLimits::new(config), spend_read: tokio::sync::Mutex::new(()) }
    }
}

#[derive(Deserialize)]
pub struct AssistantRequest {
    pub session_id: String,
    pub active_workspace_id: String,
    pub message: String,
}

#[derive(Serialize, Deserialize, Clone)]
struct ChatMessage {
    role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_calls: Option<Vec<ToolCall>>,
}

#[derive(Serialize, Deserialize, Clone)]
struct ToolCall {
    id: String,
    #[serde(rename = "type")]
    tool_type: String,
    function: ToolCallFunction,
}

#[derive(Serialize, Deserialize, Clone)]
struct ToolCallFunction {
    name: String,
    arguments: String,
}

#[derive(Deserialize)]
struct OpenRouterResponse {
    choices: Vec<OpenRouterChoice>,
    #[serde(default)]
    usage: Option<OpenRouterUsage>,
}

/// OpenRouter puts what the call cost (in USD credits) in every answer.
#[derive(Deserialize)]
struct OpenRouterUsage {
    #[serde(default)]
    cost: Option<f64>,
}

/// `GET /api/v1/key`: the key's own usage. Only the current UTC month's matters here.
#[derive(Deserialize)]
struct OpenRouterKeyInfo {
    data: OpenRouterKeyData,
}

#[derive(Deserialize)]
struct OpenRouterKeyData {
    usage_monthly: f64,
}

/// Why a model call failed: the budget on OpenRouter's side (a key limit or no credits left,
/// HTTP 402), or anything else. The details go to the log, never to the user. `billed` is set
/// when the call may have been charged: it was sent and how it ended is unknown (a timeout, or
/// an answer that couldn't be read or parsed).
enum CallError {
    OutOfCredit,
    Failed { error: String, billed: bool },
}

#[derive(Deserialize)]
struct OpenRouterChoice {
    message: OpenRouterMessage,
}

#[derive(Deserialize)]
struct OpenRouterMessage {
    content: Option<String>,
    tool_calls: Option<Vec<ToolCall>>,
}

#[post("/api/ai/assistant")]
pub async fn assistant(
    req: HttpRequest,
    mcp_state: Data<McpState>,
    ai_state: Data<AiState>,
    body: web::Json<AssistantRequest>,
) -> impl Responder {
    let user_key = match bearer_hash(&req) {
        Ok(key) => key,
        Err(response) => return response,
    };
    let message = body.message.trim().to_string();
    if message.is_empty() {
        return HttpResponse::BadRequest().json(json!({ "error": "Message is required" }));
    }
    if message.len() > MAX_USER_MESSAGE_BYTES {
        return HttpResponse::BadRequest().json(json!({ "error": "Message is too large" }));
    }
    if body.session_id.trim().len() < 8 {
        return HttpResponse::BadRequest().json(json!({ "error": "session_id is required" }));
    }
    if body.active_workspace_id.trim().is_empty() {
        return HttpResponse::BadRequest()
            .json(json!({ "error": "active_workspace_id is required" }));
    }

    let api_key = match env::var("OPENROUTER_API_KEY") {
        Ok(key) if !key.trim().is_empty() => key,
        _ => {
            return HttpResponse::ServiceUnavailable()
                .json(json!({ "error": NOT_SET_UP, "code": "ai_not_set_up" }))
        }
    };

    let active_workspace_id = body.active_workspace_id.trim().to_string();
    if let Err(error) = project_snapshot_for_user(&mcp_state, &user_key, &active_workspace_id) {
        return HttpResponse::NotFound().json(json!({ "error": error }));
    }

    let client = match openrouter_client().await {
        Ok(client) => client,
        Err(error) => {
            tracing::warn!("AI assistant: {error}");
            return HttpResponse::ServiceUnavailable()
                .json(json!({ "error": SERVICE_FAILED, "code": "ai_service_failed" }));
        }
    };
    refresh_monthly_spend(&ai_state, &client, &api_key).await;

    // Until sign-in exists, a client is its connection address: bearer tokens are chosen by
    // the client, so they can't carry a limit.
    let queue_client = client_identity(&req);
    let permit = match ai_state.limits.admit(&queue_client, now_unix()) {
        Ok(permit) => permit,
        Err(refusal) => return refusal_response(&refusal),
    };

    let (tx, rx) = mpsc::unbounded_channel::<Bytes>();
    let api_origin = public_origin(&req);
    let limits = Arc::clone(&ai_state.limits);
    tokio::spawn(async move {
        run_assistant_task(
            tx,
            mcp_state,
            limits,
            permit,
            client,
            user_key,
            queue_client,
            active_workspace_id,
            message,
            api_key,
            api_origin,
        )
        .await;
    });

    let stream = UnboundedReceiverStream::new(rx).map(Ok::<Bytes, actix_web::Error>);
    HttpResponse::Ok()
        .content_type("application/x-ndjson; charset=utf-8")
        .streaming(stream)
}

#[allow(clippy::too_many_arguments)]
async fn run_assistant_task(
    tx: mpsc::UnboundedSender<Bytes>,
    mcp_state: Data<McpState>,
    limits: Arc<AiLimits>,
    // Held until the request ends: while it exists, this client counts as running.
    _permit: AiPermit,
    client: reqwest::Client,
    user_key: String,
    queue_client: String,
    active_workspace_id: String,
    user_message: String,
    api_key: String,
    api_origin: String,
) {
    send_event(
        &tx,
        "status",
        json!({ "message": "Preparing workspace context" }),
    );
    let project = match project_snapshot_for_user(&mcp_state, &user_key, &active_workspace_id) {
        Ok(project) => project,
        Err(error) => {
            send_event(&tx, "error", json!({ "message": error }));
            return;
        }
    };
    let system_prompt = build_system_prompt(&project.name, &project.id, project.files.keys());
    let mut messages = vec![
        ChatMessage {
            role: "system".to_string(),
            content: Some(system_prompt),
            tool_call_id: None,
            tool_calls: None,
        },
        ChatMessage {
            role: "user".to_string(),
            content: Some(user_message),
            tool_call_id: None,
            tool_calls: None,
        },
    ];
    let mut tool_calls_used = 0usize;
    let mut tool_bytes_left = MAX_TOOL_RESULTS_BYTES;

    for _turn in 0..MAX_MODEL_TURNS {
        // Nobody is reading any more (the page was closed): stop, which frees the client's
        // running slot, rather than spend on an answer no one sees.
        if tx.is_closed() {
            return;
        }
        // The budget is checked before every model call, so a long request stops as soon as
        // it is reached.
        if let Err(refusal) = limits.may_call(now_unix()) {
            send_event(&tx, "error", json!({ "message": refusal.message(), "code": refusal.code() }));
            return;
        }
        send_event(
            &tx,
            "status",
            json!({ "message": "Thinking with OpenRouter" }),
        );
        let call = call_openrouter(&client, &api_key, &api_origin, &messages);
        let Some(result) = unless_gone(&tx, call).await else {
            // The call was sent and is abandoned: it may still be charged.
            limits.record_cost(None, now_unix());
            return;
        };
        let response = match result {
            Ok(response) => response,
            Err(CallError::OutOfCredit) => {
                tracing::warn!("AI assistant: OpenRouter refused a call for lack of credit (HTTP 402)");
                let refusal = Refusal::BudgetReached { retry_after: 0 };
                send_event(&tx, "error", json!({ "message": refusal.message(), "code": refusal.code() }));
                return;
            }
            Err(CallError::Failed { error, billed }) => {
                if billed {
                    let charged = limits.record_cost(None, now_unix());
                    tracing::warn!("AI assistant: {error}; counted the call as ${charged}");
                } else {
                    tracing::warn!("AI assistant: {error}");
                }
                send_event(&tx, "error", json!({ "message": SERVICE_FAILED, "code": "ai_service_failed" }));
                return;
            }
        };
        let cost = response.usage.as_ref().and_then(|usage| usage.cost);
        let charged = limits.record_cost(cost, now_unix());
        if cost.is_none() {
            tracing::warn!("AI assistant: a model call came back without a cost; counted it as ${charged}");
        }
        let Some(choice) = response.choices.into_iter().next() else {
            tracing::warn!("AI assistant: OpenRouter returned no choices");
            send_event(&tx, "error", json!({ "message": SERVICE_FAILED, "code": "ai_service_failed" }));
            return;
        };
        let content = choice.message.content.unwrap_or_default();
        let tool_calls = choice.message.tool_calls.unwrap_or_default();
        messages.push(ChatMessage {
            role: "assistant".to_string(),
            content: if content.is_empty() {
                None
            } else {
                Some(content.clone())
            },
            tool_call_id: None,
            tool_calls: if tool_calls.is_empty() {
                None
            } else {
                Some(tool_calls.clone())
            },
        });

        if tool_calls.is_empty() {
            send_event(&tx, "assistant_message", json!({ "message": content }));
            send_event(&tx, "complete", json!({ "message": "Done" }));
            return;
        }

        for tool_call in tool_calls {
            if tx.is_closed() {
                return;
            }
            tool_calls_used = tool_calls_used.saturating_add(1);
            if tool_calls_used > MAX_TOOL_CALLS {
                send_event(
                    &tx,
                    "error",
                    json!({ "message": "Tool call limit exceeded" }),
                );
                return;
            }
            let tool_name = tool_call.function.name.clone();
            send_event(&tx, "tool_start", json!({ "name": tool_name }));
            let tool = execute_tool_call(
                &mcp_state,
                &user_key,
                &queue_client,
                &active_workspace_id,
                &tool_call.function.name,
                &tool_call.function.arguments,
            );
            // Dropping a tool that is building stops its sandbox, as when a build page closes.
            let Some(tool_result) = unless_gone(&tx, tool).await else {
                return;
            };
            let content = match tool_result {
                Ok(value) => {
                    send_event(&tx, "tool_result", json!({ "name": tool_name, "ok": true }));
                    serde_json::to_string(&value).unwrap_or_else(|_| {
                        "{\"ok\":false,\"error\":\"serialization failed\"}".to_string()
                    })
                }
                Err(error) => {
                    send_event(
                        &tx,
                        "tool_result",
                        json!({ "name": tool_name, "ok": false, "message": error }),
                    );
                    json!({ "ok": false, "error": error }).to_string()
                }
            };
            let content = limit_tool_result(content, &mut tool_bytes_left);
            messages.push(ChatMessage {
                role: "tool".to_string(),
                content: Some(content),
                tool_call_id: Some(tool_call.id),
                tool_calls: None,
            });
        }
    }

    send_event(
        &tx,
        "error",
        json!({ "message": "Assistant reached the model turn limit before finishing" }),
    );
}

async fn call_openrouter(
    client: &reqwest::Client,
    api_key: &str,
    api_origin: &str,
    messages: &[ChatMessage],
) -> Result<OpenRouterResponse, CallError> {
    let body = json!({
        "model": OPENROUTER_MODEL,
        "messages": messages,
        "tools": tool_definitions(),
        "tool_choice": "auto",
        "temperature": 0.2,
        "max_tokens": MAX_COMPLETION_TOKENS
    });
    let response = client
        .post(format!("{}/chat/completions", api_base()))
        .timeout(MODEL_CALL_TIMEOUT)
        .header("Authorization", format!("Bearer {}", api_key))
        .header("Content-Type", "application/json")
        .header("HTTP-Referer", api_origin)
        .header("X-Title", "SoroPG AI Assistant")
        .body(body.to_string())
        .send()
        .await
        .map_err(|error| CallError::Failed {
            // Only a connection that never opened is sure not to have reached OpenRouter.
            billed: !error.is_connect(),
            error: format!("OpenRouter request failed: {}", error),
        })?;
    let status = response.status();
    let text = response
        .text()
        .await
        .map_err(|error| CallError::Failed {
            billed: true,
            error: format!("OpenRouter response read failed: {}", error),
        })?;
    if status == reqwest::StatusCode::PAYMENT_REQUIRED {
        return Err(CallError::OutOfCredit);
    }
    if !status.is_success() {
        return Err(CallError::Failed {
            billed: false,
            error: format!("OpenRouter returned {}: {}", status, excerpt(&text)),
        });
    }
    serde_json::from_str(&text)
        .map_err(|error| CallError::Failed {
            billed: true,
            error: format!("OpenRouter response parse failed: {}", error),
        })
}

fn api_base() -> String {
    env::var("OPENROUTER_API_BASE")
        .ok()
        .map(|base| base.trim().trim_end_matches('/').to_string())
        .filter(|base| !base.is_empty())
        .unwrap_or_else(|| OPENROUTER_API_BASE.to_string())
}

/// The HTTP client for OpenRouter. With `AI_EGRESS_PROXY` set (the egress proxy's Service
/// name), connections to openrouter.ai go to that proxy, which passes them through by their
/// TLS server name; the certificate is still checked against openrouter.ai.
async fn openrouter_client() -> Result<reqwest::Client, String> {
    let builder = reqwest::Client::builder().connect_timeout(Duration::from_secs(10));
    let builder = match env::var("AI_EGRESS_PROXY").ok().filter(|v| !v.trim().is_empty()) {
        None => builder,
        Some(proxy) => {
            let proxy = proxy.trim().to_string();
            let address: SocketAddr = tokio::net::lookup_host((proxy.as_str(), 443))
                .await
                .map_err(|error| format!("can't resolve the egress proxy {proxy}: {error}"))?
                .next()
                .ok_or_else(|| format!("the egress proxy {proxy} has no address"))?;
            builder.resolve(OPENROUTER_HOST, address)
        }
    };
    builder.build().map_err(|error| format!("can't build the OpenRouter client: {error}"))
}

/// Reads the key's spend for this UTC month from OpenRouter when it is due (see
/// `ai_limits.rs`). A failed read leaves the last known figure, or none: then requests are
/// refused until a read succeeds.
async fn refresh_monthly_spend(state: &AiState, client: &reqwest::Client, api_key: &str) {
    let _one_at_a_time = state.spend_read.lock().await;
    let started = now_unix();
    if !state.limits.refresh_due(started) {
        return;
    }
    match read_monthly_usage(client, api_key).await {
        Ok(usd) => {
            let now = now_unix();
            state.limits.record_reported_usage(month_key(started), usd, now);
            let (spent, known) = state.limits.spend(now);
            if known {
                tracing::info!(
                    "AI assistant: ${spent:.2} of ${:.2} spent this month",
                    state.limits.config().monthly_budget_usd
                );
            }
        }
        Err(error) => tracing::warn!("AI assistant: can't read this month's spend: {error}"),
    }
}

async fn read_monthly_usage(client: &reqwest::Client, api_key: &str) -> Result<f64, String> {
    let response = client
        .get(format!("{}/key", api_base()))
        .timeout(KEY_READ_TIMEOUT)
        .header("Authorization", format!("Bearer {}", api_key))
        .send()
        .await
        .map_err(|error| format!("request failed: {error}"))?;
    let status = response.status();
    let text = response.text().await.map_err(|error| format!("read failed: {error}"))?;
    if !status.is_success() {
        return Err(format!("OpenRouter returned {status}: {}", excerpt(&text)));
    }
    parse_monthly_usage(&text)
}

fn parse_monthly_usage(text: &str) -> Result<f64, String> {
    let info: OpenRouterKeyInfo =
        serde_json::from_str(text).map_err(|error| format!("unexpected answer: {error}"))?;
    let usd = info.data.usage_monthly;
    if usd.is_finite() && usd >= 0.0 {
        Ok(usd)
    } else {
        Err(format!("unexpected usage_monthly {usd}"))
    }
}

fn refusal_response(refusal: &Refusal) -> HttpResponse {
    let mut response = match refusal {
        Refusal::BudgetUnknown => HttpResponse::ServiceUnavailable(),
        _ => HttpResponse::TooManyRequests(),
    };
    let mut body = json!({ "error": refusal.message(), "code": refusal.code() });
    if let Some(secs) = refusal.retry_after() {
        response.insert_header(("Retry-After", secs.to_string()));
        body["retryAfterSeconds"] = json!(secs);
    }
    response.json(body)
}

/// Cuts a tool result to what the next model call may take: at most MAX_TOOL_RESULT_BYTES of
/// it, and nothing past what is left of the request's MAX_TOOL_RESULTS_BYTES. The model is told
/// when something was cut.
fn limit_tool_result(content: String, bytes_left: &mut usize) -> String {
    if *bytes_left == 0 {
        return json!({
            "ok": false,
            "error": "This request has used up its room for tool results. Answer with what you have."
        })
        .to_string();
    }
    let room = MAX_TOOL_RESULT_BYTES.min(*bytes_left);
    if content.len() <= room {
        *bytes_left -= content.len();
        return content;
    }
    let mut end = room;
    while !content.is_char_boundary(end) {
        end -= 1;
    }
    *bytes_left -= end;
    format!(
        "{}\n[cut here: {} more bytes of this tool result were left out]",
        &content[..end],
        content.len() - end
    )
}

/// The start of an error body, for the log.
fn excerpt(text: &str) -> String {
    let mut end = text.len().min(300);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

async fn execute_tool_call(
    state: &Data<McpState>,
    user_key: &str,
    queue_client: &str,
    active_project_id: &str,
    name: &str,
    raw_arguments: &str,
) -> Result<Value, String> {
    let args: Value = if raw_arguments.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(raw_arguments)
            .map_err(|error| format!("Tool arguments were not valid JSON: {}", error))?
    };
    let project_id = args
        .get("projectId")
        .and_then(Value::as_str)
        .unwrap_or(active_project_id);

    match name {
        "soropg_list_projects" => {
            serde_json::to_value(project_summaries_for_user(state, user_key)?)
                .map_err(|error| error.to_string())
        }
        "soropg_get_project" => {
            serde_json::to_value(project_snapshot_for_user(state, user_key, project_id)?)
                .map_err(|error| error.to_string())
        }
        "soropg_list_files" => {
            serde_json::to_value(list_project_files_for_user(state, user_key, project_id)?)
                .map_err(|error| error.to_string())
        }
        "soropg_read_file" => {
            let path = required_str(&args, "path")?;
            serde_json::to_value(read_project_file_for_user(
                state, user_key, project_id, path,
            )?)
            .map_err(|error| error.to_string())
        }
        "soropg_create_file" => {
            let path = required_str(&args, "path")?;
            let content = required_str(&args, "content")?;
            serde_json::to_value(upsert_project_file_for_user(
                state, user_key, project_id, path, content, "create",
            )?)
            .map_err(|error| error.to_string())
        }
        "soropg_replace_file" => {
            let path = required_str(&args, "path")?;
            let content = required_str(&args, "content")?;
            serde_json::to_value(upsert_project_file_for_user(
                state, user_key, project_id, path, content, "replace",
            )?)
            .map_err(|error| error.to_string())
        }
        "soropg_delete_file" => {
            let path = required_str(&args, "path")?;
            serde_json::to_value(delete_project_file_for_user(
                state, user_key, project_id, path,
            )?)
            .map_err(|error| error.to_string())
        }
        "soropg_move_file" => {
            let from_path = required_str(&args, "fromPath")?;
            let to_path = required_str(&args, "toPath")?;
            serde_json::to_value(move_project_file_for_user(
                state, user_key, project_id, from_path, to_path,
            )?)
            .map_err(|error| error.to_string())
        }
        "soropg_run_command" => {
            let command = required_str(&args, "command")?;
            serde_json::to_value(
                run_project_command_for_user(state, user_key, queue_client, project_id, command).await?,
            )
            .map_err(|error| error.to_string())
        }
        _ => Err(format!("Unknown tool: {}", name)),
    }
}

fn required_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| format!("{} is required", key))
}

fn build_system_prompt<'a>(
    project_name: &str,
    project_id: &str,
    file_paths: impl Iterator<Item = &'a String>,
) -> String {
    let custom_context = fs::read_to_string(CONTEXT_PATH)
        .unwrap_or_else(|_| "No custom server context file was found.".to_string());
    let project_name = prompt_text(project_name, MAX_PROMPT_NAME_CHARS);
    let project_id = prompt_text(project_id, MAX_PROMPT_NAME_CHARS);
    let files = prompt_file_list(file_paths);
    format!(
        r#"You are the SoroPG in-browser AI assistant. You help users edit Stellar Soroban smart contracts in the active browser workspace.

Rules:
- Inspect files before editing unless the requested change is trivial and the needed file is obvious.
- Prefer focused, minimal edits.
- Preserve Rust formatting and the existing project layout.
- The preferred contract layout is Cargo.toml, src/lib.rs, and src/test.rs.
- Use tools to read and change files. Do not claim edits were made unless a tool succeeded.
- After edits, run tests or build when it is useful and not excessive.
- Deployment is not available through tools because wallet signing stays in the browser.

Active project:
- id: {project_id}
- name: {project_name}
- files:
- {files}

Available tools:
- soropg_list_projects
- soropg_get_project
- soropg_list_files
- soropg_read_file
- soropg_create_file
- soropg_replace_file
- soropg_delete_file
- soropg_move_file
- soropg_run_command with command build, test, or audit

Custom server context:
{custom_context}
"#
    )
}

/// `text` as one line of at most `max_chars` characters (control characters become spaces), with
/// a mark when it was cut. The project name, id and file paths come from the browser, and the
/// prompt goes into every model call of a request.
fn prompt_text(text: &str, max_chars: usize) -> String {
    let clean: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    if clean.chars().count() <= max_chars {
        return clean;
    }
    let cut: String = clean.chars().take(max_chars).collect();
    format!("{cut}… (cut)")
}

/// The project's file paths for the prompt: at most MAX_PROMPT_FILES of them, each cut to
/// MAX_PROMPT_PATH_CHARS, with a line saying how many were left out.
fn prompt_file_list<'a>(paths: impl Iterator<Item = &'a String>) -> String {
    let paths: Vec<&String> = paths.collect();
    let mut lines: Vec<String> = paths
        .iter()
        .take(MAX_PROMPT_FILES)
        .map(|path| prompt_text(path, MAX_PROMPT_PATH_CHARS))
        .collect();
    if paths.len() > MAX_PROMPT_FILES {
        lines.push(format!(
            "({} more files not listed; use soropg_list_files)",
            paths.len() - MAX_PROMPT_FILES
        ));
    }
    lines.join("\n- ")
}

fn tool_definitions() -> Value {
    json!([
        {
            "type": "function",
            "function": {
                "name": "soropg_list_projects",
                "description": "List SoroPG browser workspaces exposed by this user.",
                "parameters": { "type": "object", "properties": {}, "additionalProperties": false }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "soropg_get_project",
                "description": "Get metadata and files for a SoroPG project. Defaults to the active project.",
                "parameters": project_id_schema()
            }
        },
        {
            "type": "function",
            "function": {
                "name": "soropg_list_files",
                "description": "List files in a SoroPG project. Defaults to the active project.",
                "parameters": project_id_schema()
            }
        },
        {
            "type": "function",
            "function": {
                "name": "soropg_read_file",
                "description": "Read one file from a SoroPG project.",
                "parameters": with_project_id(json!({
                    "path": { "type": "string", "description": "Relative path such as src/lib.rs" }
                }), vec!["path"])
            }
        },
        {
            "type": "function",
            "function": {
                "name": "soropg_create_file",
                "description": "Create a new file in a SoroPG project.",
                "parameters": file_write_schema()
            }
        },
        {
            "type": "function",
            "function": {
                "name": "soropg_replace_file",
                "description": "Replace the full contents of an existing SoroPG project file.",
                "parameters": file_write_schema()
            }
        },
        {
            "type": "function",
            "function": {
                "name": "soropg_delete_file",
                "description": "Delete a file from a SoroPG project.",
                "parameters": with_project_id(json!({
                    "path": { "type": "string" }
                }), vec!["path"])
            }
        },
        {
            "type": "function",
            "function": {
                "name": "soropg_move_file",
                "description": "Move or rename a file in a SoroPG project.",
                "parameters": with_project_id(json!({
                    "fromPath": { "type": "string" },
                    "toPath": { "type": "string" }
                }), vec!["fromPath", "toPath"])
            }
        },
        {
            "type": "function",
            "function": {
                "name": "soropg_run_command",
                "description": "Run a whitelisted SoroPG backend command.",
                "parameters": with_project_id(json!({
                    "command": { "type": "string", "enum": ["build", "test", "audit"] }
                }), vec!["command"])
            }
        }
    ])
}

fn project_id_schema() -> Value {
    with_project_id(json!({}), vec![])
}

fn file_write_schema() -> Value {
    with_project_id(
        json!({
            "path": { "type": "string" },
            "content": { "type": "string" }
        }),
        vec!["path", "content"],
    )
}

fn with_project_id(mut properties: Value, required: Vec<&str>) -> Value {
    let map = properties
        .as_object_mut()
        .expect("properties must be object");
    map.insert(
        "projectId".to_string(),
        json!({ "type": "string", "description": "Optional SoroPG project id. Defaults to the active project." }),
    );
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false
    })
}

/// Runs `work` until it is done, or until the page that asked goes away (then `None`, and
/// `work` is dropped). The server only learns that the connection closed when it next writes
/// to it, so while `work` runs a blank line goes out every few seconds; the page skips blank
/// lines.
async fn unless_gone<T>(tx: &mpsc::UnboundedSender<Bytes>, work: impl Future<Output = T>) -> Option<T> {
    tokio::pin!(work);
    let mut keepalive = tokio::time::interval(KEEPALIVE);
    keepalive.tick().await; // the first tick fires at once
    loop {
        tokio::select! {
            _ = tx.closed() => return None,
            _ = keepalive.tick() => {
                let _ = tx.send(Bytes::from_static(b"\n"));
            }
            done = &mut work => return Some(done),
        }
    }
}

fn send_event(tx: &mpsc::UnboundedSender<Bytes>, event: &str, data: Value) {
    let line = json!({ "event": event, "data": data }).to_string() + "\n";
    let _ = tx.send(Bytes::from(line));
}

fn client_identity(req: &HttpRequest) -> String {
    crate::client_address::client_key(req)
}

fn public_origin(req: &HttpRequest) -> String {
    let info = req.connection_info();
    format!("{}://{}", info.scheme(), info.host())
}

#[cfg(test)]
mod tests {
    use super::*;
    use actix_web::body::to_bytes;

    #[test]
    fn the_cost_comes_from_the_usage_in_the_answer() {
        let answer = r#"{"choices":[{"message":{"content":"hi"}}],
            "usage":{"prompt_tokens":194,"completion_tokens":2,"total_tokens":196,"cost":0.0012}}"#;
        let parsed: OpenRouterResponse = serde_json::from_str(answer).unwrap();
        assert_eq!(parsed.usage.and_then(|u| u.cost), Some(0.0012));

        let without: OpenRouterResponse =
            serde_json::from_str(r#"{"choices":[{"message":{"content":"hi"}}]}"#).unwrap();
        assert!(without.usage.and_then(|u| u.cost).is_none());
    }

    #[test]
    fn the_monthly_spend_comes_from_the_key_endpoint() {
        let answer = r#"{"data":{"label":"x","limit":null,"usage":80.5,"usage_daily":1.25,
            "usage_weekly":3.5,"usage_monthly":12.75,"is_free_tier":false}}"#;
        assert_eq!(parse_monthly_usage(answer), Ok(12.75));
        assert!(parse_monthly_usage(r#"{"data":{"usage":80.5}}"#).is_err());
        assert!(parse_monthly_usage(r#"{"data":{"usage_monthly":-1}}"#).is_err());
        assert!(parse_monthly_usage("<html>").is_err());
    }

    #[actix_web::test]
    async fn a_refusal_tells_the_user_why_and_when_to_come_back() {
        let response = refusal_response(&Refusal::DailyLimit { limit: 50, retry_after: 3600 });
        assert_eq!(response.status(), actix_web::http::StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.headers().get("Retry-After").unwrap(), "3600");
        let body: Value = serde_json::from_slice(&to_bytes(response.into_body()).await.unwrap()).unwrap();
        assert_eq!(body["error"], "You've used today's 50 AI requests. They reset at 00:00 UTC.");
        assert_eq!(body["code"], "ai_daily_limit");
        assert_eq!(body["retryAfterSeconds"], 3600);

        let unknown = refusal_response(&Refusal::BudgetUnknown);
        assert_eq!(unknown.status(), actix_web::http::StatusCode::SERVICE_UNAVAILABLE);
    }

    #[test]
    fn tool_results_are_cut_to_what_the_next_call_may_take() {
        let mut left = MAX_TOOL_RESULTS_BYTES;
        assert_eq!(limit_tool_result("small".into(), &mut left), "small");
        assert_eq!(left, MAX_TOOL_RESULTS_BYTES - 5);

        let big = "é".repeat(MAX_TOOL_RESULT_BYTES); // twice the room, in 2-byte chars
        let cut = limit_tool_result(big, &mut left);
        let (kept, note) = cut.split_once("\n[cut here: ").unwrap();
        assert!(kept.len() <= MAX_TOOL_RESULT_BYTES && kept.chars().all(|c| c == 'é'));
        assert_eq!(note, format!("{} more bytes of this tool result were left out]", MAX_TOOL_RESULT_BYTES));

        // Past the request's total, results are replaced by a note.
        let mut left = 10;
        let cut = limit_tool_result("x".repeat(25), &mut left);
        assert!(cut.starts_with("xxxxxxxxxx\n[cut here: 15 more bytes"));
        assert_eq!(left, 0);
        let none = limit_tool_result("more".into(), &mut left);
        assert!(none.contains("used up its room for tool results"));
    }

    #[test]
    fn the_prompt_holds_only_so_much_of_the_project() {
        assert_eq!(prompt_text("vault", 100), "vault");
        assert_eq!(prompt_text("a\nb\tc", 100), "a b c");
        let long_name = "n".repeat(5000);
        let name = prompt_text(&long_name, MAX_PROMPT_NAME_CHARS);
        assert_eq!(name, format!("{}… (cut)", "n".repeat(MAX_PROMPT_NAME_CHARS)));

        let paths: Vec<String> = (0..250).map(|i| format!("src/{}{i}.rs", "p".repeat(300))).collect();
        let list = prompt_file_list(paths.iter());
        let lines: Vec<&str> = list.split("\n- ").collect();
        assert_eq!(lines.len(), MAX_PROMPT_FILES + 1);
        assert!(lines[..MAX_PROMPT_FILES].iter().all(|l| l.chars().count() <= MAX_PROMPT_PATH_CHARS + 8));
        assert_eq!(lines[MAX_PROMPT_FILES], "(150 more files not listed; use soropg_list_files)");

        // The whole prompt stays small whatever the browser sends.
        let prompt = build_system_prompt(&long_name, &long_name, paths.iter());
        assert!(prompt.len() < 40 * 1024, "prompt is {} bytes", prompt.len());
        assert!(!prompt.contains(&"n".repeat(MAX_PROMPT_NAME_CHARS + 1)));
    }

    #[test]
    fn an_error_excerpt_stays_short_and_whole() {
        assert_eq!(excerpt("short"), "short");
        let long = "é".repeat(400);
        let cut = excerpt(&long);
        assert!(cut.len() <= 300 && cut.chars().all(|c| c == 'é'));
    }
}
