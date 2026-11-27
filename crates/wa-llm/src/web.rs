//! Web research tools for the model loop.
//!
//! Two tools are exposed to the model: `web_search` and `fetch_url`. The
//! implementation prefers an API provider when its key exists (Exa, then
//! Tavily), and falls back to the keyless DuckDuckGo/Bing/SearXNG search and
//! readable-page extraction from `rust-websearch`. `fetch_url` only returns
//! readable text; binary/PDF-like bodies are reported as skipped, not pasted
//! into a prompt or a lesson digest.
//!
//! This module is deliberately below the domain: the model chooses a query or
//! a URL, never a chat, a recipient, or an approval. `fetch_url` refuses
//! loopback/private targets so a group message cannot turn the agent into an
//! SSRF proxy.

use std::net::IpAddr;
use std::time::Duration;

use async_trait::async_trait;
use serde::Deserialize;
use wa_domain::ports::SecretReader;

const TAVILY_ENDPOINT: &str = "https://api.tavily.com/search";
const EXA_ENDPOINT: &str = "https://api.exa.ai/search";
const MAX_SNIPPET_CHARS: usize = 1_200;
const MAX_PAGE_CHARS: usize = 8_000;
const USER_AGENT: &str = "whatsapp-agent/0.1 (JAMB tutor research)";

/// The seam that lets the tool loop be tested without a network.
#[async_trait]
pub trait ToolExecutor: Send + Sync {
    async fn search(&self, query: &str, max_results: usize) -> Result<String, String>;
    async fn fetch(&self, url: &str) -> Result<String, String>;
}

/// No network. Used by `RigModelAdapter::new` and by tests that only exercise
/// the typed ports.
#[derive(Debug, Default, Clone, Copy)]
pub struct DisabledTools;

#[async_trait]
impl ToolExecutor for DisabledTools {
    async fn search(&self, _query: &str, _max_results: usize) -> Result<String, String> {
        Err("web search is not configured".to_owned())
    }

    async fn fetch(&self, _url: &str) -> Result<String, String> {
        Err("web fetch is not configured".to_owned())
    }
}

pub struct WebTools {
    client: reqwest::Client,
    tavily_key: Option<String>,
    exa_key: Option<String>,
}

impl std::fmt::Debug for WebTools {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebTools")
            .field("tavily", &self.tavily_key.is_some())
            .field("exa", &self.exa_key.is_some())
            .finish()
    }
}

