use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use whatsapp_agent_agent::{AgentDecision, AgentError, AgentRunner, InboundEvent};
use whatsapp_agent_core::{
    AgentConfig, Attachment, ControlService, ControlStatus, CoreError, Model, Provider,
    QuotedMessage, ReactionEvent, Room, Skill, Topic,
};

#[derive(Clone)]
struct AppState {
    service: Arc<ControlService>,
    agent: Arc<AgentRunner>,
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
            AgentError::RoomNotFound(_) => StatusCode::NOT_FOUND,
            AgentError::RoomDisabled(_) | AgentError::NoModelConfigured => StatusCode::BAD_REQUEST,
            AgentError::Llm(_) | AgentError::Tool(_) | AgentError::MaxStepsReached(_) => {
                StatusCode::BAD_GATEWAY
            }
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

/// Builds the thin HTTP control-plane & agent-simulator router.
pub fn router(service: Arc<ControlService>, agent: Arc<AgentRunner>) -> Router {
    let state = AppState { service, agent };
    Router::new()
        .route("/health", get(health))
        .route("/api/v1/status", get(status))
        .route("/api/v1/agent/simulate", post(simulate_agent))
        .route("/api/v1/agent/simulate-batch", post(simulate_batch))
        .route(
            "/api/v1/providers",
            get(list_providers).put(upsert_provider),
        )
        .route("/api/v1/providers/{id}", delete(delete_provider))
        .route("/api/v1/models", get(list_models).put(upsert_model))
        .route("/api/v1/models/{id}", delete(delete_model))
        .route("/api/v1/skills", get(list_skills).put(upsert_skill))
        .route("/api/v1/skills/{id}", delete(delete_skill))
        .route("/api/v1/topics", get(list_topics).put(upsert_topic))
        .route("/api/v1/topics/{id}", delete(delete_topic))
        .route("/api/v1/rooms", get(list_rooms).put(upsert_room))
        .route("/api/v1/rooms/{id}", delete(delete_room))
        .route(
            "/api/v1/agent-config",
            get(get_agent_config).put(set_agent_config),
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
            content: req.message,
            external_message_id: req.external_message_id,
            reply_to: req.reply_to,
            reaction: req.reaction,
            is_bot_mentioned: req.is_bot_mentioned,
            attachments: req.attachments,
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

async fn list_providers(State(state): State<AppState>) -> Result<Json<Vec<Provider>>, ApiError> {
    Ok(Json(state.service.list_providers().await?))
}

async fn upsert_provider(
    State(state): State<AppState>,
    Json(payload): Json<Provider>,
) -> Result<Json<Provider>, ApiError> {
    Ok(Json(state.service.upsert_provider(payload).await?))
}

async fn delete_provider(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    state.service.delete_provider(&id).await?;
    Ok(StatusCode::NO_CONTENT)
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

async fn get_agent_config(
    State(state): State<AppState>,
) -> Result<Json<AgentConfig>, ApiError> {
    Ok(Json(state.service.get_agent_config().await?))
}

async fn set_agent_config(
    State(state): State<AppState>,
    Json(payload): Json<AgentConfig>,
) -> Result<Json<AgentConfig>, ApiError> {
    Ok(Json(state.service.set_agent_config(payload).await?))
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
        let app = router(service, agent);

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
