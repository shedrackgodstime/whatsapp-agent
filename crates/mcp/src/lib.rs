use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use rmcp::model::{CallToolRequestParams, ReadResourceRequestParams};
use rmcp::service::{RoleClient, RunningService, ServiceExt};
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::{StreamableHttpClientTransport, TokioChildProcess};
use serde_json::{Value, json};
use thiserror::Error;
use tokio::process::Command;
use tokio::sync::{Mutex, RwLock};
use whatsapp_agent_agent::tool::{Tool, ToolContext, ToolOutcome};
use whatsapp_agent_agent::{
    AgentError, CatalogProvider, McpExplorer, McpResourceInfo, WebSearchProvider,
};
use whatsapp_agent_core::{ControlService, McpServerConfig, McpTransportKind};

const DEFAULT_CACHE_TTL: Duration = Duration::from_secs(15 * 60);

#[derive(Debug, Error)]
pub enum McpError {
    #[error("mcp connection failed: {0}")]
    Connect(String),

    #[error("mcp capability discovery failed for '{capability}': {detail}")]
    Discovery {
        capability: &'static str,
        detail: String,
    },
}

type ClientHandle = Arc<Mutex<RunningService<RoleClient, ()>>>;

struct CacheEntry<T> {
    value: T,
    expires_at: Instant,
}

#[derive(Default)]
struct McpCache {
    resources_list: RwLock<HashMap<String, CacheEntry<Vec<McpResourceInfo>>>>,
    resource_bodies: RwLock<HashMap<(String, String), CacheEntry<String>>>,
}

impl McpCache {
    async fn get_list(&self, server_id: &str) -> Option<Vec<McpResourceInfo>> {
        let guard = self.resources_list.read().await;
        let entry = guard.get(server_id)?;
        (Instant::now() < entry.expires_at).then(|| entry.value.clone())
    }

    async fn put_list(&self, server_id: &str, items: Vec<McpResourceInfo>, ttl: Duration) {
        self.resources_list.write().await.insert(
            server_id.to_string(),
            CacheEntry {
                value: items,
                expires_at: Instant::now() + ttl,
            },
        );
    }

    async fn get_body(&self, server_id: &str, uri: &str) -> Option<String> {
        let guard = self.resource_bodies.read().await;
        let entry = guard.get(&(server_id.to_string(), uri.to_string()))?;
        (Instant::now() < entry.expires_at).then(|| entry.value.clone())
    }

    async fn put_body(&self, server_id: &str, uri: &str, body: String, ttl: Duration) {
        self.resource_bodies.write().await.insert(
            (server_id.to_string(), uri.to_string()),
            CacheEntry {
                value: body,
                expires_at: Instant::now() + ttl,
            },
        );
    }

    async fn clear(&self) {
        self.resources_list.write().await.clear();
        self.resource_bodies.write().await.clear();
    }
}

/// Wraps a single tool exposed by an external MCP server into `whatsapp_agent_agent::tool::Tool`.
pub struct McpToolAdapter {
    qualified_name: String,
    remote_name: String,
    description: String,
    schema: Value,
    client: ClientHandle,
}

#[async_trait]
impl Tool for McpToolAdapter {
    fn name(&self) -> &str {
        &self.qualified_name
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn parameters_schema(&self) -> Value {
        self.schema.clone()
    }

    async fn execute(&self, args: Value, _ctx: &ToolContext) -> Result<ToolOutcome, AgentError> {
        let arguments = match args {
            Value::Object(map) => Some(map),
            Value::Null => None,
            other => {
                return Err(AgentError::Tool(format!(
                    "expected JSON object arguments for '{}', got {other}",
                    self.qualified_name
                )));
            }
        };

        let mut params = CallToolRequestParams::new(self.remote_name.clone());
        if let Some(map) = arguments {
            params = params.with_arguments(map);
        }

        let result = {
            let guard = self.client.lock().await;
            guard.call_tool(params).await.map_err(|e| {
                AgentError::Tool(format!("mcp tool '{}' failed: {e}", self.qualified_name))
            })?
        };

        let rendered = serde_json::to_string_pretty(&result.content)
            .unwrap_or_else(|_| format!("{:?}", result.content));
        Ok(ToolOutcome::Output(rendered))
    }
}

/// Exposes an MCP server's `resources/read` capability (backed by TTL cache) as an agent `Tool`.
pub struct McpReadResourceTool {
    server_id: String,
    qualified_name: String,
    description: String,
    client: ClientHandle,
    cache: Arc<McpCache>,
}

#[async_trait]
impl Tool for McpReadResourceTool {
    fn name(&self) -> &str {
        &self.qualified_name
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "uri": {
                    "type": "string",
                    "description": "The MCP resource URI to read (e.g. utmelab://catalog/exams)."
                }
            },
            "required": ["uri"]
        })
    }

    async fn execute(&self, args: Value, _ctx: &ToolContext) -> Result<ToolOutcome, AgentError> {
        let uri = args
            .get("uri")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| AgentError::Tool("missing non-empty 'uri'".into()))?
            .to_string();

        let rendered = read_resource_cached(&self.server_id, &uri, &self.client, &self.cache)
            .await
            .map_err(|e| AgentError::Tool(format!("mcp read_resource('{uri}') failed: {e}")))?;
        Ok(ToolOutcome::Output(rendered))
    }
}

