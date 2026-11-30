use std::sync::Arc;
use std::future::Future;
use std::time::Duration;

use async_trait::async_trait;
use genai::adapter::AdapterKind;
use genai::chat::{ChatMessage, ChatOptions, ChatRequest, Tool as GenAiTool, ToolCall, ToolResponse};
use genai::resolver::{AuthData, Endpoint};
use genai::{Client, ModelIden, ServiceTarget};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use whatsapp_agent_core::{ControlService, Model, Provider};

use crate::error::AgentError;

/// Transport-agnostic message roles for `LlmProvider`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LlmRole {
    System,
    User,
    Assistant,
    Tool,
}

/// Transport-agnostic chat message passed to `LlmProvider`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmMessage {
    pub role: LlmRole,
    pub content: String,
    pub tool_call_id: Option<String>,
    pub tool_calls: Vec<LlmToolCall>,
}

impl LlmMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: LlmRole::System,
            content: content.into(),
            tool_call_id: None,
            tool_calls: vec![],
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: LlmRole::User,
            content: content.into(),
            tool_call_id: None,
            tool_calls: vec![],
        }
    }

    pub fn assistant(content: impl Into<String>, tool_calls: Vec<LlmToolCall>) -> Self {
        Self {
            role: LlmRole::Assistant,
            content: content.into(),
            tool_call_id: None,
            tool_calls,
        }
    }

    pub fn tool_result(call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: LlmRole::Tool,
            content: content.into(),
            tool_call_id: Some(call_id.into()),
            tool_calls: vec![],
        }
    }
}

/// Tool schema advertised to the LLM.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmToolDef {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

/// Structured tool invocation returned by an LLM.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlmToolCall {
    pub call_id: String,
    pub name: String,
    pub arguments: Value,
}

/// Request payload sent to `LlmProvider`.
#[derive(Debug, Clone, Default)]
pub struct LlmRequest {
    pub messages: Vec<LlmMessage>,
    pub tools: Vec<LlmToolDef>,
    pub preferred_model_id: Option<String>,
}

/// Response returned by `LlmProvider`.
#[derive(Debug, Clone)]
pub struct LlmResponse {
    pub text: Option<String>,
    pub tool_calls: Vec<LlmToolCall>,
}

/// Diagnostic result of testing a configured LLM provider & model.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderTestResult {
    pub ok: bool,
    pub provider_id: String,
    pub model_name: String,
    pub latency_ms: u64,
    pub detail: String,
}

/// Abstract LLM completion port so `AgentRunner` is decoupled from any specific SDK.
#[async_trait]
pub trait LlmProvider: Send + Sync {
    async fn complete(&self, request: LlmRequest) -> Result<LlmResponse, AgentError>;

    async fn test_provider(
        &self,
        provider_id: &str,
        model_name: Option<&str>,
    ) -> Result<ProviderTestResult, AgentError> {
        Ok(ProviderTestResult {
            ok: true,
            provider_id: provider_id.to_string(),
            model_name: model_name.unwrap_or("mock").to_string(),
            latency_ms: 0,
            detail: "mock provider ok".to_string(),
        })
    }
}

/// `LlmProvider` adapter backed by `genai` and configured dynamically from `ControlService`.
pub struct GenAiProvider {
    client: Client,
    control: Arc<ControlService>,
}

impl GenAiProvider {
    pub fn new(control: Arc<ControlService>) -> Result<Self, AgentError> {
        let client = Client::new().map_err(|e| AgentError::Llm(e.to_string()))?;
        Ok(Self { client, control })
    }