impl WebTools {
    /// Credentials come from the domain secret port, never from this module's
    /// own environment reads.
    pub fn from_secrets(secrets: &dyn SecretReader) -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .user_agent(USER_AGENT)
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                let url = attempt.url();
                let allowed_scheme = matches!(url.scheme(), "http" | "https");
                let blocked_host = url.host_str().is_some_and(|host| {
                    host.eq_ignore_ascii_case("localhost") || host.ends_with(".local")
                });
                if allowed_scheme && !blocked_host {
                    attempt.follow()
                } else {
                    attempt.stop()
                }
            }))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            client,
            tavily_key: secrets
                .read("TAVILY_API_KEY")
                .filter(|key| !key.trim().is_empty()),
            exa_key: secrets
                .read("EXA_API_KEY")
                .filter(|key| !key.trim().is_empty()),
        }
    }

    async fn tavily_search(
        &self,
        key: &str,
        query: &str,
        max_results: usize,
    ) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Response {
            #[serde(default)]
            answer: Option<String>,
            #[serde(default)]
            results: Vec<Item>,
        }
        #[derive(Deserialize)]
        struct Item {
            title: String,
            url: String,
            #[serde(default)]
            content: String,
        }

        let response = self
            .client
            .post(TAVILY_ENDPOINT)
            .bearer_auth(key)
            .json(&serde_json::json!({
                "query": query,
                "max_results": max_results.clamp(1, 8),
                "search_depth": "basic",
                "include_answer": true,
                "include_raw_content": false,
            }))
            .send()
            .await
            .map_err(|err| format!("tavily request failed: {err}"))?
            .error_for_status()
            .map_err(|err| format!("tavily rejected the query: {err}"))?
            .json::<Response>()
            .await
            .map_err(|err| format!("tavily response was not readable: {err}"))?;

        let results: Vec<serde_json::Value> = response
            .results
            .into_iter()
            .map(|item| {
                serde_json::json!({
                    "title": item.title,
                    "url": item.url,
                    "snippet": truncate(&item.content, MAX_SNIPPET_CHARS),
                })
            })
            .collect();
        Ok(format_search(query, "tavily", response.answer, results))
    }

    async fn exa_search(
        &self,
        key: &str,
        query: &str,
        max_results: usize,
    ) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Response {
            #[serde(default)]
            results: Vec<Item>,
        }
        #[derive(Deserialize)]
        struct Item {
            #[serde(default)]
            title: Option<String>,
            url: String,
            #[serde(default)]
            text: Option<String>,
            #[serde(default)]
            summary: Option<String>,
        }

        let response = self
            .client
            .post(EXA_ENDPOINT)
            .header("x-api-key", key)
            .json(&serde_json::json!({
                "query": query,
                "numResults": max_results.clamp(1, 8),
                "type": "auto",
                "contents": { "text": { "maxCharacters": MAX_SNIPPET_CHARS } },
            }))
            .send()
            .await
            .map_err(|err| format!("exa request failed: {err}"))?
            .error_for_status()
            .map_err(|err| format!("exa rejected the query: {err}"))?
            .json::<Response>()
            .await
            .map_err(|err| format!("exa response was not readable: {err}"))?;

        let results: Vec<serde_json::Value> = response
            .results
            .into_iter()
            .map(|item| {
                let snippet = item.text.or(item.summary).unwrap_or_default();
                serde_json::json!({
                    "title": item.title.unwrap_or_default(),
                    "url": item.url,
                    "snippet": truncate(&snippet, MAX_SNIPPET_CHARS),
                })
            })
            .collect();
        Ok(format_search(query, "exa", None, results))
    }

    async fn keyless_search(&self, query: &str, max_results: usize) -> Result<String, String> {
        let config = rust_websearch::SearchConfig {
            max_results: max_results.clamp(1, 8),
            timeout_secs: 20,
            min_interval_ms: 250,
            probe_timeout_ms: 2_500,
            language: Some("en-US".to_owned()),
            ..Default::default()
        };
        let found = rust_websearch::search(query, &config)
            .await
            .map_err(|err| format!("keyless search failed: {err}"))?;
        let results: Vec<serde_json::Value> = found
            .results
            .into_iter()
            .map(|item| {
                serde_json::json!({
                    "title": item.title,
                    "url": item.url,
                    "snippet": truncate(&item.snippet, MAX_SNIPPET_CHARS),
                })
            })
            .collect();
        Ok(format_search(
            query,
            &format!("{:?}", found.source),
            None,
            results,
        ))
    }
}

#[async_trait]
impl ToolExecutor for WebTools {
    async fn search(&self, query: &str, max_results: usize) -> Result<String, String> {
        let query = query.trim();
        if query.is_empty() {
            return Err("search query is empty".to_owned());
        }
        if let Some(key) = &self.exa_key {
            return self.exa_search(key, query, max_results).await;
        }
        if let Some(key) = &self.tavily_key {
            return self.tavily_search(key, query, max_results).await;
        }
        self.keyless_search(query, max_results).await
    }

    async fn fetch(&self, url: &str) -> Result<String, String> {
        let url = ensure_public_url(url).await?;
        let config = rust_websearch::FetchConfig {
            timeout_secs: 20,
            max_content_bytes: MAX_PAGE_CHARS * 2,
            min_interval_ms: 0,
            use_servo: false,
            ..Default::default()
        };
        let page = rust_websearch::fetch_page(url.as_str(), &config)
            .await
            .map_err(|err| format!("could not read {url}: {err}"))?;
        let content = readable_text(&page.content)
            .map(|text| truncate(&text, MAX_PAGE_CHARS))
            .unwrap_or_default();
        let mut result = serde_json::json!({
            "url": page.final_url,
            "title": page.title,
            "content": content,
        });
        if result["content"].as_str().is_none_or(str::is_empty) {
            result["skipped"] = serde_json::json!("binary or unreadable body ignored");
        }
        Ok(result.to_string())
    }
}

fn truncate(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(limit).collect();
    out.push('…');
    out
}