async fn read_resource_cached(
    server_id: &str,
    uri: &str,
    client: &ClientHandle,
    cache: &McpCache,
) -> Result<String, String> {
    if let Some(hit) = cache.get_body(server_id, uri).await {
        tracing::debug!(server = %server_id, %uri, "mcp resource cache hit");
        return Ok(hit);
    }

    let result = {
        let guard = client.lock().await;
        guard
            .read_resource(ReadResourceRequestParams::new(uri.to_string()))
            .await
            .map_err(|e| e.to_string())?
    };

    let rendered = serde_json::to_string_pretty(&result.contents)
        .unwrap_or_else(|_| format!("{:?}", result.contents));
    cache
        .put_body(server_id, uri, rendered.clone(), DEFAULT_CACHE_TTL)
        .await;
    Ok(rendered)
}

/// Manages active MCP client connections, TTL caching, and tool/resource discovery.
#[derive(Default)]
pub struct McpManager {
    clients: RwLock<HashMap<String, ClientHandle>>,
    cache: Arc<McpCache>,
}

impl McpManager {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Connects to all enabled MCP servers in `ControlService` and returns their `Tool` adapters.
    pub async fn load_tools(&self, control: &ControlService) -> Vec<Arc<dyn Tool>> {
        let servers = match control.list_mcp_servers().await {
            Ok(list) => list,
            Err(err) => {
                tracing::error!(%err, "failed to load mcp_servers from store");
                return vec![];
            }
        };

        self.cache.clear().await;
        {
            let mut prev = self.clients.write().await;
            for (_, handle) in prev.drain() {
                if let Ok(running) = Arc::try_unwrap(handle) {
                    let _ = running.into_inner().cancel().await;
                }
            }
        }

        let mut tools: Vec<Arc<dyn Tool>> = Vec::new();
        let mut active_clients = HashMap::new();

        for server in servers.into_iter().filter(|s| s.enabled) {
            match connect_server(&server, self.cache.clone()).await {
                Ok((handle, server_tools)) => {
                    tracing::info!(
                        server = %server.id,
                        tool_count = server_tools.len(),
                        "connected MCP server"
                    );
                    active_clients.insert(server.id.clone(), handle);
                    tools.extend(server_tools);
                }
                Err(err) => {
                    tracing::warn!(server = %server.id, %err, "failed to connect MCP server");
                }
            }
        }

        *self.clients.write().await = active_clients;
        tools
    }
}

#[async_trait]
impl McpExplorer for McpManager {
    async fn list_resources(&self, server_id: &str) -> Result<Vec<McpResourceInfo>, AgentError> {
        if let Some(hit) = self.cache.get_list(server_id).await {
            return Ok(hit);
        }

        let client = self
            .clients
            .read()
            .await
            .get(server_id)
            .cloned()
            .ok_or_else(|| AgentError::Tool(format!("mcp server '{server_id}' is not connected")))?;

        let listed = {
            let guard = client.lock().await;
            guard
                .list_resources(Default::default())
                .await
                .map_err(|e| AgentError::Tool(format!("list_resources failed: {e}")))?
        };

        let items = listed
            .resources
            .into_iter()
            .map(|r| McpResourceInfo {
                uri: r.uri.clone(),
                name: r.name.clone(),
                description: r.description.clone(),
            })
            .collect::<Vec<_>>();

        self.cache
            .put_list(server_id, items.clone(), DEFAULT_CACHE_TTL)
            .await;
        Ok(items)
    }

    async fn read_resource(&self, server_id: &str, uri: &str) -> Result<String, AgentError> {
        let client = self
            .clients
            .read()
            .await
            .get(server_id)
            .cloned()
            .ok_or_else(|| AgentError::Tool(format!("mcp server '{server_id}' is not connected")))?;

        read_resource_cached(server_id, uri, &client, &self.cache)
            .await
            .map_err(AgentError::Tool)
    }
}