    async fn resolve_targets(
        &self,
        preferred_model_id: Option<&str>,
    ) -> Result<Vec<(Model, Option<Provider>)>, AgentError> {
        let models = self.control.list_models().await?;
        let mut enabled_models: Vec<Model> = models.into_iter().filter(|m| m.enabled).collect();
        if enabled_models.is_empty() {
            return Err(AgentError::NoModelConfigured);
        }
        // Order preferred_model_id first, then default model, preserving DB order for fallbacks.
        enabled_models.sort_by_key(|m| {
            let is_preferred = preferred_model_id.is_some_and(|pref| m.id == pref);
            (!is_preferred, !m.is_default)
        });

        let providers = self.control.list_providers().await?;
        let mut targets = Vec::new();
        let mut last_err: Option<AgentError> = None;

        for model in enabled_models {
            let provider = providers
                .iter()
                .find(|p| p.id == model.provider_id)
                .cloned();
            if let Some(ref p) = provider {
                if !p.enabled {
                    last_err = Some(AgentError::Llm(format!(
                        "provider '{}' for model '{}' is disabled",
                        p.id, model.id
                    )));
                    continue;
                }
                let has_direct_key = p.api_key.as_deref().is_some_and(|s| !s.trim().is_empty());
                if !has_direct_key
                    && let Some(env_name) = p.api_key_env.as_deref().filter(|s| !s.is_empty())
                    && std::env::var_os(env_name).is_none()
                {
                    last_err = Some(AgentError::Llm(format!(
                        "environment variable '{env_name}' required by provider '{}' is not set",
                        p.id
                    )));
                    continue;
                }
            }
            targets.push((model, provider));
        }

        if targets.is_empty() {
            return Err(last_err.unwrap_or(AgentError::NoModelConfigured));
        }
        Ok(targets)
    }

    fn client_for_provider(&self, provider: Option<&Provider>) -> Result<Client, AgentError> {
        let Some(provider) = provider else {
            return Ok(self.client.clone());
        };

        let adapter_kind = parse_adapter_kind(&provider.kind);
        let base_url = provider.base_url.clone().map(|mut url| {
            if !url.ends_with('/') {
                url.push('/');
            }
            url
        });
        let api_key = provider
            .api_key
            .clone()
            .filter(|s| !s.trim().is_empty());
        let api_key_env = provider.api_key_env.clone();

        if adapter_kind.is_none()
            && base_url.is_none()
            && api_key.is_none()
            && api_key_env.is_none()
        {
            return Ok(self.client.clone());
        }

        Client::builder()
            .with_service_target_resolver_fn(move |mut target: ServiceTarget| {
                if let Some(kind) = adapter_kind {
                    target.model = ModelIden::new(kind, target.model.model_name);
                }
                if let Some(ref url) = base_url {
                    target.endpoint = Endpoint::from_owned(url.clone());
                }
                if let Some(ref key) = api_key {
                    target.auth = AuthData::from_single(key.clone());
                } else if let Some(ref env_name) = api_key_env {
                    target.auth = AuthData::from_env(env_name.clone());
                }
                Ok(target)
            })
            .build()
            .map_err(|e| AgentError::Llm(e.to_string()))
    }
}

fn parse_adapter_kind(kind: &str) -> Option<AdapterKind> {
    match kind.trim().to_lowercase().as_str() {
        "openai" | "openai-compatible" => Some(AdapterKind::OpenAI),
        "anthropic" => Some(AdapterKind::Anthropic),
        "gemini" => Some(AdapterKind::Gemini),
        "ollama" => Some(AdapterKind::Ollama),
        "groq" => Some(AdapterKind::Groq),
        "deepseek" => Some(AdapterKind::DeepSeek),
        "xai" => Some(AdapterKind::Xai),
        _ => None,
    }
}

fn timeout_for_attempt(remaining: Duration, attempts_left: usize) -> Duration {
    remaining / attempts_left as u32
}

fn is_retryable_status(status: u16) -> bool {
    matches!(status, 408 | 425 | 429 | 500..=599)
}

fn is_retryable_error(err: &genai::Error) -> bool {
    if let Some(status) = err.status() {
        return is_retryable_status(status.as_u16());
    }

    match err {
        genai::Error::WebModelCall {
            webc_error: genai::webc::Error::Reqwest(error),
            ..
        }
        | genai::Error::WebAdapterCall {
            webc_error: genai::webc::Error::Reqwest(error),
            ..
        } => error.is_timeout() || error.is_connect(),
        genai::Error::WebStream { .. } => true,
        _ => false,
    }
}

