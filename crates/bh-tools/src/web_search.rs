use std::{
    sync::{Mutex, OnceLock, PoisonError},
    time::Duration,
};

use regex::Regex;
use serde_json::Value;

use crate::guard::ToolError;

const TIMEOUT: Duration = Duration::from_secs(20);
const MAX_RESULTS: u8 = 10;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub provider: String,
    pub endpoint: String,
    pub max_results: u8,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            provider: "duckduckgo".to_owned(),
            endpoint: String::new(),
            max_results: 6,
        }
    }
}

fn config() -> &'static Mutex<Config> {
    static CONFIG: OnceLock<Mutex<Config>> = OnceLock::new();
    CONFIG.get_or_init(|| Mutex::new(Config::default()))
}

pub fn configure(provider: &str, endpoint: &str, max_results: u8) {
    let mut current = config().lock().unwrap_or_else(PoisonError::into_inner);
    current.provider = String::from(provider);
    current.endpoint = String::from(endpoint);
    current.max_results = max_results.clamp(1, MAX_RESULTS);
}

pub async fn run(args: &Value) -> Result<String, ToolError> {
    let query = args
        .get("query")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|query| !query.is_empty())
        .ok_or_else(|| {
            ToolError::new(
                bh_types::ErrorCode::ToolInvalidInput,
                "query must be a non-empty string",
            )
        })?;
    if query.len() > 2_000 {
        return Err(ToolError::new(
            bh_types::ErrorCode::ToolInvalidInput,
            "query is too long",
        ));
    }
    let wanted = args
        .get("max_results")
        .and_then(Value::as_u64)
        .and_then(|value| u8::try_from(value).ok())
        .unwrap_or_else(|| config().lock().map_or(6, |config| config.max_results))
        .clamp(1, MAX_RESULTS);
    let current = config()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    match current.provider.as_str() {
        "disabled" => Err(ToolError::new(
            bh_types::ErrorCode::ToolInvalidInput,
            "web search is disabled in Settings.",
        )),
        "searx" => searx(&current.endpoint, query, wanted).await,
        _ => duckduckgo(query, wanted).await,
    }
}

