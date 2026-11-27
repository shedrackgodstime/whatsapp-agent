//! Thin HTTP adapter. No business logic lives in handlers.
//!
//! `/health` and `/ready` are public so uptime probes work without credentials.
//! Every other route sits behind bearer-token middleware resolved through the
//! domain `SecretReader` port; a missing token fails closed.

use std::convert::Infallible;
use std::sync::Arc;

use axum::extract::{Path, Query, Request, State};
use axum::http::{StatusCode, header::AUTHORIZATION};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::stream::Stream;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::sync::broadcast;
use wa_domain::model::{AuditEvent, ChatId, Topic};
use wa_domain::observation::{ApprovalFingerprint, ApprovalRef};
use wa_domain::policy::is_chat_allowed;
use wa_domain::ports::{
    ApprovalPort, Clock, ConfigProvider, IdGen, SecretReader, TypedStateRepository,
};

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<dyn ConfigProvider>,
    pub state: Arc<dyn TypedStateRepository>,
    pub secrets: Arc<dyn SecretReader>,
    pub approvals: Arc<dyn ApprovalPort>,
    pub events: broadcast::Sender<String>,
    pub ids: Arc<dyn IdGen>,
    pub clock: Arc<dyn Clock>,
}

#[derive(Debug, Deserialize)]
pub struct TopicQuery {
    /// When present, only lessons bound to this destination chat are returned.
    pub chat: Option<String>,
    /// Caller-side bound. Ignored when `chat` is supplied.
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
pub struct FingerprintBody {
    /// The fingerprint shown when the approval was requested. The caller must
    /// echo it back; approving a changed action must fail.
    pub fingerprint: String,
}

#[derive(Debug, Deserialize)]
pub struct AuditQuery {
    /// Newest-first page size. Bounded so a probe cannot dump an unbounded log.
    pub limit: Option<usize>,
}

const AUDIT_LIMIT_MAX: usize = 500;
const TOPIC_LIMIT_MAX: usize = 200;
const TOPIC_BODY_MAX: usize = 2_000;

#[derive(Debug, Serialize)]
pub struct ErrorBody {
    pub error: String,
}

pub fn build_router(state: Arc<AppState>) -> Router {
    let public = Router::new()
        .route("/health", get(health))
        .route("/ready", get(ready))
        .with_state(state.clone());

    let protected = Router::new()
        .route("/settings", get(settings))
        .route("/topics", get(list_topics).post(save_topic))
        .route("/audit", get(audit))
        .route("/events", get(events))
        .route("/approvals", get(approvals))
        .route("/approvals/{id}/approve", post(approve))
        .route("/approvals/{id}/deny", post(deny))
        .route_layer(middleware::from_fn_with_state(state.clone(), require_admin))
        .with_state(state);

    public.merge(protected)
}

/// Compare fixed-length tokens without early exit. Length is not secret.
fn token_matches(provided: Option<&str>, expected: &str) -> bool {
    let Some(provided) = provided else {
        return false;
    };
    let left = provided.as_bytes();
    let right = expected.as_bytes();
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

async fn require_admin(
    State(state): State<Arc<AppState>>,
    request: Request,
    next: Next,
) -> Response {
    let token_env = state.config.snapshot().admin.token_env;
    let Some(expected) = state.secrets.read(&token_env) else {
        tracing::warn!(%token_env, "admin token unavailable; denying request");
        return error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "admin token unavailable".to_owned(),
        );
    };
    let provided = request
        .headers()
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    if !token_matches(provided, &expected) {
        return error_response(StatusCode::UNAUTHORIZED, "unauthorized".to_owned());
    }
    next.run(request).await
}

fn error_response(status: StatusCode, error: String) -> Response {
    (status, Json(ErrorBody { error })).into_response()
}

/// Decode an opaque ref from the existing transparent serde wire form. A malformed
/// ref is rejected here; the HTTP adapter never invents or maps an identity.
fn parse_opaque<T: DeserializeOwned>(raw: &str) -> Result<T, String> {
    let quoted = serde_json::to_string(raw).map_err(|err| err.to_string())?;
    serde_json::from_str(&quoted).map_err(|err| format!("invalid opaque ref: {err}"))
}

async fn health() -> Json<serde_json::Value> {
    Json(serde_json::json!({ "status": "ok" }))
}

async fn ready(State(state): State<Arc<AppState>>) -> Response {
    let settings = state.config.snapshot();
    if let Err(err) = settings.validate() {
        return error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            format!("invalid config: {err}"),
        );
    }
    if let Err(err) = state.state.ping().await {
        return error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            format!("state unavailable: {err}"),
        );
    }
    Json(serde_json::json!({
        "ready": true,
        "schema_version": settings.schema_version,
        "default_model": settings.default_model,
    }))
    .into_response()
}

