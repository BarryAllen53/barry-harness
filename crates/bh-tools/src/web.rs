use std::{net::IpAddr, time::Duration};

use serde_json::Value;

use crate::{ToolOutcome, guard::ToolError, number_arg, string_arg};

const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_CHARS: usize = 60_000;
const TIMEOUT: Duration = Duration::from_secs(20);
const MAX_REDIRECTS: usize = 5;

pub async fn run(args: &Value) -> ToolOutcome {
    let raw = match string_arg(args, "url") {
        Ok(url) => url,
        Err(error) => return ToolOutcome::error(&error),
    };
    match fetch(&raw, args).await {
        Ok(outcome) => outcome,
        Err(error) => ToolOutcome::error(&error),
    }
}

async fn fetch(raw: &str, args: &Value) -> Result<ToolOutcome, ToolError> {
    let url = reqwest::Url::parse(raw).map_err(|error| {
        ToolError::new(
            bh_types::ErrorCode::ToolInvalidInput,
            format!("{raw} is not a usable address: {error}"),
        )
    })?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(ToolError::new(
            bh_types::ErrorCode::ToolInvalidInput,
            "only http and https addresses can be fetched",
        ));
    }
    let mut url = url;
    let mut hops = 0;
    let mut response = loop {
        let (host, addresses) = vet(&url).await?;
        let mut builder = reqwest::Client::builder()
            .timeout(TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("BarryHarness/0.5 (local desktop agent)");
        if host.parse::<IpAddr>().is_err() {
            builder = builder.resolve_to_addrs(&host, &addresses);
        }
        let client = builder.build().map_err(|error| {
            ToolError::new(
                bh_types::ErrorCode::Internal,
                format!("the web client could not start: {error}"),
            )
        })?;
        let response = client
            .get(url.clone())
            .header(
                reqwest::header::ACCEPT,
                "text/html,application/xhtml+xml,text/plain,application/json;q=0.9,*/*;q=0.5",
            )
            .send()
            .await
            .map_err(|error| {
                ToolError::new(
                    bh_types::ErrorCode::ToolFailed,
                    format!("{url} could not be fetched: {error}"),
                )
            })?;
        if !response.status().is_redirection() {
            break response;
        }
        let next = response
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|location| url.join(location).ok());
        hops += 1;
        match next {
            Some(next) if hops <= MAX_REDIRECTS => url = next,
            _ => {
                return Err(ToolError::new(
                    bh_types::ErrorCode::ToolFailed,
                    format!("{url} redirected too many times or to an unusable address"),
                ));
            }
        }
    };
    let status = response.status();
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let final_url = response.url().to_string();
    if !status.is_success() {
        return Err(ToolError::new(
            bh_types::ErrorCode::ToolFailed,
            format!("{final_url} answered with {status}"),
        ));
    }
    let mut bytes = Vec::new();
    let mut truncated = false;
    while let Some(chunk) = response.chunk().await.map_err(|error| {
        ToolError::new(
            bh_types::ErrorCode::ToolFailed,
            format!("{final_url} stopped sending its body: {error}"),
        )
    })? {
        if bytes.len() + chunk.len() > MAX_BYTES {
            let room = MAX_BYTES.saturating_sub(bytes.len());
            bytes.extend_from_slice(&chunk[..room.min(chunk.len())]);
            truncated = true;
            break;
        }
        bytes.extend_from_slice(&chunk);
    }
    let body = String::from_utf8_lossy(&bytes);
    let text = if is_html(&content_type, &body) {
        html_to_text(&body)
    } else if is_textual(&content_type) {
        body.into_owned()
    } else {
        return Err(ToolError::new(
            bh_types::ErrorCode::ToolInvalidInput,
            format!(
                "{final_url} returned {content_type}, which is not text. Use a direct text, JSON or HTML address."
            ),
        ));
    };
    let limit = number_arg(args, "max_chars")
        .ok()
        .flatten()
        .map_or(MAX_CHARS, |value| {
            usize::try_from(value)
                .unwrap_or(MAX_CHARS)
                .clamp(1_000, MAX_CHARS)
        });
    let mut text = squash(&text);
    if text.chars().count() > limit {
        text = text.chars().take(limit).collect::<String>();
        text.push_str("\n\n[the page was longer than this; only the beginning is shown]");
    }
    if truncated {
        text.push_str("\n[the page body was larger than 2 MB and was cut off]");
    }
    let mut summary = format!("{} ({}).", final_url, content_type_if_any(&content_type));
    summary.push_str("\n\n");
    summary.push_str(&text);
    Ok(ToolOutcome {
        content: summary,
        is_error: false,
        media: Vec::new(),
    })
}

fn content_type_if_any(content_type: &str) -> String {
    let kind = content_type.split(';').next().unwrap_or_default().trim();
    if kind.is_empty() {
        "no content type".to_owned()
    } else {
        kind.to_owned()
    }
}

async fn vet(url: &reqwest::Url) -> Result<(String, Vec<std::net::SocketAddr>), ToolError> {
    let denied = |host: &str| {
        ToolError::new(
            bh_types::ErrorCode::PolicyDenied,
            format!("{host} is a local or private address, so it is not fetched"),
        )
    };
    if !matches!(url.scheme(), "http" | "https") {
        return Err(ToolError::new(
            bh_types::ErrorCode::ToolInvalidInput,
            "only http and https addresses can be fetched",
        ));
    }
    let host = url.host_str().unwrap_or_default().to_owned();
    if host.is_empty() || !public_host(&host) {
        return Err(denied(&host));
    }
    let port = url.port_or_known_default().unwrap_or(443);
    let bare = host.trim_matches(|character| character == '[' || character == ']');
    let addresses: Vec<std::net::SocketAddr> = tokio::net::lookup_host((bare, port))
        .await
        .map_err(|error| {
            ToolError::new(
                bh_types::ErrorCode::ToolFailed,
                format!("{host} could not be resolved: {error}"),
            )
        })?
        .collect();
    if addresses.is_empty() || addresses.iter().any(|address| !public_ip(address.ip())) {
        return Err(denied(&host));
    }
    Ok((host, addresses))
}