async fn duckduckgo(query: &str, wanted: u8) -> Result<String, ToolError> {
    let client = client()?;
    let mut url = reqwest::Url::parse("https://html.duckduckgo.com/html/").map_err(|error| {
        ToolError::new(
            bh_types::ErrorCode::Internal,
            format!("the search address is invalid: {error}"),
        )
    })?;
    url.query_pairs_mut().append_pair("q", query);
    let body = client
        .get(url)
        .send()
        .await
        .map_err(|error| failed(error, "DuckDuckGo"))?
        .text()
        .await
        .map_err(|error| failed(error, "DuckDuckGo"))?;
    let links = Regex::new(r#"(?s)<a[^>]*class="result__a"[^>]*href="([^"]+)"[^>]*>(.*?)</a>"#)
        .expect("the search link pattern is valid");
    let snippets = Regex::new(r#"(?s)<a[^>]*class="result__snippet"[^>]*>(.*?)</a>"#)
        .expect("the snippet pattern is valid");
    let snippets: Vec<String> = snippets
        .captures_iter(&body)
        .map(|capture| text(&capture[1]))
        .collect();
    let mut found = Vec::new();
    for (index, capture) in links.captures_iter(&body).enumerate() {
        if found.len() >= usize::from(wanted) {
            break;
        }
        let url = direct_url(&capture[1]);
        let title = text(&capture[2]);
        if title.is_empty() || url.is_empty() {
            continue;
        }
        let snippet = snippets
            .get(index)
            .cloned()
            .unwrap_or_default()
            .chars()
            .take(300)
            .collect::<String>();
        found.push(format!(
            "{}. {title}\n   {url}\n   {snippet}",
            found.len() + 1
        ));
    }
    if found.is_empty() {
        return Ok(format!("No web results found for \"{query}\"."));
    }
    Ok(format!(
        "Web results for \"{query}\":\n\n{}",
        found.join("\n\n")
    ))
}

async fn searx(endpoint: &str, query: &str, wanted: u8) -> Result<String, ToolError> {
    if endpoint.trim().is_empty() {
        return Err(ToolError::new(
            bh_types::ErrorCode::ToolInvalidInput,
            "SearXNG needs an endpoint such as http://127.0.0.1:8080.",
        ));
    }
    let client = client()?;
    let base = endpoint.trim().trim_end_matches('/');
    let mut url = reqwest::Url::parse(&format!("{base}/search")).map_err(|error| {
        ToolError::new(
            bh_types::ErrorCode::ToolInvalidInput,
            format!("the SearXNG endpoint is invalid: {error}"),
        )
    })?;
    url.query_pairs_mut()
        .append_pair("q", query)
        .append_pair("format", "json")
        .append_pair("safesearch", "0");
    let body = client
        .get(url)
        .send()
        .await
        .map_err(|error| failed(error, "SearXNG"))?
        .text()
        .await
        .map_err(|error| failed(error, "SearXNG"))?;
    let parsed: Value = serde_json::from_str(&body).map_err(|error| {
        ToolError::new(
            bh_types::ErrorCode::ProviderProtocol,
            format!("SearXNG did not return JSON: {error}"),
        )
    })?;
    let results = parsed
        .get("results")
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |results| {
            results.iter().take(usize::from(wanted)).collect()
        });
    if results.is_empty() {
        return Ok(format!("No web results found for \"{query}\"."));
    }
    let lines = results
        .iter()
        .enumerate()
        .map(|(index, result)| {
            format!(
                "{}. {}\n   {}\n   {}",
                index + 1,
                result
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("Untitled"),
                result.get("url").and_then(Value::as_str).unwrap_or(""),
                result
                    .get("content")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .chars()
                    .take(300)
                    .collect::<String>()
            )
        })
        .collect::<Vec<_>>();
    Ok(format!(
        "Web results for \"{query}\":\n\n{}",
        lines.join("\n\n")
    ))
}

fn client() -> Result<reqwest::Client, ToolError> {
    reqwest::Client::builder()
        .timeout(TIMEOUT)
        .user_agent("BarryHarness/0.6 (web search)")
        .build()
        .map_err(|error| {
            ToolError::new(
                bh_types::ErrorCode::Internal,
                format!("the search client could not start: {error}"),
            )
        })
}

fn failed(error: reqwest::Error, provider: &str) -> ToolError {
    ToolError::new(
        bh_types::ErrorCode::ToolFailed,
        format!("{provider} could not be reached: {}", error.without_url()),
    )
}

fn direct_url(raw: &str) -> String {
    let decoded = decode_entities(raw);
    if let Ok(url) = reqwest::Url::parse(&decoded)
        && let Some(value) = url
            .query_pairs()
            .find(|(key, _)| key == "uddg")
            .map(|(_, value)| value.into_owned())
    {
        return decode_entities(&value);
    }
    decoded
}

fn text(html: &str) -> String {
    let tags = Regex::new(r"<[^>]+>").expect("the tag pattern is valid");
    decode_entities(&tags.replace_all(html, " "))
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn decode_entities(text: &str) -> String {
    text.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#x27;", "'")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
}

#[cfg(test)]
mod tests {
    use super::{decode_entities, direct_url, text};

    #[test]
    fn html_is_reduced_to_readable_text() {
        assert_eq!(text("<b>Hello</b> &amp; <i>world</i>"), "Hello & world");
    }

    #[test]
    fn entities_are_decoded() {
        assert_eq!(decode_entities("&lt;a&gt;&quot;b&quot;"), "<a>\"b\"");
    }

    #[test]
    fn duckduckgo_redirects_are_unwrapped() {
        assert_eq!(
            direct_url("https://duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.com%2Fa&rut=x"),
            "https://example.com/a"
        );
    }
}