/// Cached HTTP adapter for an external exam/syllabus catalog API (e.g. JambMax UTME Lab).
pub struct HttpCatalogClient {
    base_url: String,
    api_key: Option<String>,
    http: reqwest::Client,
    cache: RwLock<HashMap<String, CacheEntry<Value>>>,
}

impl HttpCatalogClient {
    pub fn new(base_url: impl Into<String>, api_key: Option<String>) -> Arc<Self> {
        let base = base_url.into().trim_end_matches('/').to_string();
        Arc::new(Self {
            base_url: base,
            api_key,
            http: reqwest::Client::new(),
            cache: RwLock::new(HashMap::new()),
        })
    }

    async fn fetch_cached(&self, path: &str) -> Result<Value, AgentError> {
        {
            let guard = self.cache.read().await;
            if let Some(entry) = guard.get(path)
                && Instant::now() < entry.expires_at
            {
                tracing::debug!(%path, "catalog cache hit");
                return Ok(entry.value.clone());
            }
        }

        let url = format!("{}{}", self.base_url, path);
        let mut req = self.http.get(&url);
        if let Some(ref key) = self.api_key
            && !key.trim().is_empty()
        {
            req = req.header("X-API-Key", key.trim());
        }

        let resp = req
            .send()
            .await
            .map_err(|e| AgentError::Tool(format!("catalog request failed: {e}")))?;

        let status = resp.status();
        let body: Value = resp
            .json()
            .await
            .map_err(|e| AgentError::Tool(format!("invalid catalog JSON: {e}")))?;

        if !status.is_success() {
            return Err(AgentError::Tool(format!(
                "catalog upstream returned {status}: {body}"
            )));
        }

        self.cache.write().await.insert(
            path.to_string(),
            CacheEntry {
                value: body.clone(),
                expires_at: Instant::now() + DEFAULT_CACHE_TTL,
            },
        );
        Ok(body)
    }
}

#[async_trait]
impl CatalogProvider for HttpCatalogClient {
    async fn list_exams(&self) -> Result<Value, AgentError> {
        self.fetch_cached("/api/v1/public/exams").await
    }

    async fn list_subjects(&self, exam: &str) -> Result<Value, AgentError> {
        self.fetch_cached(&format!("/api/v1/exams/{exam}/subjects"))
            .await
    }

    async fn get_syllabus(&self, exam: &str, subject: &str) -> Result<Value, AgentError> {
        self.fetch_cached(&format!("/api/v1/subjects/{exam}/{subject}/syllabus"))
            .await
    }
}

/// 15-minute TTL-cached web search client supporting Tavily (`TAVILY_API_KEY`),
/// Exa (`EXA_API_KEY`), or zero-key Wikipedia/DuckDuckGo JSON fallback.
pub struct HttpWebSearchClient {
    http: reqwest::Client,
    tavily_key: Option<String>,
    exa_key: Option<String>,
    cache: RwLock<HashMap<String, CacheEntry<Value>>>,
}

impl HttpWebSearchClient {
    pub fn from_env() -> Arc<Self> {
        let http = reqwest::Client::builder()
            .user_agent("whatsapp-agent/0.1")
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let tavily_key = std::env::var("TAVILY_API_KEY")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let exa_key = std::env::var("EXA_API_KEY")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        Arc::new(Self {
            http,
            tavily_key,
            exa_key,
            cache: RwLock::new(HashMap::new()),
        })
    }

    async fn search_tavily(
        &self,
        api_key: &str,
        query: &str,
        max_results: usize,
    ) -> Result<Value, AgentError> {
        let resp = self
            .http
            .post("https://api.tavily.com/search")
            .json(&json!({
                "api_key": api_key,
                "query": query,
                "max_results": max_results,
                "include_answer": true,
            }))
            .send()
            .await
            .map_err(|e| AgentError::Tool(format!("tavily search failed: {e}")))?;
        let status = resp.status();
        let body: Value = resp
            .json()
            .await
            .map_err(|e| AgentError::Tool(format!("invalid tavily JSON: {e}")))?;
        if !status.is_success() {
            return Err(AgentError::Tool(format!(
                "tavily returned {status}: {body}"
            )));
        }
        Ok(body)
    }

