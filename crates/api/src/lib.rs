use std::convert::Infallible;
use std::sync::Arc;

use async_trait::async_trait;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use futures_util::stream::{self, Stream, StreamExt};
use serde::{Deserialize, Deserializer, Serialize};
use tokio_stream::wrappers::BroadcastStream;
use whatsapp_agent_agent::{
    AgentDecision, AgentError, AgentRunner, CatalogProvider, InboundEvent, LearnedPersonaReport,
    McpExplorer, McpResourceInfo, ProviderTestResult,
};
pub use whatsapp_agent_channel::ChannelError;
use whatsapp_agent_channel::{
    ChannelStatus, DiscoveredRoom, JoinRoomRequest, JoinedRoom, LinkOptions,
};
use whatsapp_agent_core::{
    AgentConfig, Attachment, ChannelAccount, ChannelConfig, ControlService, ControlStatus,
    CoreError, McpServerConfig, Model, ModerationMode, Provider, QuotedMessage, ReactionEvent,
    Room, Schedule, Skill, Topic, TopicSelection,
};
use whatsapp_agent_orchestrator::{Orchestrator, TutorialStartResult};

/// Port for dynamically provisioning/tearing down messaging account adapters from the API.
#[async_trait]
pub trait AccountProvisioner: Send + Sync {
    async fn provision(&self, account: &ChannelAccount) -> Result<(), ChannelError>;
    async fn teardown(&self, id: &str) -> Result<(), ChannelError>;
}

#[derive(Clone)]
struct AppState {
    service: Arc<ControlService>,
    agent: Arc<AgentRunner>,
    orchestrator: Arc<Orchestrator>,
    mcp: Option<Arc<dyn McpExplorer>>,
    catalog: Option<Arc<dyn CatalogProvider>>,
    accounts: Option<Arc<dyn AccountProvisioner>>,
}

#[derive(Debug, Serialize)]
struct HealthResponse {
    status: &'static str,
}

#[derive(Debug, Serialize)]
struct ErrorBody {
    error: String,
}

/// Thin HTTP error wrapper translating `CoreError` / `AgentError` to HTTP status codes.
pub struct ApiError(pub StatusCode, pub String);