async fn settings(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    match serde_json::to_value(state.config.snapshot()) {
        Ok(value) => Json(value),
        Err(err) => Json(serde_json::json!({ "error": err.to_string() })),
    }
}

async fn list_topics(
    State(state): State<Arc<AppState>>,
    Query(query): Query<TopicQuery>,
) -> Response {
    let result = match query.chat {
        Some(raw) => match ChatId::try_new(raw) {
            Ok(chat) => state.state.load_topics(&chat).await,
            Err(err) => return error_response(StatusCode::BAD_REQUEST, err.to_string()),
        },
        None => {
            let limit = query.limit.unwrap_or(50).min(TOPIC_LIMIT_MAX);
            state.state.list_topics(limit).await
        }
    };
    match result {
        Ok(topics) => Json(serde_json::json!({ "topics": topics })).into_response(),
        Err(err) => error_response(StatusCode::BAD_GATEWAY, err.to_string()),
    }
}

async fn save_topic(State(state): State<Arc<AppState>>, Json(topic): Json<Topic>) -> Response {
    if let Err(err) = topic.validate() {
        return error_response(StatusCode::BAD_REQUEST, err.to_string());
    }
    if topic.body.chars().count() > TOPIC_BODY_MAX {
        return error_response(
            StatusCode::BAD_REQUEST,
            format!("topic body exceeds {TOPIC_BODY_MAX} characters"),
        );
    }
    if !is_chat_allowed(&topic.chat, &state.config.snapshot()) {
        return error_response(
            StatusCode::FORBIDDEN,
            "topic chat is not in allowed_chats".to_owned(),
        );
    }
    let existing = match state.state.list_topics(TOPIC_LIMIT_MAX).await {
        Ok(topics) => topics,
        Err(err) => return error_response(StatusCode::BAD_GATEWAY, err.to_string()),
    };
    if let Some(found) = existing.iter().find(|item| item.id == topic.id)
        && found.chat != topic.chat
    {
        return error_response(
            StatusCode::CONFLICT,
            "topic id is already bound to another chat".to_owned(),
        );
    }
    if let Err(err) = state.state.save_topic(&topic).await {
        return error_response(StatusCode::BAD_GATEWAY, err.to_string());
    }
    let event = AuditEvent {
        id: state.ids.new_id(),
        at: state.clock.now(),
        chat: Some(topic.chat.clone()),
        kind: "topic.saved".into(),
        detail: topic.id.to_string(),
    };
    if let Err(err) = state.state.append_audit(&event).await {
        tracing::warn!(%err, "topic save audit failed");
    }
    Json(serde_json::json!({ "saved": topic.id })).into_response()
}

async fn audit(State(state): State<Arc<AppState>>, Query(query): Query<AuditQuery>) -> Response {
    let limit = query.limit.unwrap_or(50).min(AUDIT_LIMIT_MAX);
    match state.state.list_audit(limit).await {
        Ok(events) => Json(serde_json::json!({ "audit": events })).into_response(),
        Err(err) => error_response(StatusCode::BAD_GATEWAY, err.to_string()),
    }
}