    async fn search_exa(
        &self,
        api_key: &str,
        query: &str,
        max_results: usize,
    ) -> Result<Value, AgentError> {
        let resp = self
            .http
            .post("https://api.exa.ai/search")
            .header("x-api-key", api_key)
            .json(&json!({
                "query": query,
                "numResults": max_results,
                "contents": { "text": { "maxCharacters": 600 } },
            }))
            .send()
            .await
            .map_err(|e| AgentError::Tool(format!("exa search failed: {e}")))?;
        let status = resp.status();
        let body: Value = resp
            .json()
            .await
            .map_err(|e| AgentError::Tool(format!("invalid exa JSON: {e}")))?;
        if !status.is_success() {
            return Err(AgentError::Tool(format!("exa returned {status}: {body}")));
        }
        Ok(body)
    }

    async fn search_public(&self, query: &str, max_results: usize) -> Result<Value, AgentError> {
        let mut results = Vec::new();

        if let Ok(ddg_url) = reqwest::Url::parse_with_params(
            "https://api.duckduckgo.com/",
            &[
                ("q", query),
                ("format", "json"),
                ("no_html", "1"),
                ("skip_disambig", "1"),
            ],
        ) && let Ok(resp) = self.http.get(ddg_url).send().await
            && let Ok(ddg) = resp.json::<Value>().await
            && let Some(abs) = ddg
                .get("AbstractText")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
        {
            results.push(json!({
                "source": "duckduckgo",
                "title": ddg.get("Heading").and_then(|v| v.as_str()).unwrap_or(query),
                "url": ddg.get("AbstractURL").and_then(|v| v.as_str()).unwrap_or(""),
                "snippet": abs,
            }));
        }

        let limit_str = max_results.to_string();
        if let Ok(wiki_url) = reqwest::Url::parse_with_params(
            "https://en.wikipedia.org/w/api.php",
            &[
                ("action", "query"),
                ("list", "search"),
                ("format", "json"),
                ("utf8", "1"),
                ("srlimit", limit_str.as_str()),
                ("srsearch", query),
            ],
        ) && let Ok(resp) = self.http.get(wiki_url).send().await
            && let Ok(wiki) = resp.json::<Value>().await
            && let Some(items) = wiki
                .get("query")
                .and_then(|q| q.get("search"))
                .and_then(|s| s.as_array())
        {
            for item in items.iter().take(max_results) {
                let title = item.get("title").and_then(|v| v.as_str()).unwrap_or("");
                let snippet = item
                    .get("snippet")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .replace("<span class=\"searchmatch\">", "")
                    .replace("</span>", "");
                results.push(json!({
                    "source": "wikipedia",
                    "title": title,
                    "url": format!("https://en.wikipedia.org/wiki/{}", title.replace(' ', "_")),
                    "snippet": snippet,
                }));
            }
        }

        Ok(json!({
            "query": query,
            "provider": "public_fallback",
            "results": results,
        }))
    }
}

#[async_trait]
impl WebSearchProvider for HttpWebSearchClient {
    async fn search(&self, query: &str, max_results: usize) -> Result<Value, AgentError> {
        let key = format!("{max_results}:{query}");
        {
            let guard = self.cache.read().await;
            if let Some(entry) = guard.get(&key)
                && Instant::now() < entry.expires_at
            {
                return Ok(entry.value.clone());
            }
        }

        let value = if let Some(ref tavily) = self.tavily_key {
            self.search_tavily(tavily, query, max_results).await?
        } else if let Some(ref exa) = self.exa_key {
            self.search_exa(exa, query, max_results).await?
        } else {
            self.search_public(query, max_results).await?
        };

        self.cache.write().await.insert(
            key,
            CacheEntry {
                value: value.clone(),
                expires_at: Instant::now() + DEFAULT_CACHE_TTL,
            },
        );
        Ok(value)
    }
}