fn retry_delay(err: &genai::Error) -> Duration {
    err.headers()
        .and_then(|headers| headers.get("retry-after-ms"))
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        .map(Duration::from_millis)
        .or_else(|| {
            err.headers()
                .and_then(|headers| headers.get("retry-after"))
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse::<u64>().ok())
                .map(Duration::from_secs)
        })
        .unwrap_or(Duration::from_secs(1))
        .min(Duration::from_secs(10))
}

enum ModelCallFailure<E> {
    Request(E),
    Timeout(Duration),
}

async fn run_fallback_chain<T, E, O, Call, CallFuture, IsRetryable, RetryDelay, Label>(
    targets: Vec<T>,
    total_timeout: Duration,
    mut call: Call,
    is_retryable: IsRetryable,
    retry_delay: RetryDelay,
    label: Label,
) -> Result<(T, usize, O), ModelCallFailure<E>>
where
    T: Clone,
    E: std::fmt::Display,
    Call: FnMut(T) -> CallFuture,
    CallFuture: Future<Output = Result<O, E>>,
    IsRetryable: Fn(&E) -> bool,
    RetryDelay: Fn(&E) -> Duration,
    Label: Fn(&T) -> String,
{
    let deadline = tokio::time::Instant::now() + total_timeout;
    let target_count = targets.len();
    let mut last_error = None;

    for (target_index, target) in targets.into_iter().enumerate() {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        let model_deadline = (tokio::time::Instant::now()
            + timeout_for_attempt(remaining, target_count - target_index))
        .min(deadline);
        let model_label = label(&target);

        for attempt in 0..2 {
            let attempt_remaining =
                model_deadline.saturating_duration_since(tokio::time::Instant::now());
            if attempt_remaining.is_zero() {
                break;
            }
            let attempt_timeout = timeout_for_attempt(attempt_remaining, 2 - attempt);

            match tokio::time::timeout(attempt_timeout, call(target.clone())).await {
                Ok(Ok(response)) => return Ok((target, target_index, response)),
                Ok(Err(error)) => {
                    let should_retry = attempt == 0 && is_retryable(&error);
                    let delay = retry_delay(&error);
                    tracing::warn!(
                        model = %model_label,
                        attempt = attempt + 1,
                        retry = should_retry,
                        error = %error,
                        "LLM request failed"
                    );
                    last_error = Some(ModelCallFailure::Request(error));
                    if should_retry
                        && model_deadline.saturating_duration_since(tokio::time::Instant::now())
                            > delay
                    {
                        tokio::time::sleep(delay).await;
                        continue;
                    }
                    break;
                }
                Err(_) => {
                    tracing::warn!(
                        model = %model_label,
                        attempt = attempt + 1,
                        attempt_timeout_secs = attempt_timeout.as_secs_f64(),
                        total_timeout_secs = total_timeout.as_secs(),
                        "LLM request timed out"
                    );
                    last_error = Some(ModelCallFailure::Timeout(attempt_timeout));
                    if attempt == 0
                        && model_deadline.saturating_duration_since(tokio::time::Instant::now())
                            > Duration::from_secs(1)
                    {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        continue;
                    }
                    break;
                }
            }
        }
    }

    Err(last_error.unwrap_or(ModelCallFailure::Timeout(total_timeout)))
}