async fn events(
    State(state): State<Arc<AppState>>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let mut rx = state.events.subscribe();
    let stream = async_stream::stream! {
        loop {
            match rx.recv().await {
                Ok(message) => yield Ok(Event::default().data(message)),
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    };
    Sse::new(stream)
}

async fn approvals(State(state): State<Arc<AppState>>) -> Response {
    match state.approvals.pending().await {
        Ok(list) => Json(serde_json::json!({ "approvals": list })).into_response(),
        Err(err) => error_response(StatusCode::BAD_GATEWAY, err.to_string()),
    }
}

async fn approve(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(body): Json<FingerprintBody>,
) -> Response {
    let (reference, fingerprint): (ApprovalRef, ApprovalFingerprint) =
        match (parse_opaque(&id), parse_opaque(&body.fingerprint)) {
            (Ok(reference), Ok(fingerprint)) => (reference, fingerprint),
            (Err(err), _) | (_, Err(err)) => {
                return error_response(StatusCode::BAD_REQUEST, err);
            }
        };
    match state.approvals.approve(&reference, &fingerprint).await {
        Ok(()) => Json(serde_json::json!({ "approved": reference.as_str() })).into_response(),
        Err(err) => error_response(StatusCode::BAD_REQUEST, err.to_string()),
    }
}

async fn deny(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(body): Json<FingerprintBody>,
) -> Response {
    let (reference, fingerprint): (ApprovalRef, ApprovalFingerprint) =
        match (parse_opaque(&id), parse_opaque(&body.fingerprint)) {
            (Ok(reference), Ok(fingerprint)) => (reference, fingerprint),
            (Err(err), _) | (_, Err(err)) => {
                return error_response(StatusCode::BAD_REQUEST, err);
            }
        };
    match state.approvals.deny(&reference, &fingerprint).await {
        Ok(()) => Json(serde_json::json!({ "denied": reference.as_str() })).into_response(),
        Err(err) => error_response(StatusCode::BAD_REQUEST, err.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use tower::ServiceExt;
    use wa_domain::fakes::{FixedClock, FixedConfig, FixedSecrets, InMemoryState, SequentialIdGen};
    use wa_domain::model::{AuditEvent, ChatId, MessageId, SkillId, Timestamp, Topic, TopicStatus};
    use wa_domain::observation::{
        Approval, ApprovalFingerprint, ApprovalRef, EvidenceRecord, EvidenceRef, TopicRef,
        TypedSessionEvent,
    };
    use wa_domain::ports::ObservedEvent;
    use wa_domain::{PortError, PortResult};

    #[derive(Default)]
    struct StubApprovals;

    /// A repository whose storage is down: every operation delegates to the
    /// in-memory reference except the readiness probe.
    struct BrokenState(InMemoryState);

    #[async_trait]
    impl TypedStateRepository for BrokenState {
        async fn ping(&self) -> PortResult<()> {
            Err(PortError::Backend("state storage offline".to_owned()))
        }

        async fn is_duplicate(&self, id: &MessageId) -> PortResult<bool> {
            TypedStateRepository::is_duplicate(&self.0, id).await
        }

        async fn mark_seen(&self, event: &ObservedEvent) -> PortResult<()> {
            TypedStateRepository::mark_seen(&self.0, event).await
        }

        async fn append_typed_events(
            &self,
            chat: &ChatId,
            events: &[TypedSessionEvent],
        ) -> PortResult<()> {
            TypedStateRepository::append_typed_events(&self.0, chat, events).await
        }

        async fn typed_events(
            &self,
            chat: &ChatId,
            limit: usize,
        ) -> PortResult<Vec<TypedSessionEvent>> {
            TypedStateRepository::typed_events(&self.0, chat, limit).await
        }

        async fn append_evidence(
            &self,
            chat: &ChatId,
            records: &[EvidenceRecord],
        ) -> PortResult<()> {
            TypedStateRepository::append_evidence(&self.0, chat, records).await
        }

        async fn evidence(
            &self,
            chat: &ChatId,
            refs: &[EvidenceRef],
        ) -> PortResult<Vec<EvidenceRecord>> {
            TypedStateRepository::evidence(&self.0, chat, refs).await
        }

        async fn last_fresh_line(&self, chat: &ChatId) -> PortResult<Option<Timestamp>> {
            TypedStateRepository::last_fresh_line(&self.0, chat).await
        }

        async fn record_fresh_line(&self, chat: &ChatId, at: Timestamp) -> PortResult<()> {
            TypedStateRepository::record_fresh_line(&self.0, chat, at).await
        }

        async fn topic_by_ref(&self, topic_ref: &TopicRef) -> PortResult<Option<Topic>> {
            TypedStateRepository::topic_by_ref(&self.0, topic_ref).await
        }

        async fn load_topics(&self, chat: &ChatId) -> PortResult<Vec<Topic>> {
            TypedStateRepository::load_topics(&self.0, chat).await
        }

        async fn list_topics(&self, limit: usize) -> PortResult<Vec<Topic>> {
            TypedStateRepository::list_topics(&self.0, limit).await
        }

        async fn save_topic(&self, topic: &Topic) -> PortResult<()> {
            TypedStateRepository::save_topic(&self.0, topic).await
        }

        async fn list_due_topics(&self, now: Timestamp, limit: usize) -> PortResult<Vec<Topic>> {
            TypedStateRepository::list_due_topics(&self.0, now, limit).await
        }

        async fn advance_topic(
            &self,
            id: &SkillId,
            next_due: Timestamp,
            status: TopicStatus,
        ) -> PortResult<()> {
            TypedStateRepository::advance_topic(&self.0, id, next_due, status).await
        }

        async fn append_audit(&self, event: &AuditEvent) -> PortResult<()> {
            TypedStateRepository::append_audit(&self.0, event).await
        }

        async fn list_audit(&self, limit: usize) -> PortResult<Vec<AuditEvent>> {
            TypedStateRepository::list_audit(&self.0, limit).await
        }

        async fn save_approval(&self, approval: &Approval) -> PortResult<()> {
            TypedStateRepository::save_approval(&self.0, approval).await
        }

        async fn approval(&self, approval_ref: &ApprovalRef) -> PortResult<Option<Approval>> {
            TypedStateRepository::approval(&self.0, approval_ref).await
        }

        async fn list_approvals(&self) -> PortResult<Vec<Approval>> {
            TypedStateRepository::list_approvals(&self.0).await
        }

        async fn consume_approval(
            &self,
            approval_ref: &ApprovalRef,
            fingerprint: &ApprovalFingerprint,
        ) -> PortResult<Option<Approval>> {
            TypedStateRepository::consume_approval(&self.0, approval_ref, fingerprint).await
        }

        async fn deny_approval(
            &self,
            approval_ref: &ApprovalRef,
            fingerprint: &ApprovalFingerprint,
        ) -> PortResult<Option<Approval>> {
            TypedStateRepository::deny_approval(&self.0, approval_ref, fingerprint).await
        }
    }

    #[async_trait]
    impl ApprovalPort for StubApprovals {
        async fn pending(&self) -> PortResult<Vec<Approval>> {
            Ok(Vec::new())
        }

        async fn approve(
            &self,
            _approval_ref: &ApprovalRef,
            _fingerprint: &ApprovalFingerprint,
        ) -> PortResult<()> {
            Ok(())
        }

        async fn deny(
            &self,
            _approval_ref: &ApprovalRef,
            _fingerprint: &ApprovalFingerprint,
        ) -> PortResult<()> {
            Ok(())
        }
    }

    fn test_router_with_state(token: Option<&str>) -> (Router, Arc<InMemoryState>) {
        let mut secrets = FixedSecrets::default();
        if let Some(token) = token {
            secrets
                .0
                .insert("WA_ADMIN_TOKEN".to_owned(), token.to_owned());
        }
        let (events, _) = broadcast::channel(4);
        let repository = Arc::new(InMemoryState::default());
        let state = Arc::new(AppState {
            config: Arc::new(FixedConfig(wa_domain::config::Settings::default())),
            state: repository.clone(),
            secrets: Arc::new(secrets),
            approvals: Arc::new(StubApprovals),
            events,
            ids: Arc::new(SequentialIdGen::default()),
            clock: Arc::new(FixedClock(Timestamp::from_secs(1_700_000_000))),
        });
        (build_router(state), repository)
    }

    fn test_router(token: Option<&str>) -> Router {
        test_router_with_state(token).0
    }

    #[test]
    fn bearer_tokens_are_compared_without_early_exit() {
        assert!(token_matches(Some("secret"), "secret"));
        assert!(!token_matches(Some("secrex"), "secret"));
        assert!(!token_matches(Some("secretx"), "secret"));
        assert!(!token_matches(None, "secret"));
    }

    #[tokio::test]
    async fn probes_are_public() {
        let router = test_router(None);
        let response = router
            .oneshot(
                axum::http::Request::builder()
                    .uri("/health")
                    .body(axum::body::Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn readiness_reports_the_active_model() {
        let router = test_router(None);
        let response = router
            .oneshot(
                axum::http::Request::builder()
                    .uri("/ready")
                    .body(axum::body::Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        let value: serde_json::Value = serde_json::from_slice(&body).expect("json");
        assert_eq!(value["ready"], true);
        assert_eq!(value["default_model"], "echo");
    }

    #[tokio::test]
    async fn readiness_fails_closed_on_invalid_config() {
        let (events, _) = broadcast::channel(4);
        let state = Arc::new(AppState {
            config: Arc::new(FixedConfig(wa_domain::config::Settings {
                schema_version: 99,
                ..wa_domain::config::Settings::default()
            })),
            state: Arc::new(InMemoryState::default()),
            secrets: Arc::new(FixedSecrets::default()),
            approvals: Arc::new(StubApprovals),
            events,
            ids: Arc::new(SequentialIdGen::default()),
            clock: Arc::new(FixedClock(Timestamp::from_secs(1))),
        });
        let response = build_router(state)
            .oneshot(
                axum::http::Request::builder()
                    .uri("/ready")
                    .body(axum::body::Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn readiness_fails_closed_on_state_failure() {
        let (events, _) = broadcast::channel(4);
        let state = Arc::new(AppState {
            config: Arc::new(FixedConfig(wa_domain::config::Settings::default())),
            state: Arc::new(BrokenState(InMemoryState::default())),
            secrets: Arc::new(FixedSecrets::default()),
            approvals: Arc::new(StubApprovals),
            events,
            ids: Arc::new(SequentialIdGen::default()),
            clock: Arc::new(FixedClock(Timestamp::from_secs(1))),
        });
        let response = build_router(state)
            .oneshot(
                axum::http::Request::builder()
                    .uri("/ready")
                    .body(axum::body::Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        let text = String::from_utf8(body.to_vec()).expect("utf8");
        assert!(text.contains("state unavailable"), "{text}");
    }

    #[tokio::test]
    async fn settings_requires_the_bearer_token() {
        let router = test_router(Some("correct-token"));
        let denied = router
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .uri("/settings")
                    .body(axum::body::Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);

        let allowed = router
            .oneshot(
                axum::http::Request::builder()
                    .uri("/settings")
                    .header(AUTHORIZATION, "Bearer correct-token")
                    .body(axum::body::Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(allowed.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn missing_token_fails_closed() {
        let router = test_router(None);
        let response = router
            .oneshot(
                axum::http::Request::builder()
                    .uri("/approvals")
                    .header(AUTHORIZATION, "Bearer anything")
                    .body(axum::body::Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn audit_returns_newest_events_with_a_bounded_limit() {
        let (router, repository) = test_router_with_state(Some("correct-token"));
        for id in ["first", "second"] {
            repository
                .append_audit(&AuditEvent {
                    id: id.to_owned(),
                    at: Timestamp::from_secs(1_700_000_000),
                    chat: None,
                    kind: "test".to_owned(),
                    detail: id.to_owned(),
                })
                .await
                .expect("append audit");
        }

        let response = router
            .oneshot(
                axum::http::Request::builder()
                    .uri("/audit?limit=1")
                    .header(AUTHORIZATION, "Bearer correct-token")
                    .body(axum::body::Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .expect("body");
        let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
        let events = json["audit"].as_array().expect("audit array");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["id"], "second");
    }

    fn topic_json(id: &str, chat: &str) -> serde_json::Value {
        serde_json::json!({
            "id": id,
            "chat": chat,
            "title": "Saved lesson",
            "body": "Stored lesson body.",
            "cadence": { "Seconds": 3600 },
            "next_due": 1_700_000_000_i64,
            "status": "Pending"
        })
    }

    #[tokio::test]
    async fn topics_post_validates_saves_and_lists_by_chat() {
        let (router, repository) = test_router_with_state(Some("correct-token"));

        let bad = router
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .method("POST")
                    .uri("/topics")
                    .header(AUTHORIZATION, "Bearer correct-token")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(
                        serde_json::json!({
                            "id": "bad",
                            "chat": "a@g.us",
                            "title": "Bad",
                            "body": "x",
                            "cadence": { "Seconds": 0 },
                            "next_due": 0
                        })
                        .to_string(),
                    ))
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

        let saved = router
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .method("POST")
                    .uri("/topics")
                    .header(AUTHORIZATION, "Bearer correct-token")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(
                        topic_json("lesson", "a@g.us").to_string(),
                    ))
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(saved.status(), StatusCode::OK);

        let listed = router
            .oneshot(
                axum::http::Request::builder()
                    .uri("/topics?chat=a%40g.us")
                    .header(AUTHORIZATION, "Bearer correct-token")
                    .body(axum::body::Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(listed.status(), StatusCode::OK);
        let body = axum::body::to_bytes(listed.into_body(), 4096)
            .await
            .expect("body");
        let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
        let topics = json["topics"].as_array().expect("topics array");
        assert_eq!(topics.len(), 1);
        assert_eq!(topics[0]["id"], "lesson");
        assert!(
            repository
                .audit()
                .iter()
                .any(|event| event.kind == "topic.saved")
        );
    }

    #[tokio::test]
    async fn topics_get_lists_every_group_but_is_bounded() {
        let (router, repository) = test_router_with_state(Some("correct-token"));
        for (id, chat) in [("one", "a@g.us"), ("two", "b@g.us")] {
            repository
                .save_topic(&serde_json::from_value(topic_json(id, chat)).expect("topic"))
                .await
                .expect("save");
        }
        let response = router
            .oneshot(
                axum::http::Request::builder()
                    .uri("/topics?limit=1")
                    .header(AUTHORIZATION, "Bearer correct-token")
                    .body(axum::body::Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .expect("body");
        let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
        assert_eq!(json["topics"].as_array().expect("array").len(), 1);
    }
}
