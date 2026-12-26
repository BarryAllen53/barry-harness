use std::{
    sync::{Mutex, OnceLock, PoisonError},
    time::{Duration, Instant},
};

use base64::Engine as _;
use regex::Regex;
use serde_json::Value;

use crate::guard::ToolError;

const TIMEOUT: Duration = Duration::from_secs(20);
const MAX_RESULTS: u8 = 20;
const COOLDOWN: Duration = Duration::from_secs(600);
const AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
                     (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const SNIPPET_LIMIT: usize = 300;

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

fn cooldown() -> &'static Mutex<Option<Instant>> {
    static COOLDOWN: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
    COOLDOWN.get_or_init(|| Mutex::new(None))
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
    let mut filtered = query.to_owned();
    for (key, prefix) in [("domains", "site:"), ("exclude_domains", "-site:")] {
        if let Some(value) = args.get(key) {
            let domains = value
                .as_array()
                .filter(|items| items.len() <= 10)
                .ok_or_else(|| {
                    ToolError::new(
                        bh_types::ErrorCode::ToolInvalidInput,
                        "provide at most ten domains",
                    )
                })?;
            let mut filters = Vec::new();
            for domain in domains {
                let domain = domain
                    .as_str()
                    .filter(|d| {
                        d.len() <= 253
                            && d.split('.').all(|part| {
                                !part.is_empty()
                                    && part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
                            })
                    })
                    .ok_or_else(|| {
                        ToolError::new(bh_types::ErrorCode::ToolInvalidInput, "invalid domain")
                    })?;
                filters.push(format!("{prefix}{domain}"));
            }
            if !filters.is_empty() {
                filtered.push(' ');
                if key == "domains" && filters.len() > 1 {
                    filtered.push('(');
                    filtered.push_str(&filters.join(" OR "));
                    filtered.push(')');
                } else {
                    filtered.push_str(&filters.join(" "));
                }
            }
        }
    }
    let query = filtered.as_str();
    let wanted = args
        .get("max_results")
        .and_then(crate::lenient_u64)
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
        "bing" => one(Engine::Bing, query, wanted).await,
        _ => chain(query, wanted).await,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Engine {
    DuckDuckGo,
    Bing,
    Searx,
}

impl Engine {
    fn name(self) -> &'static str {
        match self {
            Self::DuckDuckGo => "DuckDuckGo",
            Self::Bing => "Bing",
            Self::Searx => "SearXNG",
        }
    }
}

enum Outcome {
    Hits(Vec<Hit>),
    Empty,
    Blocked(Option<ToolError>),
}

struct Hit {
    title: String,
    url: String,
    snippet: String,
}

async fn one(engine: Engine, query: &str, wanted: u8) -> Result<String, ToolError> {
    match ask(engine, query, wanted).await? {
        Outcome::Hits(hits) => Ok(render(query, engine.name(), &hits)),
        Outcome::Empty => Ok(no_results(query)),
        Outcome::Blocked(error) => Err(error.unwrap_or_else(|| blocked(engine.name()))),
    }
}

async fn chain(query: &str, wanted: u8) -> Result<String, ToolError> {
    let mut notes = Vec::new();
    let mut refused = false;
    if resting() {
        notes.push("DuckDuckGo is resting after it refused a request".to_owned());
    } else {
        match ask(Engine::DuckDuckGo, query, wanted).await {
            Ok(Outcome::Hits(hits)) => return Ok(render(query, Engine::DuckDuckGo.name(), &hits)),
            Ok(Outcome::Empty) => notes.push("DuckDuckGo found nothing".to_owned()),
            Ok(Outcome::Blocked(_)) => {
                rest();
                refused = true;
                notes.push("DuckDuckGo answered with its bot check".to_owned());
            }
            Err(error) => {
                refused = true;
                notes.push(format!("DuckDuckGo failed: {}", error.message));
            }
        }
    }
    match ask(Engine::Bing, query, wanted).await {
        Ok(Outcome::Hits(hits)) => return Ok(render(query, Engine::Bing.name(), &hits)),
        Ok(Outcome::Empty) => notes.push("Bing found nothing".to_owned()),
        Ok(Outcome::Blocked(_)) => {
            refused = true;
            notes.push("Bing answered with a bot check".to_owned());
        }
        Err(error) => {
            refused = true;
            notes.push(format!("Bing failed: {}", error.message));
        }
    }
    if refused {
        return Err(ToolError::new(
            bh_types::ErrorCode::ToolFailed,
            format!(
                "Web search could not reach a working engine for \"{query}\". {}.",
                notes.join("; ")
            ),
        ));
    }
    Ok(no_results(query))
}