#[async_trait]
impl LlmProvider for GenAiProvider {
    async fn complete(&self, request: LlmRequest) -> Result<LlmResponse, AgentError> {
        let targets = self
            .resolve_targets(request.preferred_model_id.as_deref())
            .await?;

        let mut chat_messages = Vec::with_capacity(request.messages.len());
        for msg in request.messages {
            match msg.role {
                LlmRole::System => chat_messages.push(ChatMessage::system(msg.content)),
                LlmRole::User => chat_messages.push(ChatMessage::user(msg.content)),
                LlmRole::Assistant => {
                    if msg.tool_calls.is_empty() {
                        chat_messages.push(ChatMessage::assistant(msg.content));
                    } else {
                        let calls = msg
                            .tool_calls
                            .into_iter()
                            .map(|c| ToolCall {
                                call_id: c.call_id,
                                fn_name: c.name,
                                fn_arguments: c.arguments,
                                thought_signatures: None,
                            })
                            .collect::<Vec<_>>();
                        chat_messages.push(ChatMessage::from(calls));
                    }
                }
                LlmRole::Tool => {
                    let call_id = msg.tool_call_id.unwrap_or_default();
                    chat_messages.push(ChatMessage::from(ToolResponse::new(call_id, msg.content)));
                }
            }
        }

        let tools = request
            .tools
            .into_iter()
            .map(|t| GenAiTool::new(t.name).with_description(t.description).with_schema(t.parameters))
            .collect::<Vec<_>>();

        let chat_req = ChatRequest::new(chat_messages).with_tools(tools);
        let chat_opts = ChatOptions::default()
            .with_temperature(0.55);
        let default_timeout_secs = if targets.len() > 1 { 180 } else { 120 };
        let total_timeout_secs = std::env::var("LLM_TIMEOUT_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|&v| v > 0)
            .unwrap_or(default_timeout_secs);
        let mut ready_targets = Vec::new();
        let mut last_err: Option<AgentError> = None;
        for (model, provider) in targets {
            let client = match self.client_for_provider(provider.as_ref()) {
                Ok(c) => c,
                Err(err) => {
                    tracing::warn!(model = %model.model_name, %err, "failed to build LLM client; trying next model");
                    last_err = Some(err);
                    continue;
                }
            };
            ready_targets.push((model, client));
        }

        if ready_targets.is_empty() {
            return Err(last_err.unwrap_or(AgentError::NoModelConfigured));
        }
        let (successful_target, fallback_index, chat_res) = run_fallback_chain(
            ready_targets,
            Duration::from_secs(total_timeout_secs),
            |(model, client)| {
                let model_name = model.model_name.clone();
                let chat_req = chat_req.clone();
                let chat_opts = chat_opts.clone();
                async move {
                    client
                        .exec_chat(&model_name, chat_req, Some(&chat_opts))
                        .await
                }
            },
            is_retryable_error,
            retry_delay,
            |(model, _)| model.model_name.clone(),
        )
        .await
        .map_err(|error| match error {
            ModelCallFailure::Request(error) => AgentError::Llm(error.to_string()),
            ModelCallFailure::Timeout(timeout) => {
                AgentError::Llm(format!("LLM request timed out after {}s", timeout.as_secs()))
            }
        })?;

        if fallback_index > 0 {
            tracing::info!(
                model = %successful_target.0.model_name,
                "fallback LLM model succeeded"
            );
        }
        let tool_calls = chat_res
            .tool_calls()
            .into_iter()
            .map(|call| LlmToolCall {
                call_id: call.call_id.clone(),
                name: call.fn_name.clone(),
                arguments: call.fn_arguments.clone(),
            })
            .collect::<Vec<_>>();
        let text = chat_res.first_text().map(str::to_string);
        Ok(LlmResponse { text, tool_calls })
    }

    async fn test_provider(
        &self,
        provider_id: &str,
        model_name: Option<&str>,
    ) -> Result<ProviderTestResult, AgentError> {
        let provider = self
            .control
            .list_providers()
            .await?
            .into_iter()
            .find(|p| p.id == provider_id)
            .ok_or_else(|| AgentError::Core(whatsapp_agent_core::CoreError::NotFound(format!("provider '{provider_id}'"))))?;

        let resolved_model = if let Some(m) = model_name.map(str::trim).filter(|s| !s.is_empty()) {
            m.to_string()
        } else {
            self.control
                .list_models()
                .await?
                .into_iter()
                .find(|m| m.provider_id == provider_id && m.enabled)
                .map(|m| m.model_name)
                .ok_or_else(|| {
                    AgentError::Llm(format!(
                        "no model_name specified and no enabled model found for provider '{provider_id}'"
                    ))
                })?
        };

        let client = self.client_for_provider(Some(&provider))?;
        let chat_req = ChatRequest::new(vec![ChatMessage::user("Reply with OK.")]);
        let start = std::time::Instant::now();
        let res = tokio::time::timeout(
            Duration::from_secs(30),
            client.exec_chat(&resolved_model, chat_req, None),
        )
        .await;
        let latency_ms = start.elapsed().as_millis() as u64;

        match res {
            Ok(Ok(resp)) => Ok(ProviderTestResult {
                ok: true,
                provider_id: provider_id.to_string(),
                model_name: resolved_model,
                latency_ms,
                detail: resp.first_text().unwrap_or("OK").trim().to_string(),
            }),
            Ok(Err(err)) => Ok(ProviderTestResult {
                ok: false,
                provider_id: provider_id.to_string(),
                model_name: resolved_model,
                latency_ms,
                detail: err.to_string(),
            }),
            Err(_) => Ok(ProviderTestResult {
                ok: false,
                provider_id: provider_id.to_string(),
                model_name: resolved_model,
                latency_ms,
                detail: "provider test timed out after 30s".to_string(),
            }),
        }
    }

}

#[cfg(test)]
mod tests {
    use super::{
        is_retryable_status, run_fallback_chain, timeout_for_attempt,
    };
    use std::time::Duration;
    use std::sync::Arc;
    use tokio::sync::Mutex;