fn public_host(host: &str) -> bool {
    let host = host
        .trim_matches(|character| character == '[' || character == ']')
        .to_ascii_lowercase();
    if host == "localhost" || host.ends_with(".localhost") {
        return false;
    }
    if let Some((_, suffix)) = host.rsplit_once('.')
        && suffix == "local"
    {
        return false;
    }
    host.parse::<IpAddr>().map_or(true, public_ip)
}

fn public_ip(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => {
            !(address.is_loopback()
                || address.is_private()
                || address.is_link_local()
                || address.is_unspecified()
                || address.is_broadcast()
                || address.is_multicast()
                || address.octets()[0] == 100 && (64..128).contains(&address.octets()[1]))
        }
        IpAddr::V6(address) => {
            if let Some(mapped) = address.to_ipv4_mapped() {
                return public_ip(IpAddr::V4(mapped));
            }
            !(address.is_loopback()
                || address.is_unspecified()
                || address.is_multicast()
                || address.is_unique_local()
                || address.is_unicast_link_local())
        }
    }
}

fn is_html(content_type: &str, body: &str) -> bool {
    content_type.to_ascii_lowercase().contains("html")
        || body
            .trim_start()
            .to_ascii_lowercase()
            .starts_with("<!doctype html")
        || body.trim_start().to_ascii_lowercase().starts_with("<html")
}

fn is_textual(content_type: &str) -> bool {
    let kind = content_type.to_ascii_lowercase();
    kind.is_empty()
        || kind.starts_with("text/")
        || kind.contains("json")
        || kind.contains("xml")
        || kind.contains("javascript")
        || kind.contains("x-yaml")
}

fn html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let lower = html.to_ascii_lowercase();
    let mut index = 0;
    while let Some(start) = lower[index..].find('<') {
        let start = index + start;
        out.push_str(&html[index..start]);
        let Some(end) = lower[start..].find('>') else {
            break;
        };
        let end = start + end;
        let tag = lower[start + 1..end].trim();
        let closing = tag.starts_with('/');
        let name: String = tag
            .trim_start_matches('/')
            .split(|character: char| character.is_whitespace() || character == '>')
            .next()
            .unwrap_or_default()
            .to_owned();
        if matches!(
            name.as_str(),
            "script" | "style" | "noscript" | "template" | "svg"
        ) && let Some(close) = lower[end..].find(&format!("</{name}"))
        {
            index = end + close;
            continue;
        }
        if (closing || name == "br")
            && matches!(
                name.as_str(),
                "p" | "br"
                    | "div"
                    | "li"
                    | "tr"
                    | "h1"
                    | "h2"
                    | "h3"
                    | "h4"
                    | "h5"
                    | "h6"
                    | "section"
                    | "article"
                    | "header"
                    | "footer"
                    | "pre"
                    | "blockquote"
                    | "table"
                    | "ul"
                    | "ol"
            )
        {
            out.push('\n');
        }
        index = end + 1;
    }
    if index < html.len() {
        out.push_str(&html[index..]);
    }
    decode_entities(&out)
}

fn decode_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        let tail = &rest[start..];
        let Some(end) = tail.find(';').filter(|end| *end <= 10) else {
            out.push('&');
            rest = &rest[start + 1..];
            continue;
        };
        let entity = &tail[1..end];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" | "#39" => Some('\''),
            "nbsp" => Some(' '),
            _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                u32::from_str_radix(&entity[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
            }
            _ if entity.starts_with('#') => {
                entity[1..].parse::<u32>().ok().and_then(char::from_u32)
            }
            _ => None,
        };
        if let Some(character) = decoded {
            out.push(character);
            rest = &tail[end + 1..];
        } else {
            out.push('&');
            rest = &rest[start + 1..];
        }
    }
    out.push_str(rest);
    out
}

fn squash(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut blank = 0;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            blank += 1;
            if blank > 1 {
                continue;
            }
        } else {
            blank = 0;
        }
        out.push_str(trimmed);
        out.push('\n');
    }
    out.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::{decode_entities, html_to_text, public_host, squash};

    #[test]
    fn private_and_loopback_hosts_are_refused() {
        for host in [
            "localhost",
            "app.localhost",
            "127.0.0.1",
            "10.1.2.3",
            "192.168.0.5",
            "169.254.169.254",
            "::1",
            "fd00::1",
        ] {
            assert!(!public_host(host), "{host}");
        }
        for host in ["example.com", "8.8.8.8", "93.184.216.34"] {
            assert!(public_host(host), "{host}");
        }
    }

    #[test]
    fn html_becomes_readable_text() {
        let html = "<html><head><style>p{}</style></head><body><h1>Title</h1><p>Hello&nbsp;<b>world</b> &amp; more</p><script>bad()</script><p>Next</p></body></html>";
        let text = squash(&html_to_text(html));
        assert_eq!(text, "Title\nHello world & more\nNext");
    }

    #[test]
    fn entities_decode() {
        assert_eq!(
            decode_entities("a &lt; b &#65; &#x42; &amp;"),
            "a < b A B &"
        );
    }
}