fn egress_ok(url: &reqwest::Url, allow_private: bool) -> Result<(), ToolError> {
    let host = url.host_str().unwrap_or_default();
    let private_ok = match crate::egress::check(host) {
        crate::egress::Verdict::Allowed { private_ok } => private_ok,
        crate::egress::Verdict::Denied(reason) => {
            return Err(ToolError::new(bh_types::ErrorCode::PolicyDenied, reason));
        }
    };
    if !allow_private && !private_ok && !crate::web::public_host(host) {
        return Err(ToolError::new(
            bh_types::ErrorCode::PolicyDenied,
            format!("{host} is a local or private address, so it is not fetched"),
        ));
    }
    Ok(())
}

fn parse_http(url: &str, engine: Engine) -> Result<reqwest::Url, ToolError> {
    reqwest::Url::parse(url).map_err(|_| failed_invalid(engine))
}

fn failed_invalid(engine: Engine) -> ToolError {
    ToolError::new(
        bh_types::ErrorCode::ToolInvalidInput,
        format!("the {} address is not valid", engine.name()),
    )
}

async fn ask(engine: Engine, query: &str, wanted: u8) -> Result<Outcome, ToolError> {
    match engine {
        Engine::DuckDuckGo => duckduckgo(query, wanted).await,
        Engine::Bing | Engine::Searx => bing(query, wanted).await,
    }
}

async fn duckduckgo(query: &str, wanted: u8) -> Result<Outcome, ToolError> {
    let client = client()?;
    let landing_url = parse_http(
        &format!("https://duckduckgo.com/?q={}", encode(query)),
        Engine::DuckDuckGo,
    )?;
    egress_ok(&landing_url, false)?;
    let landing = client
        .get(landing_url)
        .header("accept-language", "en-US,en;q=0.9")
        .send()
        .await
        .map_err(|error| failed(error, Engine::DuckDuckGo))?;
    if landing.status().as_u16() != 200 {
        return Ok(Outcome::Blocked(None));
    }
    let page = landing
        .text()
        .await
        .map_err(|error| failed(error, Engine::DuckDuckGo))?;
    let Some(token) = vqd_token(&page) else {
        return Ok(Outcome::Blocked(None));
    };
    let answer_url = parse_http(
        &format!(
            "https://html.duckduckgo.com/html/?q={}&vqd={}",
            encode(query),
            encode(&token)
        ),
        Engine::DuckDuckGo,
    )?;
    egress_ok(&answer_url, false)?;
    let response = client
        .get(answer_url)
        .header("accept-language", "en-US,en;q=0.9")
        .header("referer", "https://duckduckgo.com/")
        .send()
        .await
        .map_err(|error| failed(error, Engine::DuckDuckGo))?;
    if response.status().as_u16() != 200 {
        return Ok(Outcome::Blocked(None));
    }
    let body = response
        .text()
        .await
        .map_err(|error| failed(error, Engine::DuckDuckGo))?;
    if body.contains("anomaly") && !body.contains("result__a") {
        return Ok(Outcome::Blocked(None));
    }
    let hits = duckduckgo_hits(&body, wanted);
    if hits.is_empty() && body.contains("result__a") {
        return Err(unparsed(Engine::DuckDuckGo));
    }
    Ok(if hits.is_empty() {
        Outcome::Empty
    } else {
        Outcome::Hits(hits)
    })
}

async fn bing(query: &str, wanted: u8) -> Result<Outcome, ToolError> {
    let client = client()?;
    let search_url = parse_http(
        &format!(
            "https://www.bing.com/search?q={}&setlang=en&count=10",
            encode(query)
        ),
        Engine::Bing,
    )?;
    egress_ok(&search_url, false)?;
    let response = client
        .get(search_url)
        .header("accept-language", "en-US,en;q=0.9")
        .send()
        .await
        .map_err(|error| failed(error, Engine::Bing))?;
    if response.status().as_u16() != 200 {
        return Ok(Outcome::Blocked(None));
    }
    let body = response
        .text()
        .await
        .map_err(|error| failed(error, Engine::Bing))?;
    let hits = bing_hits(&body, wanted);
    if !hits.is_empty() {
        return Ok(Outcome::Hits(hits));
    }
    if body.contains("b_algo") {
        return Err(unparsed(Engine::Bing));
    }
    Ok(if body.contains("b_no") {
        Outcome::Empty
    } else {
        Outcome::Blocked(None)
    })
}