    #[test]
    fn divides_fallback_timeout_budget_across_remaining_models() {
        assert_eq!(
            timeout_for_attempt(Duration::from_secs(60), 3),
            Duration::from_secs(20)
        );
        assert_eq!(
            timeout_for_attempt(Duration::from_secs(30), 2),
            Duration::from_secs(15)
        );
    }

    #[test]
    fn retries_only_transient_http_failures() {
        assert!(is_retryable_status(408));
        assert!(is_retryable_status(429));
        assert!(is_retryable_status(503));
        assert!(!is_retryable_status(400));
        assert!(!is_retryable_status(401));
    }

    #[tokio::test]
    async fn retries_same_model_before_using_fallback() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let result = run_fallback_chain(
            vec!["fast-model".to_string(), "backup-model".to_string()],
            Duration::from_secs(2),
            |model: String| {
                let calls = calls.clone();
                async move {
                    let attempt = {
                        let mut calls = calls.lock().await;
                        calls.push(model.clone());
                        calls.len()
                    };
                    match (model.as_str(), attempt) {
                        ("fast-model", 1 | 2) => Err("temporary"),
                        ("backup-model", _) => Ok("answer"),
                        _ => Err("unexpected"),
                    }
                }
            },
            |error| *error == "temporary",
            |_| Duration::ZERO,
            |model| model.clone(),
        )
        .await
        .unwrap_or_else(|_| panic!("fallback chain failed"));

        assert_eq!(result.0, "backup-model");
        assert_eq!(result.1, 1);
        assert_eq!(result.2, "answer");
        assert_eq!(
            *calls.lock().await,
            vec!["fast-model", "fast-model", "backup-model"]
        );
    }

    #[tokio::test]
    async fn permanent_model_error_skips_retry_and_uses_fallback() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let result = run_fallback_chain(
            vec!["invalid-model".to_string(), "backup-model".to_string()],
            Duration::from_secs(2),
            |model: String| {
                let calls = calls.clone();
                async move {
                    calls.lock().await.push(model.clone());
                    if model == "invalid-model" {
                        Err("invalid credentials")
                    } else {
                        Ok("answer")
                    }
                }
            },
            |_| false,
            |_| Duration::ZERO,
            |model| model.clone(),
        )
        .await
        .unwrap_or_else(|_| panic!("fallback chain failed"));

        assert_eq!(result.0, "backup-model");
        assert_eq!(
            *calls.lock().await,
            vec!["invalid-model", "backup-model"]
        );
    }
}