/// Keeps real page prose out of prompts while discarding PDF bytes and scraper
/// error strings. The check is conservative: one replacement character is
/// enough to skip a body, because clean search snippets remain available.
fn readable_text(raw: &str) -> Option<String> {
    let text = raw.trim();
    if text.is_empty()
        || text.starts_with("Content extraction failed")
        || text.contains('\0')
        || text.contains('\u{FFFD}')
    {
        return None;
    }
    let chars = text.chars().collect::<Vec<_>>();
    let controls = chars
        .iter()
        .filter(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        .count();
    let printable = chars
        .iter()
        .filter(|c| !c.is_control() && !c.is_whitespace())
        .count();
    if controls * 20 > chars.len() || printable * 2 < chars.len() {
        return None;
    }
    Some(text.to_owned())
}

fn format_search(
    query: &str,
    provider: &str,
    answer: Option<String>,
    results: Vec<serde_json::Value>,
) -> String {
    serde_json::json!({
        "query": query,
        "provider": provider,
        "answer": answer,
        "results": results,
    })
    .to_string()
}

async fn ensure_public_url(raw: &str) -> Result<reqwest::Url, String> {
    let url = reqwest::Url::parse(raw.trim()).map_err(|err| format!("invalid URL: {err}"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("only http and https URLs may be fetched".to_owned());
    }
    let host = url
        .host_str()
        .ok_or_else(|| "URL has no host".to_owned())?
        .to_ascii_lowercase();
    if host == "localhost" || host.ends_with(".local") || host.ends_with(".internal") {
        return Err("refusing to fetch a local host".to_owned());
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        if !is_public_ip(ip) {
            return Err("refusing to fetch a private address".to_owned());
        }
        return Ok(url);
    }
    let port = url.port_or_known_default().unwrap_or(443);
    let addresses = tokio::net::lookup_host((host.as_str(), port))
        .await
        .map_err(|err| format!("could not resolve {host}: {err}"))?;
    let mut any = false;
    for address in addresses {
        any = true;
        if !is_public_ip(address.ip()) {
            return Err("refusing to fetch a host that resolves to a private address".to_owned());
        }
    }
    if !any {
        return Err(format!("{host} did not resolve to an address"));
    }
    Ok(url)
}

fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let octets = ip.octets();
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_broadcast()
                || ip.is_unspecified()
                || ip.is_documentation()
                // Carrier-grade NAT, 100.64.0.0/10.
                || (octets[0] == 100 && (64..=127).contains(&octets[1]))
                // Benchmarking, 198.18.0.0/15.
                || (octets[0] == 198 && (18..=19).contains(&octets[1])))
        }
        IpAddr::V6(ip) => {
            !(ip.is_loopback()
                || ip.is_unspecified()
                || ip.is_unique_local()
                || ip.is_unicast_link_local())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use wa_domain::fakes::FixedSecrets;

    #[test]
    fn provider_keys_are_read_from_the_secret_port() {
        let tools = WebTools::from_secrets(&FixedSecrets(HashMap::from([
            ("TAVILY_API_KEY".to_owned(), "tavily-test".to_owned()),
            ("EXA_API_KEY".to_owned(), "exa-test".to_owned()),
        ])));
        assert!(tools.tavily_key.is_some());
        assert!(tools.exa_key.is_some());
    }

    #[tokio::test]
    async fn private_and_local_urls_are_refused_before_any_request() {
        for url in [
            "http://127.0.0.1/admin",
            "http://localhost:8081/approvals",
            "http://10.0.0.5/",
            "http://192.168.1.1/",
            "http://169.254.169.254/latest/meta-data",
            "file:///etc/passwd",
        ] {
            assert!(
                ensure_public_url(url).await.is_err(),
                "{url} must be refused"
            );
        }
    }

    #[tokio::test]
    async fn public_literal_addresses_are_allowed() {
        assert!(ensure_public_url("https://1.1.1.1/").await.is_ok());
    }

    #[test]
    fn readable_page_text_is_kept() {
        assert_eq!(
            readable_text("  Waves transport energy.  ").as_deref(),
            Some("Waves transport energy.")
        );
    }

    #[test]
    fn binary_and_failed_page_bodies_are_discarded() {
        for body in [
            "6p\u{0}p\u{FFFD}.颴&",
            "Content extraction failed: no suitable content block found.",
            "\u{1}\u{2}\u{3}\u{4}\u{5}\u{6}\u{7}\u{8}\u{9}",
        ] {
            assert!(readable_text(body).is_none(), "{body:?} must be skipped");
        }
    }
}