fn unparsed(engine: Engine) -> ToolError {
    ToolError::new(
        bh_types::ErrorCode::ToolFailed,
        format!(
            "{} answered, but this build could not read the result page; try again or pick another search provider in Settings",
            engine.name()
        ),
    )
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
    egress_ok(&url, true)?;
    let body = client
        .get(url)
        .send()
        .await
        .map_err(|error| failed(error, Engine::Searx))?
        .text()
        .await
        .map_err(|error| failed(error, Engine::Searx))?;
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
        return Ok(no_results(query));
    }
    let hits = results
        .iter()
        .map(|result| Hit {
            title: result
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("Untitled")
                .to_owned(),
            url: result
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            snippet: clipped(
                result
                    .get("content")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            ),
        })
        .collect::<Vec<_>>();
    Ok(render(query, "SearXNG", &hits))
}

fn duckduckgo_hits(body: &str, wanted: u8) -> Vec<Hit> {
    let links = Regex::new(r#"(?s)<a[^>]*class="result__a"[^>]*href="([^"]+)"[^>]*>(.*?)</a>"#)
        .expect("the search link pattern is valid");
    let snippets = Regex::new(r#"(?s)<a[^>]*class="result__snippet"[^>]*>(.*?)</a>"#)
        .expect("the snippet pattern is valid");
    let snippets: Vec<String> = snippets
        .captures_iter(body)
        .map(|capture| clipped(&text(&capture[1])))
        .collect();
    let mut found = Vec::new();
    for (index, capture) in links.captures_iter(body).enumerate() {
        if found.len() >= usize::from(wanted) {
            break;
        }
        let url = direct_url(&capture[1]);
        let title = text(&capture[2]);
        if title.is_empty() || url.is_empty() {
            continue;
        }
        found.push(Hit {
            title,
            url,
            snippet: snippets.get(index).cloned().unwrap_or_default(),
        });
    }
    found
}

fn bing_hits(body: &str, wanted: u8) -> Vec<Hit> {
    let title = Regex::new(r#"(?s)<h2[^>]*>\s*<a[^>]*href="([^"]+)"[^>]*>(.*?)</a>"#)
        .expect("the Bing title pattern is valid");
    let snippet = Regex::new(r#"(?s)<p[^>]*class="b_lineclamp[^"]*"[^>]*>(.*?)</p>"#)
        .expect("the Bing snippet pattern is valid");
    let mut found = Vec::new();
    for block in body.split(r#"class="b_algo""#).skip(1) {
        if found.len() >= usize::from(wanted) {
            break;
        }
        let Some(capture) = title.captures(block) else {
            continue;
        };
        let url = bing_url(&capture[1]);
        let heading = text(&capture[2]);
        if heading.is_empty() || url.is_empty() {
            continue;
        }
        let snippet = snippet
            .captures(block)
            .map_or_default(|capture| clipped(&text(&capture[1])));
        found.push(Hit {
            title: heading,
            url,
            snippet,
        });
    }
    found
}

fn vqd_token(page: &str) -> Option<String> {
    let pattern =
        Regex::new(r#"vqd["']?(?:\s*[:=,]\s*["']?|\s*["']?\s*value=["']?)([A-Za-z0-9_-]+)"#)
            .expect("the vqd pattern is valid");
    pattern
        .captures(page)
        .map(|capture| capture[1].to_owned())
        .filter(|token| !token.is_empty())
}

fn resting() -> bool {
    let until = *cooldown().lock().unwrap_or_else(PoisonError::into_inner);
    until.is_some_and(|until| until > Instant::now())
}

fn rest() {
    *cooldown().lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now() + COOLDOWN);
}

fn render(query: &str, engine: &str, hits: &[Hit]) -> String {
    let lines = hits
        .iter()
        .enumerate()
        .map(|(index, hit)| {
            format!(
                "{}. {}\n   {}\n   {}",
                index + 1,
                hit.title,
                hit.url,
                hit.snippet
            )
        })
        .collect::<Vec<_>>();
    format!(
        "Web results for \"{query}\" ({engine}):\n\n{}",
        lines.join("\n\n")
    )
}

fn no_results(query: &str) -> String {
    format!("No web results found for \"{query}\".")
}

fn blocked(engine: &str) -> ToolError {
    ToolError::new(
        bh_types::ErrorCode::ToolFailed,
        format!(
            "{engine} answered with a bot check instead of results. Try again in a few minutes, or set another provider in Settings."
        ),
    )
}

fn client() -> Result<reqwest::Client, ToolError> {
    reqwest::Client::builder()
        .timeout(TIMEOUT)
        .user_agent(AGENT)
        .build()
        .map_err(|error| {
            ToolError::new(
                bh_types::ErrorCode::Internal,
                format!("the search client could not start: {error}"),
            )
        })
}

fn failed(error: reqwest::Error, engine: Engine) -> ToolError {
    ToolError::new(
        bh_types::ErrorCode::ToolFailed,
        format!(
            "{} could not be reached: {}",
            engine.name(),
            error.without_url()
        ),
    )
}

fn clipped(value: &str) -> String {
    value.chars().take(SNIPPET_LIMIT).collect()
}

fn encode(text: &str) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(text.len());
    for byte in text.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(char::from(*byte));
            }
            b' ' => out.push('+'),
            _ => {
                let _ = write!(out, "%{byte:02X}");
            }
        }
    }
    out
}

