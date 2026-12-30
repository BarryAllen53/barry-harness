use std::{fmt::Write as _, net::IpAddr, time::Duration};

use serde_json::Value;

use crate::{ToolOutcome, guard::ToolError, number_arg, string_arg};

const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_CHARS: usize = 60_000;
const TIMEOUT: Duration = Duration::from_secs(20);
const MAX_REDIRECTS: usize = 5;

const OPEN_IN_BROWSER: &str = "To see or use this page, open it with a browser MCP server or with browser_session, action open.";
const BARE_PAGE_CHARS: usize = 300;

fn needs_browser(text: &str) -> bool {
    text.chars().count() < BARE_PAGE_CHARS
}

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
            if matches!(status.as_u16(), 401 | 403 | 429) {
                format!("{final_url} answered with {status}. {OPEN_IN_BROWSER}")
            } else {
                format!("{final_url} answered with {status}")
            },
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
    let body = decode(&content_type, &bytes);
    let format = args["format"].as_str().unwrap_or("text");
    let scripted = format == "text" && is_html(&content_type, &body) && body.contains("<script");
    let text = if format == "pdf" {
        if truncated || !bytes.starts_with(b"%PDF-") {
            return Err(invalid("expected a complete PDF of at most 2 MiB"));
        }
        let page = number_arg(args, "page")?;
        let data = bytes.clone();
        let pages =
            tokio::task::spawn_blocking(move || pdf_extract::extract_text_from_mem_by_pages(&data))
                .await
                .map_err(|e| invalid(e.to_string()))?
                .map_err(|e| invalid(e.to_string()))?;
        let text = if let Some(n) = page {
            let index = n
                .checked_sub(1)
                .and_then(|i| usize::try_from(i).ok())
                .ok_or_else(|| invalid("invalid PDF page"))?;
            pages
                .get(index)
                .ok_or_else(|| invalid("page out of range"))?
                .clone()
        } else {
            pages.join("\n")
        };
        if text.trim().is_empty() {
            return Err(invalid("no extractable PDF text"));
        }
        text
    } else if format == "links" {
        if !is_html(&content_type, &body) {
            return Err(invalid("links require an HTML response"));
        }
        links(&url, &body)?
    } else if format != "text" {
        return Err(invalid("unsupported web format"));
    } else if is_html(&content_type, &body) {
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
    let bare = scripted && needs_browser(&text);
    if let Some(pattern) = crate::optional_string(args, "find")? {
        let needle = pattern.trim().to_lowercase();
        if needle.is_empty() {
            return Err(ToolError::new(
                bh_types::ErrorCode::ToolInvalidInput,
                "find must contain text",
            ));
        }
        let matches: Vec<_> = text
            .lines()
            .enumerate()
            .filter(|(_, line)| line.to_lowercase().contains(&needle))
            .take(100)
            .map(|(index, line)| format!("{}: {}", index + 1, line))
            .collect();
        text = if matches.is_empty() {
            "No matching lines in the fetched text.".to_owned()
        } else {
            matches.join("\n")
        };
    }
    let offset =
        usize::try_from(number_arg(args, "offset")?.unwrap_or_default()).unwrap_or(usize::MAX);
    if offset > 0 {
        text = text.chars().skip(offset).collect();
    }
    if text.chars().count() > limit {
        text = text.chars().take(limit).collect::<String>();
        let _ = write!(
            text,
            "\n\n[continue with offset {}]",
            offset.saturating_add(limit)
        );
    }
    if truncated {
        text.push_str("\n[the page body was larger than 2 MB and was cut off]");
    }
    let mut summary = format!("{} ({}).", final_url, content_type_if_any(&content_type));
    if bare {
        let _ = write!(
            summary,
            "\n[This page shows almost no text without JavaScript. {OPEN_IN_BROWSER}]"
        );
    }
    summary.push_str("\n\n");
    summary.push_str(&text);
    Ok(ToolOutcome {
        content: summary,
        is_error: false,
        media: Vec::new(),
    })
}