async fn connect_server(
    server: &McpServerConfig,
    cache: Arc<McpCache>,
) -> Result<(ClientHandle, Vec<Arc<dyn Tool>>), McpError> {
    let service: RunningService<RoleClient, ()> = match server.transport {
        McpTransportKind::Http => {
            let url = server
                .url
                .as_deref()
                .ok_or_else(|| McpError::Connect("missing url".into()))?;
            let mut cfg = StreamableHttpClientTransportConfig::with_uri(url.to_string());
            let mut custom_headers = HeaderMap::new();

            if let Some(env_name) = server.api_key_env.as_deref().filter(|s| !s.is_empty()) {
                let key = std::env::var(env_name)
                    .map_err(|_| McpError::Connect(format!("env var '{env_name}' is not set")))?;

                if let Some(header_name) =
                    server.api_key_header.as_deref().filter(|s| !s.is_empty())
                {
                    let name = HeaderName::from_bytes(header_name.as_bytes()).map_err(|e| {
                        McpError::Connect(format!("invalid header name '{header_name}': {e}"))
                    })?;
                    let val = HeaderValue::from_str(&key)
                        .map_err(|e| McpError::Connect(format!("invalid header value: {e}")))?;
                    custom_headers.insert(name, val);
                } else {
                    cfg = cfg.auth_header(key);
                }
            }

            let transport = if custom_headers.is_empty() {
                StreamableHttpClientTransport::from_config(cfg)
            } else {
                let http_client = reqwest::Client::builder()
                    .default_headers(custom_headers)
                    .build()
                    .map_err(|e| McpError::Connect(e.to_string()))?;
                StreamableHttpClientTransport::with_client(http_client, cfg)
            };

            ().serve(transport)
                .await
                .map_err(|e| McpError::Connect(e.to_string()))?
        }
        McpTransportKind::Stdio => {
            let cmd = server
                .command
                .as_deref()
                .ok_or_else(|| McpError::Connect("missing command".into()))?;
            let mut command = Command::new(cmd);
            command.args(&server.args);
            let transport =
                TokioChildProcess::new(command).map_err(|e| McpError::Connect(e.to_string()))?;
            ().serve(transport)
                .await
                .map_err(|e| McpError::Connect(e.to_string()))?
        }
    };

    let handle = Arc::new(Mutex::new(service));
    let mut adapters: Vec<Arc<dyn Tool>> = Vec::new();

    {
        let guard = handle.lock().await;
        let listed = guard
            .list_tools(Default::default())
            .await
            .map_err(|error| discovery_error("tools", error))?;
        for tool in listed.tools {
            let remote_name = tool.name.to_string();
            let qualified_name = format!(
                "mcp_{}_{}",
                sanitize_ident(&server.id),
                sanitize_ident(&remote_name)
            );
            let description = tool
                .description
                .as_deref()
                .unwrap_or("External MCP tool")
                .to_string();
            let schema = Value::Object((*tool.input_schema).clone());

            adapters.push(Arc::new(McpToolAdapter {
                qualified_name,
                remote_name,
                description,
                schema,
                client: handle.clone(),
            }));
        }

        match guard.list_resources(Default::default()).await {
            Ok(resources) if !resources.resources.is_empty() => {
                let infos = resources
                    .resources
                    .iter()
                    .map(|r| McpResourceInfo {
                        uri: r.uri.clone(),
                        name: r.name.clone(),
                        description: r.description.clone(),
                    })
                    .collect::<Vec<_>>();
                cache.put_list(&server.id, infos, DEFAULT_CACHE_TTL).await;

                let uri_summary = resources
                    .resources
                    .iter()
                    .map(|r| format!("{} ({})", r.uri, r.name))
                    .collect::<Vec<_>>()
                    .join(", ");
                adapters.push(Arc::new(McpReadResourceTool {
                    server_id: server.id.clone(),
                    qualified_name: format!("mcp_{}_read_resource", sanitize_ident(&server.id)),
                    description: format!(
                        "Read a catalog resource from MCP server '{}'. Available URIs: {}",
                        server.name, uri_summary
                    ),
                    client: handle.clone(),
                    cache,
                }));
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(
                    server = %server.id,
                    %error,
                    "failed to discover MCP resources; discovered tools remain available"
                );
            }
        }
    }

    Ok((handle, adapters))
}

fn sanitize_ident(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn discovery_error(capability: &'static str, detail: impl ToString) -> McpError {
    McpError::Discovery {
        capability,
        detail: detail.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cache_returns_hits_until_cleared() {
        let cache = McpCache::default();
        assert!(cache.get_body("jambmax", "utmelab://catalog/exams").await.is_none());

        cache
            .put_body(
                "jambmax",
                "utmelab://catalog/exams",
                "[\"JAMB\"]".into(),
                Duration::from_secs(60),
            )
            .await;

        assert_eq!(
            cache.get_body("jambmax", "utmelab://catalog/exams").await.as_deref(),
            Some("[\"JAMB\"]")
        );

        cache.clear().await;
        assert!(cache.get_body("jambmax", "utmelab://catalog/exams").await.is_none());
    }

    #[test]
    fn tool_discovery_error_is_preserved_as_a_connection_failure() {
        let error = discovery_error("tools", "list denied");
        assert!(matches!(
            error,
            McpError::Discovery {
                capability: "tools",
                ..
            }
        ));
        assert_eq!(
            error.to_string(),
            "mcp capability discovery failed for 'tools': list denied"
        );
    }
}