impl From<CoreError> for ApiError {
    fn from(err: CoreError) -> Self {
        let code = match &err {
            CoreError::NotFound(_) => StatusCode::NOT_FOUND,
            CoreError::AlreadyExists(_) => StatusCode::CONFLICT,
            CoreError::InvalidInput(_) => StatusCode::BAD_REQUEST,
            CoreError::Storage(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        Self(code, err.to_string())
    }
}

impl From<AgentError> for ApiError {
    fn from(err: AgentError) -> Self {
        let code = match &err {
            AgentError::Core(c) => return Self::from(CoreError::Storage(c.to_string())),
            AgentError::RoomNotFound(_) | AgentError::TopicUnavailable(_) => StatusCode::NOT_FOUND,
            AgentError::RoomDisabled(_)
            | AgentError::ChannelDisabled(_)
            | AgentError::NoModelConfigured => StatusCode::BAD_REQUEST,
            AgentError::Llm(_) | AgentError::Tool(_) | AgentError::MaxStepsReached(_) => {
                StatusCode::BAD_GATEWAY
            }
        };
        Self(code, err.to_string())
    }
}

impl From<ChannelError> for ApiError {
    fn from(err: ChannelError) -> Self {
        let code = match &err {
            ChannelError::NotFound(_) => StatusCode::NOT_FOUND,
            ChannelError::NotConnected(_) => StatusCode::CONFLICT,
            ChannelError::InvalidRequest(_) | ChannelError::Unsupported(_) => {
                StatusCode::BAD_REQUEST
            }
            ChannelError::SendFailed(_) => StatusCode::BAD_GATEWAY,
        };
        Self(code, err.to_string())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = Json(ErrorBody { error: self.1 });
        (self.0, body).into_response()
    }
}

/// Builds the thin HTTP control-plane & channel-lifecycle router.
pub fn router(
    service: Arc<ControlService>,
    agent: Arc<AgentRunner>,
    orchestrator: Arc<Orchestrator>,
    mcp: Option<Arc<dyn McpExplorer>>,
    catalog: Option<Arc<dyn CatalogProvider>>,
) -> Router {
    router_with_accounts(service, agent, orchestrator, mcp, catalog, None)
}

/// Builds the HTTP router with optional dynamic multi-account provisioning support.
pub fn router_with_accounts(
    service: Arc<ControlService>,
    agent: Arc<AgentRunner>,
    orchestrator: Arc<Orchestrator>,
    mcp: Option<Arc<dyn McpExplorer>>,
    catalog: Option<Arc<dyn CatalogProvider>>,
    accounts: Option<Arc<dyn AccountProvisioner>>,
) -> Router {
    let state = AppState {
        service,
        agent,
        orchestrator,
        mcp,
        catalog,
        accounts,
    };
    Router::new()
        .route("/health", get(health))
        .route("/api/v1/status", get(status))
        .route(
            "/api/v1/accounts",
            get(list_accounts).post(upsert_account).put(upsert_account),
        )
        .route("/api/v1/accounts/{id}", delete(delete_account))
        .route("/api/v1/channels", get(list_channels))
        .route("/api/v1/channels/{channel}", get(channel_status))
        .route("/api/v1/channels/{channel}/events", get(channel_events))
        .route(
            "/api/v1/channels/{channel}/config",
            get(get_channel_config).put(set_channel_config),
        )
        .route("/api/v1/channels/{channel}/link", post(link_channel))
        .route("/api/v1/channels/{channel}/unlink", post(unlink_channel))
        .route(
            "/api/v1/channels/{channel}/discover",
            get(discover_channel_rooms),
        )
        .route("/api/v1/channels/{channel}/join", post(join_channel_room))
        .route("/api/v1/agent/simulate", post(simulate_agent))
        .route("/api/v1/agent/simulate-batch", post(simulate_batch))
        .route(
            "/api/v1/providers",
            get(list_providers).put(upsert_provider),
        )
        .route("/api/v1/providers/presets", get(list_provider_presets))
        .route(
            "/api/v1/providers/from-preset",
            post(create_provider_from_preset),
        )
        .route("/api/v1/providers/{id}", delete(delete_provider))
        .route("/api/v1/providers/{id}/test", post(test_provider))
        .route("/api/v1/models", get(list_models).put(upsert_model))
        .route("/api/v1/models/{id}", delete(delete_model))
        .route("/api/v1/models/{id}/default", post(set_default_model))
        .route("/api/v1/skills", get(list_skills).put(upsert_skill))
        .route("/api/v1/skills/{id}", delete(delete_skill))
        .route("/api/v1/topics", get(list_topics).put(upsert_topic))
        .route("/api/v1/topics/{id}", delete(delete_topic))
        .route("/api/v1/rooms", get(list_rooms).put(upsert_room))
        .route("/api/v1/rooms/{id}", delete(delete_room))
        .route("/api/v1/rooms/{id}/messages", get(list_room_messages))
        .route("/api/v1/rooms/{id}/history/request", post(request_room_history))
        .route(
            "/api/v1/rooms/{id}/session",
            get(get_room_session).delete(reset_room_session),
        )
        .route(
            "/api/v1/rooms/{id}/tutorial/start",
            post(start_room_tutorial),
        )
        .route(
            "/api/v1/rooms/{id}/tutorial/pause",
            post(pause_room_tutorial),
        )
        .route(
            "/api/v1/rooms/{id}/tutorial/resume",
            post(resume_room_tutorial),
        )
        .route(
            "/api/v1/agent-config",
            get(get_agent_config).put(set_agent_config),
        )
        .route("/api/v1/agent-config/learn", post(learn_agent_persona))
        .route("/api/v1/rooms/{id}/learn", post(learn_room_persona))
        .route("/api/v1/mcp", get(list_mcp_servers).put(upsert_mcp_server))
        .route("/api/v1/mcp/{id}", delete(delete_mcp_server))
        .route("/api/v1/mcp/{id}/resources", get(list_mcp_resources))
        .route("/api/v1/mcp/{id}/read", get(read_mcp_resource))
        .route(
            "/api/v1/schedules",
            get(list_schedules).put(upsert_schedule),
        )
        .route("/api/v1/schedules/{id}", delete(delete_schedule))
        .route("/api/v1/catalog/exams", get(list_catalog_exams))
        .route(
            "/api/v1/catalog/exams/{exam}/subjects",
            get(list_catalog_subjects),
        )
        .route(
            "/api/v1/catalog/syllabus/{exam}/{subject}",
            get(get_catalog_syllabus),
        )
        .with_state(state)
}

#[derive(Debug, Deserialize)]
struct SimulateRequest {
    room_id: String,
    sender: String,
    #[serde(default)]
    message: String,
    #[serde(default)]
    external_message_id: Option<String>,
    #[serde(default)]
    reply_to: Option<QuotedMessage>,
    #[serde(default)]
    reaction: Option<ReactionEvent>,
    #[serde(default)]
    is_bot_mentioned: bool,
    #[serde(default)]
    attachments: Vec<Attachment>,
}

impl From<SimulateRequest> for InboundEvent {
    fn from(req: SimulateRequest) -> Self {
        Self {
            room_id: req.room_id,
            sender_name: req.sender,
            sender_id: None,
            sender_is_admin: false,
            content: req.message,
            external_message_id: req.external_message_id,
            reply_to: req.reply_to,
            reaction: req.reaction,
            is_bot_mentioned: req.is_bot_mentioned,
            attachments: req.attachments,
            has_link: false,
            timestamp_epoch_ms: None,
        }
    }
}

async fn simulate_agent(
    State(state): State<AppState>,
    Json(payload): Json<SimulateRequest>,
) -> Result<Json<AgentDecision>, ApiError> {
    let decision = state.agent.handle_event(payload.into()).await?;
    Ok(Json(decision))
}

async fn simulate_batch(
    State(state): State<AppState>,
    Json(payload): Json<Vec<SimulateRequest>>,
) -> Result<Json<Vec<AgentDecision>>, ApiError> {
    let events = payload.into_iter().map(InboundEvent::from).collect();
    let decisions = state.agent.handle_batch(events).await?;
    Ok(Json(decisions))
}

async fn health() -> Json<HealthResponse> {
    Json(HealthResponse { status: "ok" })
}

async fn status(State(state): State<AppState>) -> Result<Json<ControlStatus>, ApiError> {
    Ok(Json(state.service.status().await?))
}

fn mask_provider(mut p: Provider) -> Provider {
    p.api_key_env = None;
    if p.api_key.as_deref().is_some_and(|s| !s.trim().is_empty()) {
        p.api_key = Some("********".to_string());
    }
    p
}

async fn list_providers(State(state): State<AppState>) -> Result<Json<Vec<Provider>>, ApiError> {
    let providers = state
        .service
        .list_providers()
        .await?
        .into_iter()
        .map(mask_provider)
        .collect();
    Ok(Json(providers))
}

async fn upsert_provider(
    State(state): State<AppState>,
    Json(mut payload): Json<Provider>,
) -> Result<Json<Provider>, ApiError> {
    if payload.api_key.as_deref() == Some("********") {
        payload.api_key = None;
    }
    let saved = state.service.upsert_provider(payload).await?;
    Ok(Json(mask_provider(saved)))
}

async fn delete_provider(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    state.service.delete_provider(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Clone, Serialize)]
struct ProviderPreset {
    id: &'static str,
    name: &'static str,
    tier: &'static str,
    kind: &'static str,
    base_url: Option<&'static str>,
    requires_api_key: bool,
    requires_account_id: bool,
    free_tier_note: &'static str,
    recommended_models: &'static [&'static str],
}

fn builtin_provider_presets() -> Vec<ProviderPreset> {
    vec![
        ProviderPreset {
            id: "nvidia",
            name: "NVIDIA NIM",
            tier: "recommended",
            kind: "openai",
            base_url: Some("https://integrate.api.nvidia.com/v1"),
            requires_api_key: true,
            requires_account_id: false,
            free_tier_note: "Free tier & fast reasoning/chat models available",
            recommended_models: &[
                "stepfun-ai/step-5-preview",
                "minimaxai/minimax-m3.1-flash",
                "mistralai/mistral-large-4-1t-a52b",
            ],
        },
        ProviderPreset {
            id: "openrouter",
            name: "OpenRouter",
            tier: "recommended",
            kind: "openai",
            base_url: Some("https://openrouter.ai/api/v1"),
            requires_api_key: true,
            requires_account_id: false,
            free_tier_note: "Free :free models & unified routing",
            recommended_models: &[
                "meta-llama/llama-3.3-70b-instruct:free",
                "google/gemma-3-27b-it:free",
                "qwen/qwen3-32b:free",
            ],
        },
        ProviderPreset {
            id: "groq",
            name: "Groq",
            tier: "recommended",
            kind: "groq",
            base_url: Some("https://api.groq.com/openai/v1"),
            requires_api_key: true,
            requires_account_id: false,
            free_tier_note: "Ultra-fast inference with generous free tier",
            recommended_models: &[
                "llama-3.3-70b-versatile",
                "llama-3.1-8b-instant",
                "qwen/qwen3-32b",
            ],
        },
        ProviderPreset {
            id: "cloudflare",
            name: "Cloudflare Workers AI",
            tier: "recommended",
            kind: "openai",
            base_url: Some("https://api.cloudflare.com/client/v4/accounts/{account_id}/ai/v1"),
            requires_api_key: true,
            requires_account_id: true,
            free_tier_note: "Free daily Neurons quota on Workers AI",
            recommended_models: &[
                "@cf/meta/llama-3.3-70b-instruct-fp8-fast",
                "@cf/meta/llama-3.1-8b-instruct-fast",
            ],
        },
        ProviderPreset {
            id: "openai",
            name: "OpenAI",
            tier: "standard",
            kind: "openai",
            base_url: None,
            requires_api_key: true,
            requires_account_id: false,
            free_tier_note: "Paid API key",
            recommended_models: &["gpt-4o-mini", "gpt-4o"],
        },
        ProviderPreset {
            id: "gemini",
            name: "Google Gemini",
            tier: "standard",
            kind: "gemini",
            base_url: None,
            requires_api_key: true,
            requires_account_id: false,
            free_tier_note: "Free tier available via Google AI Studio",
            recommended_models: &["gemini-2.5-flash", "gemini-2.5-pro"],
        },
        ProviderPreset {
            id: "anthropic",
            name: "Anthropic",
            tier: "standard",
            kind: "anthropic",
            base_url: None,
            requires_api_key: true,
            requires_account_id: false,
            free_tier_note: "Paid API key",
            recommended_models: &["claude-sonnet-4-20250514", "claude-3-5-haiku-latest"],
        },
        ProviderPreset {
            id: "deepseek",
            name: "DeepSeek",
            tier: "standard",
            kind: "deepseek",
            base_url: None,
            requires_api_key: true,
            requires_account_id: false,
            free_tier_note: "Low-cost API key",
            recommended_models: &["deepseek-chat", "deepseek-reasoner"],
        },
        ProviderPreset {
            id: "xai",
            name: "xAI (Grok)",
            tier: "standard",
            kind: "xai",
            base_url: None,
            requires_api_key: true,
            requires_account_id: false,
            free_tier_note: "Paid API key",
            recommended_models: &["grok-3-mini", "grok-3"],
        },
        ProviderPreset {
            id: "ollama",
            name: "Ollama (Local)",
            tier: "standard",
            kind: "ollama",
            base_url: Some("http://127.0.0.1:11434/v1"),
            requires_api_key: false,
            requires_account_id: false,
            free_tier_note: "Local self-hosted models (no API key needed)",
            recommended_models: &["llama3.2", "qwen2.5:7b"],
        },
    ]
}

async fn list_provider_presets() -> Json<Vec<ProviderPreset>> {
    Json(builtin_provider_presets())
}

#[derive(Debug, Deserialize)]
struct CreateProviderFromPresetBody {
    preset_id: String,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    api_key: Option<String>,
    #[serde(default)]
    account_id: Option<String>,
    #[serde(default = "default_true")]
    auto_seed_models: bool,
    #[serde(default = "default_true")]
    enabled: bool,
}

fn slugify_id(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    out.trim_matches('-').to_string()
}

#[derive(Debug, Serialize)]
struct CreateProviderFromPresetResponse {
    provider: Provider,
    models: Vec<Model>,
}

async fn create_provider_from_preset(
    State(state): State<AppState>,
    Json(payload): Json<CreateProviderFromPresetBody>,
) -> Result<Json<CreateProviderFromPresetResponse>, ApiError> {
    let preset = builtin_provider_presets()
        .into_iter()
        .find(|p| p.id == payload.preset_id.trim())
        .ok_or_else(|| {
            ApiError(
                StatusCode::NOT_FOUND,
                format!("unknown provider preset '{}'", payload.preset_id),
            )
        })?;

    let base_url = if preset.requires_account_id {
        let acct = payload
            .account_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                ApiError(
                    StatusCode::BAD_REQUEST,
                    format!("preset '{}' requires 'account_id'", preset.id),
                )
            })?;
        preset.base_url.map(|u| u.replace("{account_id}", acct))
    } else {
        preset.base_url.map(str::to_string)
    };

    let api_key = payload
        .api_key
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s != "********");

    let custom_name = payload
        .name
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let existing_providers = state.service.list_providers().await?;
    let provider_id = if let Some(explicit_id) = payload
        .id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        explicit_id
    } else {
        let base_id = custom_name
            .as_deref()
            .map(slugify_id)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| preset.id.to_string());
        if !existing_providers.iter().any(|p| p.id == base_id) {
            base_id
        } else {
            let mut n = 2usize;
            loop {
                let candidate = format!("{base_id}-{n}");
                if !existing_providers.iter().any(|p| p.id == candidate) {
                    break candidate;
                }
                n += 1;
            }
        }
    };

    let provider_name = custom_name.unwrap_or_else(|| {
        if provider_id == preset.id {
            preset.name.to_string()
        } else {
            format!("{} ({})", preset.name, provider_id)
        }
    });

    let provider = state
        .service
        .upsert_provider(Provider {
            id: provider_id.clone(),
            name: provider_name.clone(),
            kind: preset.kind.to_string(),
            base_url,
            api_key_env: None,
            api_key,
            enabled: payload.enabled,
        })
        .await?;

    let mut seeded_models = Vec::new();
    if payload.auto_seed_models {
        let existing_models = state.service.list_models().await?;
        let mut has_default = existing_models.iter().any(|m| m.is_default && m.enabled);

        for model_name in preset.recommended_models {
            let slug = slugify_id(model_name);
            let model_id = format!("{provider_id}-{slug}");
            let is_default = !has_default;
            if is_default {
                has_default = true;
            }
            let saved = state
                .service
                .upsert_model(Model {
                    id: model_id,
                    provider_id: provider_id.clone(),
                    model_name: (*model_name).to_string(),
                    display_name: Some(format!("{model_name} ({provider_name})")),
                    is_default,
                    enabled: true,
                })
                .await?;
            seeded_models.push(saved);
        }
    }

    Ok(Json(CreateProviderFromPresetResponse {
        provider: mask_provider(provider),
        models: seeded_models,
    }))
}

