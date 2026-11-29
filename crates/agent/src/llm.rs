use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use genai::adapter::AdapterKind;
use genai::chat::{ChatMessage, ChatRequest, Tool as GenAiTool, ToolCall, ToolResponse};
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
#[derive(Debug, Clone)]
pub struct LlmRequest {
    pub messages: Vec<LlmMessage>,
    pub tools: Vec<LlmToolDef>,
}

/// Response returned by `LlmProvider`.
#[derive(Debug, Clone)]
pub struct LlmResponse {
    pub text: Option<String>,
    pub tool_calls: Vec<LlmToolCall>,
}

/// Abstract LLM completion port so `AgentRunner` is decoupled from any specific SDK.
#[async_trait]
pub trait LlmProvider: Send + Sync {
    async fn complete(&self, request: LlmRequest) -> Result<LlmResponse, AgentError>;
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

    async fn resolve_target(&self) -> Result<(Model, Option<Provider>), AgentError> {
        let models = self.control.list_models().await?;
        let selected = models
            .iter()
            .find(|m| m.enabled && m.is_default)
            .or_else(|| models.iter().find(|m| m.enabled))
            .cloned()
            .ok_or(AgentError::NoModelConfigured)?;

        let providers = self.control.list_providers().await?;
        let provider = providers
            .into_iter()
            .find(|p| p.id == selected.provider_id);

        if let Some(ref p) = provider {
            if !p.enabled {
                return Err(AgentError::Llm(format!(
                    "provider '{}' for model '{}' is disabled",
                    p.id, selected.id
                )));
            }
            if let Some(env_name) = p.api_key_env.as_deref().filter(|s| !s.is_empty())
                && std::env::var_os(env_name).is_none()
            {
                return Err(AgentError::Llm(format!(
                    "environment variable '{env_name}' required by provider '{}' is not set",
                    p.id
                )));
            }
        }

        Ok((selected, provider))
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
        let api_key_env = provider.api_key_env.clone();

        if adapter_kind.is_none() && base_url.is_none() && api_key_env.is_none() {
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
                if let Some(ref env_name) = api_key_env {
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

#[async_trait]
impl LlmProvider for GenAiProvider {
    async fn complete(&self, request: LlmRequest) -> Result<LlmResponse, AgentError> {
        let (model, provider) = self.resolve_target().await?;
        let client = self.client_for_provider(provider.as_ref())?;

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
        let chat_res = tokio::time::timeout(
            Duration::from_secs(45),
            client.exec_chat(&model.model_name, chat_req, None),
        )
        .await
        .map_err(|_| AgentError::Llm("LLM request timed out after 45s".into()))?
        .map_err(|e| AgentError::Llm(e.to_string()))?;

        let tool_calls = chat_res
            .tool_calls()
            .into_iter()
            .map(|c| LlmToolCall {
                call_id: c.call_id.clone(),
                name: c.fn_name.clone(),
                arguments: c.fn_arguments.clone(),
            })
            .collect::<Vec<_>>();

        let text = chat_res.first_text().map(str::to_string);

        Ok(LlmResponse { text, tool_calls })
    }
}