fn direct_url(raw: &str) -> String {
    let decoded = absolute(&decode_entities(raw));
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

fn bing_url(raw: &str) -> String {
    let decoded = absolute(&decode_entities(raw));
    let Ok(url) = reqwest::Url::parse(&decoded) else {
        return decoded;
    };
    if !url
        .host_str()
        .is_some_and(|host| host.ends_with("bing.com"))
    {
        return decoded;
    }
    let Some(target) = url
        .query_pairs()
        .find(|(key, _)| key == "u")
        .map(|(_, value)| value.into_owned())
    else {
        return decoded;
    };
    bing_target(&target).unwrap_or(decoded)
}

fn bing_target(value: &str) -> Option<String> {
    let encoded = value.strip_prefix("a1")?;
    let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let bytes = engine.decode(encoded).ok()?;
    let text = String::from_utf8(bytes).ok()?;
    text.starts_with("http").then_some(text)
}

fn absolute(raw: &str) -> String {
    if raw.starts_with("//") {
        format!("https:{raw}")
    } else {
        raw.to_owned()
    }
}

fn text(html: &str) -> String {
    let tags = Regex::new(r"<[^>]+>").expect("the tag pattern is valid");
    decode_entities(&tags.replace_all(html, " "))
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn decode_entities(text: &str) -> String {
    let numeric = Regex::new(r"&#([xX][0-9a-fA-F]+|[0-9]+);").expect("the entity pattern is valid");
    let numbers = numeric.replace_all(text, |capture: &regex::Captures<'_>| {
        let digits = &capture[1];
        let code = digits.strip_prefix(['x', 'X']).map_or_else(
            || digits.parse().ok(),
            |hex| u32::from_str_radix(hex, 16).ok(),
        );
        code.and_then(char::from_u32)
            .map_or_else(|| capture[0].to_owned(), String::from)
    });
    numbers
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&hellip;", "\u{2026}")
        .replace("&ndash;", "\u{2013}")
        .replace("&mdash;", "\u{2014}")
        .replace("&amp;", "&")
}

pub async fn many(args: &Value) -> Result<String, ToolError> {
    let queries = args["queries"]
        .as_array()
        .filter(|q| {
            (1..=4).contains(&q.len())
                && q.iter().all(|v| {
                    v.as_str()
                        .is_some_and(|s| !s.trim().is_empty() && s.len() <= 2000)
                })
        })
        .ok_or_else(|| {
            ToolError::new(
                bh_types::ErrorCode::ToolInvalidInput,
                "provide 1 to 4 nonempty search queries",
            )
        })?;
    let results = futures_util::future::join_all(queries.iter().map(|query| async move {
        let input = serde_json::json!({"query":query,"max_results":args["max_results"]});
        run(&input).await
    }))
    .await;
    let failed = results.iter().all(Result::is_err);
    let output = results
        .into_iter()
        .enumerate()
        .map(|(i, result)| {
            format!(
                "Search {}: {}",
                i + 1,
                result.unwrap_or_else(|e| format!("Error: {}", e.message))
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    if failed {
        return Err(ToolError::new(bh_types::ErrorCode::ToolFailed, output));
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use base64::Engine as _;

    use super::{
        bing_hits, bing_target, bing_url, decode_entities, direct_url, encode, text, vqd_token,
    };

    #[test]
    fn a_query_is_percent_encoded() {
        assert_eq!(encode("rust asenkron & test"), "rust+asenkron+%26+test");
        assert_eq!(encode("café"), "caf%C3%A9");
    }

    #[test]
    fn html_is_reduced_to_readable_text() {
        assert_eq!(text("<b>Hello</b> &amp; <i>world</i>"), "Hello & world");
    }

    #[test]
    fn entities_are_decoded() {
        assert_eq!(decode_entities("&lt;a&gt;&quot;b&quot;"), "<a>\"b\"");
    }

    #[test]
    fn an_ampersand_is_decoded_last_and_numeric_entities_are_read() {
        assert_eq!(decode_entities("&amp;lt;b&amp;gt;"), "&lt;b&gt;");
        assert_eq!(
            decode_entities("it&#8217;s &#x2014; &#350;"),
            "it\u{2019}s \u{2014} \u{15e}"
        );
        assert_eq!(
            decode_entities("&#99999999999; stays"),
            "&#99999999999; stays"
        );
    }

    #[test]
    fn duckduckgo_redirects_are_unwrapped() {
        assert_eq!(
            direct_url("https://duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.com%2Fa&rut=x"),
            "https://example.com/a"
        );
    }

    #[test]
    fn a_protocol_relative_duckduckgo_redirect_is_unwrapped() {
        assert_eq!(
            direct_url("//duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.com%2Fb&rut=1"),
            "https://example.com/b"
        );
    }

    #[test]
    fn the_vqd_token_is_read_from_the_landing_page() {
        assert_eq!(
            vqd_token(r#"<input name="vqd" value="4-1234567890123">"#).as_deref(),
            Some("4-1234567890123")
        );
        assert_eq!(
            vqd_token(r#"{ds="",sfq="",iar="",vqd="4-318909670005108161560604852107067529369",safe_ddg=0}"#)
                .as_deref(),
            Some("4-318909670005108161560604852107067529369")
        );
        assert_eq!(
            vqd_token("https://duckduckgo.com/html/?q=rust&vqd=4-777&bing_market=en-US").as_deref(),
            Some("4-777")
        );
        assert_eq!(vqd_token("<html>no token</html>"), None);
    }

    #[test]
    fn bing_result_blocks_become_hits() {
        let target = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode("https://example.com/bing-target");
        let body = format!(
            r#"<ol><li class="b_algo"><h2><a href="https://www.bing.com/ck/a?!&amp;&amp;u=a1{target}&amp;ntb=1">Rust <strong>search</strong></a></h2><div><p class="b_lineclamp4">A snippet about the page.</p></div></li><li class="b_algo"><h2><a href="https://second.example/">Second</a></h2></li></ol>"#
        );
        let hits = bing_hits(&body, 6);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].title, "Rust search");
        assert_eq!(hits[0].url, "https://example.com/bing-target");
        assert_eq!(hits[0].snippet, "A snippet about the page.");
        assert_eq!(hits[1].url, "https://second.example/");
    }

    #[test]
    fn bing_redirects_are_unwrapped_and_plain_links_are_kept() {
        let target =
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode("https://example.com/a");
        assert_eq!(
            bing_url(&format!(
                "https://www.bing.com/ck/a?!&amp;&amp;p=xyz&amp;u=a1{target}&amp;ntb=1"
            )),
            "https://example.com/a"
        );
        assert_eq!(
            bing_url("https://example.com/plain"),
            "https://example.com/plain"
        );
    }

    #[test]
    fn a_redirect_without_a_target_is_left_alone() {
        assert_eq!(
            bing_url("https://www.bing.com/ck/a?!&amp;&amp;p=xyz"),
            "https://www.bing.com/ck/a?!&&p=xyz"
        );
        assert_eq!(bing_target("x1https://example.com"), None);
    }

    #[tokio::test]
    #[ignore = "needs the network"]
    async fn a_live_duckduckgo_search_returns_numbered_results() {
        super::configure("duckduckgo", "", 3);
        let text = super::run(&serde_json::json!({ "query": "rust programming language" }))
            .await
            .unwrap_or_else(|error| panic!("{}", error.message));
        assert!(
            text.contains("(DuckDuckGo)") || text.contains("(Bing)"),
            "{text}"
        );
        assert!(text.contains("1. "), "{text}");
        assert!(text.contains("   https://"), "{text}");
    }

    #[tokio::test]
    #[ignore = "needs the network"]
    async fn a_live_bing_search_returns_numbered_results() {
        super::configure("bing", "", 3);
        let text = super::run(&serde_json::json!({ "query": "rust programming language" }))
            .await
            .unwrap_or_else(|error| panic!("{}", error.message));
        assert!(text.contains("(Bing)"), "{text}");
        assert!(text.contains("1. "), "{text}");
        assert!(text.contains("   https://"), "{text}");
    }

    #[tokio::test]
    #[ignore = "needs the network"]
    async fn a_resting_duckduckgo_still_answers_through_bing() {
        super::rest();
        super::configure("duckduckgo", "", 3);
        let text = super::run(&serde_json::json!({ "query": "rust programming language" }))
            .await
            .unwrap_or_else(|error| panic!("{}", error.message));
        assert!(text.contains("(Bing)"), "{text}");
        assert!(text.contains("1. "), "{text}");
    }
}