fn charset_label(text: &str) -> Option<&str> {
    let at = text.to_ascii_lowercase().find("charset=")? + "charset=".len();
    let label = text[at..].trim_start_matches(['"', '\'', ' ']);
    let end = label
        .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':' | '.')))
        .unwrap_or(label.len());
    Some(&label[..end])
}

fn decode<'a>(content_type: &str, bytes: &'a [u8]) -> std::borrow::Cow<'a, str> {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]);
    let declared = charset_label(content_type).or_else(|| {
        is_html(content_type, &head)
            .then(|| charset_label(&head))
            .flatten()
    });
    let encoding = declared
        .and_then(|label| encoding_rs::Encoding::for_label(label.as_bytes()))
        .unwrap_or(encoding_rs::UTF_8);
    encoding.decode(bytes).0
}

fn content_type_if_any(content_type: &str) -> String {
    let kind = content_type.split(';').next().unwrap_or_default().trim();
    if kind.is_empty() {
        "no content type".to_owned()
    } else {
        kind.to_owned()
    }
}

pub(crate) async fn vet(
    url: &reqwest::Url,
) -> Result<(String, Vec<std::net::SocketAddr>), ToolError> {
    let denied = |host: &str| {
        ToolError::new(
            bh_types::ErrorCode::PolicyDenied,
            format!(
                "{host} is a local or private address, so it is not fetched. {OPEN_IN_BROWSER}"
            ),
        )
    };
    if !matches!(url.scheme(), "http" | "https") {
        return Err(ToolError::new(
            bh_types::ErrorCode::ToolInvalidInput,
            "only http and https addresses can be fetched",
        ));
    }
    let host = url.host_str().unwrap_or_default().to_owned();
    if host.is_empty() {
        return Err(denied(&host));
    }
    let private_ok = match crate::egress::check(&host) {
        crate::egress::Verdict::Allowed { private_ok } => private_ok,
        crate::egress::Verdict::Denied(reason) => {
            return Err(ToolError::new(bh_types::ErrorCode::PolicyDenied, reason));
        }
    };
    if !private_ok && !public_host(&host) {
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
    if addresses.is_empty() {
        if private_ok {
            return Err(ToolError::new(
                bh_types::ErrorCode::ToolFailed,
                format!("{host} could not be resolved"),
            ));
        }
        return Err(denied(&host));
    }
    if !private_ok && addresses.iter().any(|address| !public_ip(address.ip())) {
        return Err(denied(&host));
    }
    Ok((host, addresses))
}

pub(crate) fn public_host(host: &str) -> bool {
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
                || address.octets()[0] == 100 && (64..128).contains(&address.octets()[1])
                || address.octets()[0] == 198 && matches!(address.octets()[1], 18 | 19)
                || address.octets()[..3] == [192, 0, 0]
                || address.octets()[0] == 0
                || address.octets()[0] >= 240)
        }
        IpAddr::V6(address) => {
            if let Some(mapped) = address.to_ipv4_mapped() {
                return public_ip(IpAddr::V4(mapped));
            }
            let segments = address.segments();
            if segments[..6] == [0x64, 0xff9b, 0, 0, 0, 0] || segments[0] == 0x2002 {
                let [high, low] = if segments[0] == 0x2002 {
                    [segments[1], segments[2]]
                } else {
                    [segments[6], segments[7]]
                };
                let [a, b] = high.to_be_bytes();
                let [c, d] = low.to_be_bytes();
                return public_ip(IpAddr::V4(std::net::Ipv4Addr::new(a, b, c, d)));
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

pub(crate) fn html_to_text(html: &str) -> String {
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

fn invalid(message: impl Into<String>) -> ToolError {
    ToolError::new(bh_types::ErrorCode::ToolInvalidInput, message)
}

fn links(base: &reqwest::Url, html: &str) -> Result<String, ToolError> {
    let href =
        regex::Regex::new(r#"(?is)<a\s+[^>]*?\bhref\s*=\s*(?:"([^"]+)"|'([^']+)'|([^\s>]+))"#)
            .map_err(|e| invalid(e.to_string()))?;
    let mut seen = std::collections::HashSet::new();
    let mut output = Vec::new();
    for hit in href.captures_iter(html).take(5000) {
        let Some(raw) = hit.iter().skip(1).flatten().next() else {
            continue;
        };
        if let Ok(mut link) = base.join(&decode_entities(raw.as_str()))
            && matches!(link.scheme(), "http" | "https")
            && link.username().is_empty()
            && link.password().is_none()
        {
            link.set_fragment(None);
            if seen.insert(link.clone()) {
                output.push(link.to_string());
            }
        }
        if output.len() >= 300 {
            break;
        }
    }
    Ok(output.join("\n"))
}

pub async fn compare(args: &Value) -> Result<String, ToolError> {
    let urls = args["urls"]
        .as_array()
        .filter(|urls| (2..=4).contains(&urls.len()) && urls.iter().all(Value::is_string))
        .ok_or_else(|| invalid("provide two to four URLs"))?;
    let results = futures_util::future::join_all(urls.iter().map(|url| async move {
        let mut input = serde_json::json!({"url":url,"max_chars":4500});
        if let Some(find) = args.get("find") {
            input["find"] = find.clone();
        }
        run(&input).await
    }))
    .await;
    let failed = results.iter().all(|r| r.is_error);
    let output = results
        .into_iter()
        .enumerate()
        .map(|(i, r)| {
            format!(
                "Source {}{}: {}",
                i + 1,
                if r.is_error { " failed" } else { "" },
                r.content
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
    use super::{decode_entities, html_to_text, needs_browser, public_host, squash};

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
    fn a_page_without_text_is_sent_to_the_browser() {
        let shell = "<html><body><div id=\"root\">Loading</div><script src=\"app.js\"></script></body></html>";
        assert!(needs_browser(&squash(&html_to_text(shell))));
        let article = format!("<p>{}</p>", "word ".repeat(100));
        assert!(!needs_browser(&squash(&html_to_text(&article))));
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
    #[test]
    fn link_extraction_resolves_paths_and_drops_unsafe_schemes() {
        let base = reqwest::Url::parse("https://example.org/path/").unwrap();
        let html = r#"<a href="next#part">Next</a><a href='next'>again</a><a href="javascript:void(0)">ignored</a><a href="/x?a=b&amp;c=d">x</a>"#;
        assert_eq!(
            super::links(&base, html).unwrap(),
            "https://example.org/path/next\nhttps://example.org/x?a=b&c=d"
        );
    }

    #[test]
    fn a_page_is_read_in_the_encoding_it_names() {
        let turkish = b"<html><meta charset=\"windows-1254\"><p>\xdeeker \xe7ay</p>";
        assert!(super::decode("text/html", turkish).contains("Şeker çay"));
        let bare = b"\xdeeker";
        assert_eq!(
            super::decode("text/plain; charset=iso-8859-9", bare),
            "Şeker"
        );
        assert_eq!(super::decode("text/html", "çay".as_bytes()), "çay");
    }

    #[test]
    fn reserved_and_translated_addresses_are_not_public() {
        for address in [
            "0.1.2.3",
            "198.18.0.1",
            "240.0.0.1",
            "192.0.0.8",
            "64:ff9b::7f00:1",
            "2002:7f00:1::",
        ] {
            assert!(!super::public_ip(address.parse().unwrap()), "{address}");
        }
        assert!(super::public_ip("64:ff9b::808:808".parse().unwrap()));
        assert!(super::public_ip("8.8.8.8".parse().unwrap()));
    }
}