#[derive(Debug, Default, Deserialize)]
struct TestProviderBody {
    #[serde(default)]
    model_name: Option<String>,
}

async fn test_provider(
    State(state): State<AppState>,
    Path(id): Path<String>,
    payload: Option<Json<TestProviderBody>>,
) -> Result<Json<ProviderTestResult>, ApiError> {
    let model_name = payload.and_then(|Json(b)| b.model_name);
    let result = state
        .agent
        .test_provider(&id, model_name.as_deref())
        .await?;
    Ok(Json(result))
}

async fn list_models(State(state): State<AppState>) -> Result<Json<Vec<Model>>, ApiError> {
    Ok(Json(state.service.list_models().await?))
}

async fn upsert_model(
    State(state): State<AppState>,
    Json(payload): Json<Model>,
) -> Result<Json<Model>, ApiError> {
    Ok(Json(state.service.upsert_model(payload).await?))
}

async fn delete_model(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    state.service.delete_model(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn set_default_model(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Model>, ApiError> {
    let mut model = state
        .service
        .list_models()
        .await?
        .into_iter()
        .find(|m| m.id == id)
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, format!("model '{id}' not found")))?;
    model.is_default = true;
    model.enabled = true;
    Ok(Json(state.service.upsert_model(model).await?))
}

async fn list_skills(State(state): State<AppState>) -> Result<Json<Vec<Skill>>, ApiError> {
    Ok(Json(state.service.list_skills().await?))
}

async fn upsert_skill(
    State(state): State<AppState>,
    Json(payload): Json<Skill>,
) -> Result<Json<Skill>, ApiError> {
    Ok(Json(state.service.upsert_skill(payload).await?))
}

async fn delete_skill(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    state.service.delete_skill(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn list_topics(State(state): State<AppState>) -> Result<Json<Vec<Topic>>, ApiError> {
    Ok(Json(state.service.list_topics().await?))
}

async fn upsert_topic(
    State(state): State<AppState>,
    Json(payload): Json<Topic>,
) -> Result<Json<Topic>, ApiError> {
    Ok(Json(state.service.upsert_topic(payload).await?))
}

async fn delete_topic(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    state.service.delete_topic(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn list_rooms(State(state): State<AppState>) -> Result<Json<Vec<Room>>, ApiError> {
    Ok(Json(state.service.list_rooms().await?))
}

async fn upsert_room(
    State(state): State<AppState>,
    Json(payload): Json<Room>,
) -> Result<Json<Room>, ApiError> {
    Ok(Json(state.service.upsert_room(payload).await?))
}

async fn delete_room(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    state.service.delete_room(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize)]
struct RoomMessagesQuery {
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    before_id: Option<i64>,
}

async fn list_room_messages(
    State(state): State<AppState>,
    Path(room_id): Path<String>,
    Query(query): Query<RoomMessagesQuery>,
) -> Result<Json<Vec<whatsapp_agent_core::RoomMessage>>, ApiError> {
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    Ok(Json(
        state
            .agent
            .room_messages_page(&room_id, query.before_id, limit)
            .await?,
    ))
}

#[derive(Debug, Deserialize)]
struct RequestRoomHistoryBody {
    oldest_msg_id: String,
    #[serde(default)]
    oldest_msg_from_me: bool,
    oldest_msg_timestamp_ms: i64,
    #[serde(default = "default_history_count")]
    count: u32,
}

fn default_history_count() -> u32 {
    20
}

async fn request_room_history(
    State(state): State<AppState>,
    Path(room_id): Path<String>,
    Json(payload): Json<RequestRoomHistoryBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let rooms = state.service.list_rooms().await?;
    let room = rooms
        .into_iter()
        .find(|r| r.id == room_id)
        .ok_or_else(|| whatsapp_agent_core::CoreError::NotFound(format!("room '{room_id}'")))?;

    let request_id = state
        .orchestrator
        .request_room_history(
            &room.channel,
            &room.external_id,
            &payload.oldest_msg_id,
            payload.oldest_msg_from_me,
            payload.oldest_msg_timestamp_ms,
            payload.count,
        )
        .await?;

    Ok(Json(serde_json::json!({
        "room_id": room.id,
        "channel": room.channel,
        "external_room_id": room.external_id,
        "request_id": request_id,
    })))
}

async fn get_room_session(
    State(state): State<AppState>,
    Path(room_id): Path<String>,
) -> Result<Json<Option<whatsapp_agent_core::RoomSession>>, ApiError> {
    Ok(Json(state.agent.room_session(&room_id).await?))
}

async fn reset_room_session(
    State(state): State<AppState>,
    Path(room_id): Path<String>,
) -> Result<Json<whatsapp_agent_core::RoomSession>, ApiError> {
    Ok(Json(state.agent.reset_room_session(&room_id).await?))
}

#[derive(Debug, Deserialize)]
struct StartTutorialRequest {
    topic_id: String,
    #[serde(default)]
    model_id: Option<String>,
    #[serde(default)]
    topic_selection: Option<TopicSelection>,
}

async fn start_room_tutorial(
    State(state): State<AppState>,
    Path(room_id): Path<String>,
    Json(payload): Json<StartTutorialRequest>,
) -> Result<Json<TutorialStartResult>, ApiError> {
    if let Some(selection) = &payload.topic_selection {
        validate_topic_selection(selection)?;
    }
    let result = state
        .orchestrator
        .start_tutorial_with_selection(
            &room_id,
            &payload.topic_id,
            payload.topic_selection.as_ref(),
            payload.model_id.as_deref(),
        )
        .await?;
    Ok(Json(result))
}

fn validate_topic_selection(selection: &TopicSelection) -> Result<(), ApiError> {
    let invalid = match selection {
        TopicSelection::Catalog {
            exam_code,
            subject_slug,
            topic_slug,
            subtopic_slug,
        } => {
            exam_code.trim().is_empty()
                || subject_slug.trim().is_empty()
                || topic_slug.trim().is_empty()
                || subtopic_slug
                    .as_deref()
                    .is_some_and(|slug| slug.trim().is_empty())
        }
        TopicSelection::Saved { topic_id } => topic_id.trim().is_empty(),
    };
    if invalid {
        return Err(whatsapp_agent_core::CoreError::InvalidInput(
            "topic_selection identifiers must not be empty".into(),
        )
        .into());
    }
    Ok(())
}

async fn pause_room_tutorial(
    State(state): State<AppState>,
    Path(room_id): Path<String>,
) -> Result<Json<whatsapp_agent_core::RoomSession>, ApiError> {
    Ok(Json(state.agent.pause_room_tutorial(&room_id).await?))
}

async fn resume_room_tutorial(
    State(state): State<AppState>,
    Path(room_id): Path<String>,
) -> Result<Json<whatsapp_agent_core::RoomSession>, ApiError> {
    Ok(Json(state.agent.resume_room_tutorial(&room_id).await?))
}

async fn get_agent_config(State(state): State<AppState>) -> Result<Json<AgentConfig>, ApiError> {
    Ok(Json(state.service.get_agent_config().await?))
}

async fn set_agent_config(
    State(state): State<AppState>,
    Json(payload): Json<AgentConfig>,
) -> Result<Json<AgentConfig>, ApiError> {
    Ok(Json(state.service.set_agent_config(payload).await?))
}

#[derive(Debug, Deserialize)]
struct LearnPersonaRequest {
    #[serde(default)]
    room_id: Option<String>,
    #[serde(default = "default_learn_limit")]
    limit: usize,
    #[serde(default)]
    apply: bool,
}

fn default_learn_limit() -> usize {
    200
}

async fn learn_agent_persona(
    State(state): State<AppState>,
    Json(payload): Json<LearnPersonaRequest>,
) -> Result<Json<LearnedPersonaReport>, ApiError> {
    let report = state
        .agent
        .learn_from_history(payload.room_id.as_deref(), payload.limit, payload.apply)
        .await?;
    Ok(Json(report))
}

async fn learn_room_persona(
    State(state): State<AppState>,
    Path(room_id): Path<String>,
    Json(payload): Json<LearnPersonaRequest>,
) -> Result<Json<LearnedPersonaReport>, ApiError> {
    let report = state
        .agent
        .learn_from_history(Some(&room_id), payload.limit, payload.apply)
        .await?;
    Ok(Json(report))
}

async fn get_channel_config(
    State(state): State<AppState>,
    Path(channel): Path<String>,
) -> Result<Json<ChannelConfig>, ApiError> {
    Ok(Json(state.service.get_channel_config(&channel).await?))
}

#[derive(Debug, Deserialize)]
struct SetChannelConfigBody {
    enabled: bool,
    auto_connect: bool,
    debounce_ms: u64,
    #[serde(default)]
    moderation_mode: Option<ModerationMode>,
    #[serde(default)]
    moderation_delete_stickers: Option<bool>,
    #[serde(default)]
    moderation_delete_links: Option<bool>,
}

async fn set_channel_config(
    State(state): State<AppState>,
    Path(channel): Path<String>,
    Json(payload): Json<SetChannelConfigBody>,
) -> Result<Json<ChannelConfig>, ApiError> {
    let existing = state.service.get_channel_config(&channel).await?;
    let saved = state
        .service
        .set_channel_config(ChannelConfig {
            channel,
            enabled: payload.enabled,
            auto_connect: payload.auto_connect,
            debounce_ms: payload.debounce_ms,
            moderation_mode: payload.moderation_mode.unwrap_or(existing.moderation_mode),
            moderation_delete_stickers: payload
                .moderation_delete_stickers
                .unwrap_or(existing.moderation_delete_stickers),
            moderation_delete_links: payload
                .moderation_delete_links
                .unwrap_or(existing.moderation_delete_links),
        })
        .await?;
    state
        .orchestrator
        .set_channel_debounce_ms(&saved.channel, saved.debounce_ms)
        .await;
    Ok(Json(saved))
}

async fn list_mcp_servers(
    State(state): State<AppState>,
) -> Result<Json<Vec<McpServerConfig>>, ApiError> {
    Ok(Json(state.service.list_mcp_servers().await?))
}

async fn upsert_mcp_server(
    State(state): State<AppState>,
    Json(payload): Json<McpServerConfig>,
) -> Result<Json<McpServerConfig>, ApiError> {
    Ok(Json(state.service.upsert_mcp_server(payload).await?))
}

async fn delete_mcp_server(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    state.service.delete_mcp_server(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn list_mcp_resources(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Vec<McpResourceInfo>>, ApiError> {
    let mcp = state.mcp.as_ref().ok_or_else(|| {
        ApiError(
            StatusCode::SERVICE_UNAVAILABLE,
            "MCP explorer not configured".into(),
        )
    })?;
    Ok(Json(mcp.list_resources(&id).await?))
}

#[derive(Debug, Deserialize)]
struct ReadResourceQuery {
    uri: String,
}

async fn read_mcp_resource(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<ReadResourceQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let mcp = state.mcp.as_ref().ok_or_else(|| {
        ApiError(
            StatusCode::SERVICE_UNAVAILABLE,
            "MCP explorer not configured".into(),
        )
    })?;
    let raw = mcp.read_resource(&id, &query.uri).await?;
    let parsed = serde_json::from_str(&raw).unwrap_or(serde_json::Value::String(raw));
    Ok(Json(parsed))
}

async fn list_schedules(State(state): State<AppState>) -> Result<Json<Vec<Schedule>>, ApiError> {
    Ok(Json(state.service.list_schedules().await?))
}

#[derive(Debug, Deserialize)]
struct UpsertScheduleBody {
    id: String,
    room_id: String,
    topic_ref: String,
    #[serde(default = "default_interval_minutes")]
    interval_minutes: u64,
    #[serde(default)]
    in_minutes: Option<u64>,
    #[serde(default)]
    next_run_epoch_ms: Option<i64>,
    #[serde(default)]
    run_at_epoch_ms: Option<i64>,
    #[serde(default)]
    model_id: Option<String>,
    #[serde(default)]
    max_runs: Option<u64>,
    #[serde(default)]
    runs_completed: u64,
    #[serde(default, deserialize_with = "deserialize_topic_selection")]
    topic_selection: Option<Option<TopicSelection>>,
    #[serde(default = "default_true")]
    enabled: bool,
}

fn deserialize_topic_selection<'de, D>(
    deserializer: D,
) -> Result<Option<Option<TopicSelection>>, D::Error>
where
    D: Deserializer<'de>,
{
    Option::<TopicSelection>::deserialize(deserializer).map(Some)
}

fn default_true() -> bool {
    true
}

fn default_interval_minutes() -> u64 {
    1440
}

async fn upsert_schedule(
    State(state): State<AppState>,
    Json(payload): Json<UpsertScheduleBody>,
) -> Result<Json<Schedule>, ApiError> {
    let existing = state
        .service
        .list_schedules()
        .await?
        .into_iter()
        .find(|schedule| schedule.id == payload.id);
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let next_run_epoch_ms = payload
        .run_at_epoch_ms
        .or(payload.next_run_epoch_ms)
        .unwrap_or_else(|| now_ms + (payload.in_minutes.unwrap_or(0) as i64) * 60_000);

    let saved = state
        .service
        .upsert_schedule(Schedule {
            id: payload.id,
            room_id: payload.room_id,
            topic_ref: payload.topic_ref,
            interval_minutes: payload.interval_minutes.max(1),
            next_run_epoch_ms,
            model_id: payload.model_id,
            max_runs: payload.max_runs,
            runs_completed: payload.runs_completed,
            last_attempt_epoch_ms: existing
                .as_ref()
                .and_then(|schedule| schedule.last_attempt_epoch_ms),
            last_delivery_status: existing
                .as_ref()
                .and_then(|schedule| schedule.last_delivery_status.clone()),
            last_delivery_detail: existing
                .as_ref()
                .and_then(|schedule| schedule.last_delivery_detail.clone()),
            attempt_history: existing
                .as_ref()
                .map(|schedule| schedule.attempt_history.clone())
                .unwrap_or_default(),
            topic_selection: payload
                .topic_selection
                .unwrap_or_else(|| existing.and_then(|schedule| schedule.topic_selection)),
            enabled: payload.enabled,
        })
        .await?;
    Ok(Json(saved))
}

async fn delete_schedule(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    state.service.delete_schedule(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn list_catalog_exams(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let cat = state.catalog.as_ref().ok_or_else(|| {
        ApiError(
            StatusCode::SERVICE_UNAVAILABLE,
            "catalog provider not configured (set CONTENT_API_BASE_URL)".into(),
        )
    })?;
    Ok(Json(cat.list_exams().await?))
}

async fn list_catalog_subjects(
    State(state): State<AppState>,
    Path(exam): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let cat = state.catalog.as_ref().ok_or_else(|| {
        ApiError(
            StatusCode::SERVICE_UNAVAILABLE,
            "catalog provider not configured (set CONTENT_API_BASE_URL)".into(),
        )
    })?;
    Ok(Json(cat.list_subjects(&exam).await?))
}

async fn get_catalog_syllabus(
    State(state): State<AppState>,
    Path((exam, subject)): Path<(String, String)>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let cat = state.catalog.as_ref().ok_or_else(|| {
        ApiError(
            StatusCode::SERVICE_UNAVAILABLE,
            "catalog provider not configured (set CONTENT_API_BASE_URL)".into(),
        )
    })?;
    Ok(Json(cat.get_syllabus(&exam, &subject).await?))
}

#[derive(Debug, Serialize)]
struct ChannelSummary {
    channel: String,
    #[serde(flatten)]
    status: ChannelStatus,
}

async fn list_channels(State(state): State<AppState>) -> Json<Vec<ChannelSummary>> {
    let items = state
        .orchestrator
        .list_channel_statuses()
        .await
        .into_iter()
        .map(|(channel, status)| ChannelSummary { channel, status })
        .collect();
    Json(items)
}

async fn channel_status(
    State(state): State<AppState>,
    Path(channel): Path<String>,
) -> Result<Json<ChannelStatus>, ApiError> {
    Ok(Json(state.orchestrator.channel_status(&channel).await?))
}

async fn channel_events(
    State(state): State<AppState>,
    Path(channel): Path<String>,
) -> Result<Sse<impl Stream<Item = Result<SseEvent, Infallible>>>, ApiError> {
    let (current, rx) = state
        .orchestrator
        .subscribe_channel_status(&channel)
        .await?;
    let initial = stream::once(async move { Ok(to_sse_event(&current)) });
    let updates = BroadcastStream::new(rx).filter_map(|res| async move {
        match res {
            Ok(status) => Some(Ok(to_sse_event(&status))),
            Err(_) => None,
        }
    });
    Ok(Sse::new(initial.chain(updates)).keep_alive(KeepAlive::default()))
}

fn to_sse_event(status: &ChannelStatus) -> SseEvent {
    let data = serde_json::to_string(status).unwrap_or_else(|_| "{}".into());
    SseEvent::default().event("status").data(data)
}

async fn link_channel(
    State(state): State<AppState>,
    Path(channel): Path<String>,
    payload: Option<Json<LinkOptions>>,
) -> Result<Json<ChannelStatus>, ApiError> {
    let options = payload.map(|Json(o)| o).unwrap_or_default();
    Ok(Json(
        state
            .orchestrator
            .link_channel_with_options(&channel, options)
            .await?,
    ))
}

async fn unlink_channel(
    State(state): State<AppState>,
    Path(channel): Path<String>,
) -> Result<StatusCode, ApiError> {
    state.orchestrator.unlink_channel(&channel).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn discover_channel_rooms(
    State(state): State<AppState>,
    Path(channel): Path<String>,
) -> Result<Json<Vec<DiscoveredRoom>>, ApiError> {
    Ok(Json(state.orchestrator.discover_rooms(&channel).await?))
}

async fn join_channel_room(
    State(state): State<AppState>,
    Path(channel): Path<String>,
    Json(payload): Json<JoinRoomRequest>,
) -> Result<Json<JoinedRoom>, ApiError> {
    Ok(Json(state.orchestrator.join_room(&channel, payload).await?))
}

#[derive(Debug, Serialize)]
struct AccountView {
    id: String,
    channel_type: String,
    label: String,
    session_db: String,
    enabled: bool,
    status: ChannelStatus,
}

#[derive(Debug, Deserialize)]
struct UpsertAccountBody {
    #[serde(default)]
    id: Option<String>,
    #[serde(default = "default_whatsapp_type")]
    channel_type: String,
    label: String,
    #[serde(default)]
    session_db: Option<String>,
    #[serde(default = "default_true")]
    enabled: bool,
}

fn default_whatsapp_type() -> String {
    "whatsapp".to_string()
}

async fn list_accounts(State(state): State<AppState>) -> Result<Json<Vec<AccountView>>, ApiError> {
    let accounts = state.service.list_channel_accounts().await?;
    let statuses = state.orchestrator.list_channel_statuses().await;
    let out = accounts
        .into_iter()
        .map(|acc| {
            let status = statuses
                .iter()
                .find(|(id, _)| id == &acc.id)
                .map(|(_, s)| s.clone())
                .unwrap_or(ChannelStatus::Disconnected);
            AccountView {
                id: acc.id,
                channel_type: acc.channel_type,
                label: acc.label,
                session_db: acc.session_db,
                enabled: acc.enabled,
                status,
            }
        })
        .collect();
    Ok(Json(out))
}

async fn upsert_account(
    State(state): State<AppState>,
    Json(payload): Json<UpsertAccountBody>,
) -> Result<Json<AccountView>, ApiError> {
    let existing = state.service.list_channel_accounts().await?;
    let id = if let Some(explicit) = payload
        .id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        explicit
    } else {
        let slug = slugify_id(&payload.label);
        let base = if slug.is_empty() {
            payload.channel_type.clone()
        } else {
            format!("{}-{}", payload.channel_type, slug)
        };
        if !existing.iter().any(|a| a.id == base) {
            base
        } else {
            let mut n = 2usize;
            loop {
                let candidate = format!("{base}-{n}");
                if !existing.iter().any(|a| a.id == candidate) {
                    break candidate;
                }
                n += 1;
            }
        }
    };
    let session_db = payload
        .session_db
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| whatsapp_agent_core::paths::default_account_session_db(&id));

    let saved = state
        .service
        .upsert_channel_account(ChannelAccount {
            id: id.clone(),
            channel_type: payload.channel_type,
            label: payload.label,
            session_db,
            enabled: payload.enabled,
        })
        .await?;

    if let Some(ref provisioner) = state.accounts {
        if saved.enabled {
            provisioner.provision(&saved).await?;
        } else {
            provisioner.teardown(&saved.id).await?;
        }
    }

    let status = state
        .orchestrator
        .channel_status(&saved.id)
        .await
        .unwrap_or(ChannelStatus::Disconnected);

    Ok(Json(AccountView {
        id: saved.id,
        channel_type: saved.channel_type,
        label: saved.label,
        session_db: saved.session_db,
        enabled: saved.enabled,
        status,
    }))
}

async fn delete_account(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    if let Some(ref provisioner) = state.accounts {
        provisioner.teardown(&id).await?;
    }
    state.service.delete_channel_account(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;
    use axum::body::Body;
    use axum::http::{Method, Request};
    use http_body_util::BodyExt;
    use serde_json::{Value, json};
    use tower::ServiceExt;
    use whatsapp_agent_agent::llm::{LlmProvider, LlmRequest, LlmResponse};
    use whatsapp_agent_core::{ChangeNotifier, ControlChangeEvent};
    use whatsapp_agent_store_sqlite::SqliteStore;

    use super::*;

    struct NoopNotifier;

    #[async_trait]
    impl ChangeNotifier for NoopNotifier {
        async fn notify(&self, _event: ControlChangeEvent) -> Result<(), CoreError> {
            Ok(())
        }
    }

    struct FixedLlm(String);

    #[async_trait]
    impl LlmProvider for FixedLlm {
        async fn complete(&self, _req: LlmRequest) -> Result<LlmResponse, AgentError> {
            Ok(LlmResponse {
                text: Some(self.0.clone()),
                tool_calls: vec![],
            })
        }
    }

    async fn send_json(
        app: &Router,
        method: Method,
        uri: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let req_body = match body {
            Some(v) => Body::from(v.to_string()),
            None => Body::empty(),
        };
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json")
            .body(req_body)
            .unwrap();

        let resp = app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let parsed = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        (status, parsed)
    }

    #[test]
    fn maps_core_errors_to_expected_http_statuses() {
        assert_eq!(
            ApiError::from(CoreError::NotFound("x".into())).0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            ApiError::from(CoreError::AlreadyExists("x".into())).0,
            StatusCode::CONFLICT
        );
        assert_eq!(
            ApiError::from(CoreError::InvalidInput("x".into())).0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            ApiError::from(CoreError::Storage("x".into())).0,
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    #[tokio::test]
    async fn end_to_end_control_and_simulate_routes() {
        let store = Arc::new(SqliteStore::connect(":memory:").await.unwrap());
        let service = Arc::new(ControlService::new(store.clone(), Arc::new(NoopNotifier)));
        let agent = Arc::new(AgentRunner::new(
            service.clone(),
            store,
            Arc::new(FixedLlm("Newton's second law: F = ma.".into())),
        ));
        let orch = Orchestrator::new(service.clone(), agent.clone(), Default::default());
        let app = router(service.clone(), agent.clone(), orch, None, None);

        let (code, body) = send_json(
            &app,
            Method::PUT,
            "/api/v1/channels/whatsapp/config",
            Some(json!({
                "enabled": true,
                "auto_connect": false,
                "debounce_ms": 1500,
                "moderation_mode": "delete",
                "moderation_delete_stickers": true,
                "moderation_delete_links": true
            })),
        )
        .await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(body["moderation_mode"], "delete");
        assert_eq!(body["moderation_delete_stickers"], true);
        assert_eq!(body["moderation_delete_links"], true);

        let (code, _) = send_json(
            &app,
            Method::PUT,
            "/api/v1/channels/whatsapp/config",
            Some(json!({
                "enabled": true,
                "auto_connect": false,
                "debounce_ms": 60001
            })),
        )
        .await;
        assert_eq!(code, StatusCode::BAD_REQUEST);

        let (code, body) = send_json(
            &app,
            Method::PUT,
            "/api/v1/channels/whatsapp/config",
            Some(json!({
                "enabled": true,
                "auto_connect": false,
                "debounce_ms": 2000
            })),
        )
        .await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(body["moderation_mode"], "delete");
        assert_eq!(body["moderation_delete_stickers"], true);
        assert_eq!(body["moderation_delete_links"], true);

        let (code, body) = send_json(
            &app,
            Method::GET,
            "/api/v1/channels/whatsapp/config",
            None,
        )
        .await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(body["moderation_delete_stickers"], true);
        assert_eq!(body["moderation_delete_links"], true);

        let (code, body) = send_json(&app, Method::GET, "/health", None).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(body["status"], "ok");

        // Model with missing provider -> 400 Bad Request
        let (code, _) = send_json(
            &app,
            Method::PUT,
            "/api/v1/models",
            Some(json!({
                "id": "gpt4o",
                "provider_id": "missing",
                "model_name": "gpt-4o",
                "display_name": null,
                "is_default": true,
                "enabled": true
            })),
        )
        .await;
        assert_eq!(code, StatusCode::BAD_REQUEST);

        // Register room -> 200 OK
        let (code, _) = send_json(
            &app,
            Method::PUT,
            "/api/v1/rooms",
            Some(json!({
                "id": "jamb-sci",
                "channel": "whatsapp",
                "external_id": "123@g.us",
                "kind": "group",
                "name": "JAMB Sciences",
                "subject_track": "sciences",
                "enabled": true
            })),
        )
        .await;
        assert_eq!(code, StatusCode::OK);

        service
            .upsert_schedule(Schedule {
                id: "daily-physics".into(),
                room_id: "jamb-sci".into(),
                topic_ref: "JAMB Physics: Motion".into(),
                interval_minutes: 1440,
                next_run_epoch_ms: 10_000,
                model_id: None,
                max_runs: None,
                runs_completed: 0,
                last_attempt_epoch_ms: Some(5_000),
                last_delivery_status: Some("server_rejected".into()),
                last_delivery_detail: Some("420".into()),
                attempt_history: vec![whatsapp_agent_core::ScheduleAttempt {
                    attempted_at_epoch_ms: 5_000,
                    delivery_status: "server_rejected".into(),
                    delivery_detail: Some("420".into()),
                }],
                topic_selection: Some(TopicSelection::Catalog {
                    exam_code: "JAMB".into(),
                    subject_slug: "physics".into(),
                    topic_slug: "motion".into(),
                    subtopic_slug: Some("equations-of-motion".into()),
                }),
                enabled: true,
            })
            .await
            .unwrap();
        let (code, body) = send_json(
            &app,
            Method::PUT,
            "/api/v1/schedules",
            Some(json!({
                "id": "daily-physics",
                "room_id": "jamb-sci",
                "topic_ref": "JAMB Physics: Motion",
                "interval_minutes": 1440,
                "next_run_epoch_ms": 10000
            })),
        )
        .await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(body["last_attempt_epoch_ms"], 5000);
        assert_eq!(body["last_delivery_status"], "server_rejected");
        assert_eq!(body["last_delivery_detail"], "420");
        assert_eq!(body["attempt_history"].as_array().unwrap().len(), 1);
        assert_eq!(
            body["attempt_history"][0]["delivery_status"],
            "server_rejected"
        );
        assert_eq!(body["topic_selection"]["source"], "catalog");
        assert_eq!(body["topic_selection"]["exam_code"], "JAMB");
        assert_eq!(
            body["topic_selection"]["subtopic_slug"],
            "equations-of-motion"
        );

        let (code, body) = send_json(
            &app,
            Method::PUT,
            "/api/v1/schedules",
            Some(json!({
                "id": "daily-physics",
                "room_id": "jamb-sci",
                "topic_ref": "Legacy topic reference",
                "interval_minutes": 1440,
                "next_run_epoch_ms": 10000,
                "topic_selection": null
            })),
        )
        .await;
        assert_eq!(code, StatusCode::OK);
        assert!(body["topic_selection"].is_null());

        let (code, body) = send_json(
            &app,
            Method::POST,
            "/api/v1/rooms/jamb-sci/tutorial/start",
            Some(json!({ "topic_id": "JAMB Physics: Motion" })),
        )
        .await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(body["decision"], "reply");
        assert_eq!(body["delivery"]["status"], "not_sent");
        assert_eq!(body["delivery"]["detail"], "channel_not_registered");
        assert!(
            agent
                .recent_messages("jamb-sci", 20)
                .await
                .unwrap()
                .is_empty()
        );

        let (code, body) = send_json(
            &app,
            Method::POST,
            "/api/v1/rooms/jamb-sci/tutorial/start",
            Some(json!({
                "topic_id": "JAMB Physics: Motion",
                "topic_selection": {
                    "source": "catalog",
                    "exam_code": "JAMB",
                    "subject_slug": "physics",
                    "topic_slug": "motion",
                    "subtopic_slug": "equations-of-motion"
                }
            })),
        )
        .await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(body["delivery"]["status"], "not_sent");

        let (code, body) =
            send_json(&app, Method::GET, "/api/v1/rooms/jamb-sci/session", None).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(body["mode"], "idle");

        // Simulate agent on registered room -> 200 OK
        let (code, body) = send_json(
            &app,
            Method::POST,
            "/api/v1/agent/simulate",
            Some(json!({
                "room_id": "jamb-sci",
                "sender": "Ada",
                "message": "What is F = ma?"
            })),
        )
        .await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(body["decision"], "reply");
        assert_eq!(body["chunks"][0], "Newton's second law: F = ma.");

        // Simulate on unregistered room -> 404 Not Found
        let (code, _) = send_json(
            &app,
            Method::POST,
            "/api/v1/agent/simulate",
            Some(json!({
                "room_id": "unknown-dm",
                "sender": "Stranger",
                "message": "Hello"
            })),
        )
        .await;
        assert_eq!(code, StatusCode::NOT_FOUND);

        // Delete room -> 204, second delete -> 404
        let (code, _) = send_json(&app, Method::DELETE, "/api/v1/rooms/jamb-sci", None).await;
        assert_eq!(code, StatusCode::NO_CONTENT);
        let (code, _) = send_json(&app, Method::DELETE, "/api/v1/rooms/jamb-sci", None).await;
        assert_eq!(code, StatusCode::NOT_FOUND);
    }
}
