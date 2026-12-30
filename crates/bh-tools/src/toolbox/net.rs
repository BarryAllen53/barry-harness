use std::{fmt::Write as _, net::IpAddr, time::Duration};

use reqwest::{Method, Url, header::HeaderMap};
use serde_json::Value;

use super::{
    Entry, Outcome, Run, clip, failed, fixed, invalid, limit, report, size, strings,
    text::entities, tool,
};
use crate::{guard::ToolError, optional_string, string_arg};

const MAX_BODY: usize = 4 * 1024 * 1024;
const MAX_REGISTRY: usize = 64 * 1024 * 1024;
const SHOWN_BODY: usize = 16_000;
const MAX_HOPS: usize = 8;

pub(super) const TOOLS: &[Entry] = &[
    tool!(Ask "web_inspect" "headers", "Show the response headers of an address and judge its security headers.", "url* s Address", Run::Web),
    tool!(Ask "web_inspect" "redirects", "Follow an address step by step and show every redirect.", "url* s Address", Run::Web),
    tool!(Ask "web_inspect" "metadata", "Read the title, description, canonical address, social preview, languages and structured data of a page.", "url* s Address", Run::Web),
    tool!(Ask "web_inspect" "outline", "Show the headings and landmarks of a page in order.", "url* s Address", Run::Web),
    tool!(Ask "web_inspect" "tables", "Read the tables of a page as rows.", "url* s Address; limit i Most rows, default 200", Run::Web),
    tool!(Ask "web_inspect" "forms", "List the forms of a page with fields, types and where they send data.", "url* s Address", Run::Web),
    tool!(Ask "web_inspect" "broken_links", "Test the links of a page and list the ones that fail.", "url* s Address; limit i Most links, default 40, at most 100", Run::Web),
    tool!(Ask "web_inspect" "sitemap", "List the addresses of a site from its sitemap.", "url* s Site or sitemap address; contains s Only addresses with this text; limit i Most rows, default 200", Run::Web),
    tool!(Ask "web_inspect" "robots", "Show what robots.txt and llms.txt say about a site.", "url* s Site address", Run::Web),
    tool!(Ask "web_inspect" "feed", "List the newest entries of an RSS or Atom feed.", "url* s Feed address, or a page that names one; limit i Most rows, default 30", Run::Web),
    tool!(Ask "web_inspect" "dns", "Resolve a host name to its addresses.", "host* s Host name", Run::Web),
    tool!(Ask "web_inspect" "request", "Send one HTTP request and show status, headers, time and body. Works with public addresses and with a server on this computer, to test an API you build.", "url* s Address; method GET|POST|PUT|PATCH|DELETE|HEAD|OPTIONS Default GET; headers o Names and values; body s Body text; json o JSON body instead of body; expect_status n Fail when the status differs", Run::Web),
];

struct Page {
    url: Url,
    status: u16,
    headers: HeaderMap,
    body: String,
    hops: Vec<String>,
}

struct Call<'a> {
    most: usize,
    method: Method,
    headers: &'a [(String, String)],
    body: Option<String>,
    local: bool,
    follow: bool,
}

impl Default for Call<'_> {
    fn default() -> Self {
        Self {
            most: MAX_BODY,
            method: Method::GET,
            headers: &[],
            body: None,
            local: false,
            follow: true,
        }
    }
}

pub(super) fn address(raw: &str) -> Result<Url, ToolError> {
    let raw = raw.trim();
    let full = if raw.contains("://") {
        raw.to_owned()
    } else {
        format!("https://{raw}")
    };
    let url = Url::parse(&full)
        .map_err(|error| invalid(format!("{raw} is not a usable address: {error}")))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(invalid("only http and https addresses work"));
    }
    Ok(url)
}

pub(super) fn is_local(url: &Url) -> bool {
    url.host_str().is_some_and(|host| {
        let host = host.trim_matches(['[', ']']);
        host == "localhost"
            || host.ends_with(".localhost")
            || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
    })
}

pub(super) async fn client(url: &Url, local: bool) -> Result<reqwest::Client, ToolError> {
    let builder = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("BarryHarness/0.5 (local desktop agent)");
    let builder = if local && is_local(url) {
        if let crate::egress::Verdict::Denied(reason) =
            crate::egress::check(url.host_str().unwrap_or_default())
        {
            return Err(ToolError::new(bh_types::ErrorCode::PolicyDenied, reason));
        }
        builder.no_proxy()
    } else {
        let (host, addresses) = crate::web::vet(url).await?;
        if host.trim_matches(['[', ']']).parse::<IpAddr>().is_ok() {
            builder
        } else {
            builder.resolve_to_addrs(&host, &addresses)
        }
    };
    builder.build().map_err(|error| failed(error.to_string()))
}

async fn send(url: Url, call: Call<'_>) -> Result<Page, ToolError> {
    let mut url = url;
    let mut hops = Vec::new();
    loop {
        let mut request = client(&url, call.local)
            .await?
            .request(call.method.clone(), url.clone());
        for (name, value) in call.headers {
            request = request.header(name, value);
        }
        if let Some(body) = &call.body {
            request = request.body(body.clone());
        }
        let mut response = request
            .send()
            .await
            .map_err(|error| failed(format!("{url} could not be reached: {error}")))?;
        let status = response.status();
        let next = response
            .headers()
            .get(reqwest::header::LOCATION)
            .filter(|_| status.is_redirection())
            .and_then(|value| value.to_str().ok())
            .and_then(|location| url.join(location).ok());
        if let (Some(next), true) = (next, call.follow) {
            hops.push(format!("{} {url}", status.as_u16()));
            if hops.len() > MAX_HOPS {
                return Err(failed(format!(
                    "more than {MAX_HOPS} redirects:\n{}",
                    hops.join("\n")
                )));
            }
            url = next;
            continue;
        }
        let headers = response.headers().clone();
        let mut data = Vec::new();
        while let Some(part) = response
            .chunk()
            .await
            .map_err(|error| failed(error.to_string()))?
        {
            data.extend_from_slice(&part[..part.len().min(call.most - data.len())]);
            if data.len() == call.most {
                break;
            }
        }
        return Ok(Page {
            url,
            status: status.as_u16(),
            headers,
            body: String::from_utf8_lossy(&data).into_owned(),
            hops,
        });
    }
}

async fn page(args: &Value) -> Result<Page, ToolError> {
    let found = send(address(&string_arg(args, "url")?)?, Call::default()).await?;
    if found.status >= 400 {
        return Err(failed(format!(
            "{} answered with {}. If it needs a sign-in or JavaScript, open it in the browser",
            found.url, found.status
        )));
    }
    Ok(found)
}

pub(super) async fn raw(url: &str) -> Outcome {
    let found = send(address(url)?, Call::default()).await?;
    if found.status == 200 {
        Ok(found.body)
    } else {
        Err(failed(format!(
            "{} answered with {}",
            found.url, found.status
        )))
    }
}

pub(super) async fn json(url: &str, body: Option<String>) -> Result<Value, ToolError> {
    let headers = [
        ("content-type".to_owned(), "application/json".to_owned()),
        ("accept".to_owned(), "application/json".to_owned()),
    ];
    let method = if body.is_some() {
        Method::POST
    } else {
        Method::GET
    };
    let found = send(
        address(url)?,
        Call {
            method,
            headers: &headers,
            body,
            most: MAX_REGISTRY,
            ..Call::default()
        },
    )
    .await?;
    if found.status == 404 {
        return Err(invalid(format!(
            "{} knows no such entry",
            found.url.host_str().unwrap_or_default()
        )));
    }
    if found.status >= 400 {
        return Err(failed(format!(
            "{} answered with {}",
            found.url, found.status
        )));
    }
    serde_json::from_str(&found.body)
        .map_err(|error| failed(format!("{} sent unreadable JSON: {error}", found.url)))
}

pub(super) async fn run(action: &str, args: &Value) -> Outcome {
    match action {
        "headers" => Ok(headers(
            &send(address(&string_arg(args, "url")?)?, Call::default()).await?,
        )),
        "redirects" => {
            let found = send(address(&string_arg(args, "url")?)?, Call::default()).await?;
            let mut steps = found.hops;
            steps.push(format!("{} {}", found.status, found.url));
            Ok(steps.join("\n"))
        }
        "metadata" => Ok(metadata(&page(args).await?)),
        "outline" => Ok(outline(&page(args).await?.body)),
        "tables" => Ok(tables(&page(args).await?.body, limit(args, 200)?)),
        "forms" => Ok(forms(&page(args).await?)),
        "broken_links" => broken(args).await,
        "sitemap" => sitemap(args).await,
        "robots" => robots(args).await,
        "feed" => feed(args).await,
        "dns" => dns(args).await,
        "request" => request(args).await,
        other => Err(invalid(format!("unknown action {other}"))),
    }
}

fn headers(page: &Page) -> String {
    const WANTED: [(&str, &str); 6] = [
        (
            "strict-transport-security",
            "browsers may still use plain http",
        ),
        (
            "content-security-policy",
            "injected scripts are not limited",
        ),
        ("x-content-type-options", "browsers may guess file types"),
        ("referrer-policy", "full addresses may leak to other sites"),
        (
            "permissions-policy",
            "camera, microphone and location are not limited",
        ),
        ("x-frame-options", "other sites may frame this page"),
    ];
    let mut text = format!("{} {}\n", page.status, page.url);
    for (name, value) in &page.headers {
        let shown = if name == "set-cookie" {
            let raw = value.to_str().unwrap_or_default();
            let cookie = raw.split('=').next().unwrap_or_default();
            let lower = raw.to_lowercase();
            let flags: Vec<&str> = ["httponly", "secure", "samesite"]
                .into_iter()
                .filter(|flag| !lower.contains(flag))
                .collect();
            if flags.is_empty() {
                format!("{cookie}=(hidden)")
            } else {
                format!("{cookie}=(hidden), without {}", flags.join(", "))
            }
        } else {
            clip(value.to_str().unwrap_or("(not text)"))
        };
        let _ = writeln!(text, "{name}: {shown}");
    }
    let framed = page
        .headers
        .get("content-security-policy")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.contains("frame-ancestors"));
    for (name, risk) in WANTED {
        if !(page.headers.contains_key(name) || name == "x-frame-options" && framed) {
            let _ = writeln!(text, "missing {name}: {risk}");
        }
    }
    text
}

pub(super) fn attribute(tag: &str, name: &str) -> Option<String> {
    let pattern = fixed(r#"(?is)([a-z][\w:-]*)\s*(?:=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'>]+)))?"#);
    let inner = tag
        .trim_start_matches('<')
        .split_once(|c: char| c.is_whitespace())?
        .1;
    pattern
        .captures_iter(inner)
        .find(|found| found[1].eq_ignore_ascii_case(name))
        .map(|found| {
            entities(
                found
                    .iter()
                    .skip(2)
                    .flatten()
                    .next()
                    .map_or("", |value| value.as_str()),
            )
        })
}

fn plain(html: &str) -> String {
    let text = fixed(r"(?is)<(script|style)\b.*?</(script|style)>|<[^>]*>").replace_all(html, " ");
    entities(&text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn metadata(page: &Page) -> String {
    let mut rows = vec![format!("address {}", page.url)];
    if let Some(title) = fixed(r"(?is)<title[^>]*>(.*?)</title>").captures(&page.body) {
        let title = plain(&title[1]);
        rows.push(format!(
            "title ({} characters) {title}",
            title.chars().count()
        ));
    }
    if let Some(tag) = fixed(r"(?is)<html\b[^>]*>").find(&page.body) {
        rows.push(format!(
            "language {}",
            attribute(tag.as_str(), "lang").unwrap_or_else(|| "not set".to_owned())
        ));
    }
    for tag in fixed(r"(?is)<meta\b[^>]*>").find_iter(&page.body) {
        let name = attribute(tag.as_str(), "name").or_else(|| attribute(tag.as_str(), "property"));
        if let (Some(name), Some(content)) = (name, attribute(tag.as_str(), "content"))
            && (name.contains(':')
                || matches!(
                    name.as_str(),
                    "description"
                        | "robots"
                        | "viewport"
                        | "author"
                        | "keywords"
                        | "generator"
                        | "theme-color"
                ))
        {
            rows.push(format!("{name}: {}", clip(&content)));
        }
    }
    for tag in fixed(r"(?is)<link\b[^>]*>").find_iter(&page.body) {
        if let (Some(kind), Some(target)) = (
            attribute(tag.as_str(), "rel"),
            attribute(tag.as_str(), "href"),
        ) && matches!(
            kind.as_str(),
            "canonical" | "alternate" | "icon" | "manifest" | "apple-touch-icon"
        ) {
            let language =
                attribute(tag.as_str(), "hreflang").map_or_default(|code| format!(" ({code})"));
            rows.push(format!("{kind}{language}: {target}"));
        }
    }
    for block in fixed(r"(?is)<script[^>]*application/ld\+json[^>]*>(.*?)</script>")
        .captures_iter(&page.body)
    {
        match serde_json::from_str::<Value>(block[1].trim()) {
            Ok(value) => rows.push(format!("structured data: {}", clip(&value.to_string()))),
            Err(error) => rows.push(format!("broken structured data: {error}")),
        }
    }
    rows.truncate(120);
    rows.join("\n")
}

fn outline(html: &str) -> String {
    let mut rows = Vec::new();
    let mut previous = 0;
    for found in
        fixed(r"(?is)<h([1-6])\b[^>]*>(.*?)</h[1-6]>|<(main|nav|header|footer|aside)\b[^>]*>")
            .captures_iter(html)
    {
        if let Some(landmark) = found.get(3) {
            rows.push(format!("[{}]", landmark.as_str().to_lowercase()));
            continue;
        }
        let level: usize = found[1].parse().unwrap_or(1);
        let skipped = if previous > 0 && level > previous + 1 {
            " (a level is skipped)"
        } else {
            ""
        };
        previous = level;
        rows.push(format!(
            "{}h{level} {}{skipped}",
            "  ".repeat(level - 1),
            clip(&plain(&found[2]))
        ));
    }
    report("headings and landmarks", &rows, 300)
}

fn tables(html: &str, most: usize) -> String {
    let row = fixed(r"(?is)<tr\b[^>]*>(.*?)</tr>");
    let cell = fixed(r"(?is)<t[hd]\b[^>]*>(.*?)</t[hd]>");
    let mut rows = Vec::new();
    for (index, table) in fixed(r"(?is)<table\b[^>]*>(.*?)</table>")
        .captures_iter(html)
        .enumerate()
    {
        rows.push(format!("table {}", index + 1));
        for line in row.captures_iter(&table[1]) {
            let cells: Vec<String> = cell
                .captures_iter(&line[1])
                .map(|cell| clip(&plain(&cell[1])))
                .collect();
            if !cells.is_empty() {
                rows.push(cells.join(" | "));
            }
        }
    }
    report("table lines", &rows, most)
}

fn forms(page: &Page) -> String {
    let field = fixed(r"(?is)<(input|select|textarea|button)\b[^>]*>");
    let mut rows = Vec::new();
    for form in fixed(r"(?is)(<form\b[^>]*>)(.*?)</form>").captures_iter(&page.body) {
        let action = attribute(&form[1], "action")
            .and_then(|action| page.url.join(&action).ok())
            .unwrap_or_else(|| page.url.clone());
        let method = attribute(&form[1], "method")
            .unwrap_or_else(|| "get".to_owned())
            .to_uppercase();
        rows.push(format!("form {method} {action}"));
        for found in field.captures_iter(&form[2]) {
            let tag = &found[0];
            let kind = attribute(tag, "type").unwrap_or_else(|| found[1].to_lowercase());
            let name = attribute(tag, "name")
                .or_else(|| attribute(tag, "id"))
                .unwrap_or_else(|| "(no name)".to_owned());
            let needed = if attribute(tag, "required").is_some() {
                ", required"
            } else {
                ""
            };
            rows.push(format!("  {name}: {kind}{needed}"));
        }
    }
    report("form lines", &rows, 300)
}

async fn broken(args: &Value) -> Outcome {
    let found = page(args).await?;
    let most = limit(args, 40)?.min(100);
    let mut targets: Vec<Url> = Vec::new();
    for tag in fixed(r"(?is)<a\b[^>]*>").find_iter(&found.body) {
        if let Some(mut url) =
            attribute(tag.as_str(), "href").and_then(|href| found.url.join(&href).ok())
        {
            url.set_fragment(None);
            if matches!(url.scheme(), "http" | "https") && !targets.contains(&url) {
                targets.push(url);
            }
        }
    }
    let total = targets.len();
    targets.truncate(most);
    let mut rows = Vec::new();
    for group in targets.chunks(8) {
        let checks = group.iter().map(|url| async move {
            let head = send(
                url.clone(),
                Call {
                    method: Method::HEAD,
                    ..Call::default()
                },
            )
            .await;
            match head {
                Ok(page) if page.status < 400 => None,
                _ => match send(url.clone(), Call::default()).await {
                    Ok(page) if page.status < 400 => None,
                    Ok(page) => Some(format!("{} {url}", page.status)),
                    Err(error) => Some(format!("failed {url}: {}", clip(&error.message))),
                },
            }
        });
        rows.extend(
            futures_util::future::join_all(checks)
                .await
                .into_iter()
                .flatten(),
        );
    }
    Ok(format!(
        "{} of {total} links tested. 401, 403 and 429 often mean the site refuses programs.\n{}",
        targets.len(),
        report("links with a problem", &rows, 100)
    ))
}

async fn sitemap(args: &Value) -> Outcome {
    let start = address(&string_arg(args, "url")?)?;
    let needle = optional_string(args, "contains")?.unwrap_or_default();
    let mut open = if std::path::Path::new(start.path())
        .extension()
        .is_some_and(|kind| kind.eq_ignore_ascii_case("xml"))
    {
        vec![start]
    } else {
        let robots = start
            .join("/robots.txt")
            .map_err(|error| invalid(error.to_string()))?;
        let mut named: Vec<Url> = send(robots, Call::default())
            .await
            .ok()
            .filter(|page| page.status < 400)
            .into_iter()
            .flat_map(|page| {
                page.body
                    .lines()
                    .filter_map(|line| {
                        line.trim()
                            .strip_prefix("Sitemap:")
                            .and_then(|rest| Url::parse(rest.trim()).ok())
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        if named.is_empty() {
            named.push(
                start
                    .join("/sitemap.xml")
                    .map_err(|error| invalid(error.to_string()))?,
            );
        }
        named
    };
    let location = fixed(r"(?is)<loc>\s*(.*?)\s*</loc>");
    let mut rows = Vec::new();
    let mut read = 0;
    while let Some(url) = open.pop() {
        if read == 10 {
            break;
        }
        read += 1;
        let found = send(url, Call::default()).await?;
        if found.status >= 400 {
            return Err(failed(format!(
                "{} answered with {}",
                found.url, found.status
            )));
        }
        let index = found.body.contains("<sitemapindex");
        for place in location.captures_iter(&found.body) {
            let place = entities(&place[1]);
            if index {
                open.extend(Url::parse(&place).ok());
            } else if place.contains(&needle) {
                rows.push(place);
            }
        }
    }
    Ok(format!(
        "{read} sitemaps read, {} left\n{}",
        open.len(),
        report("addresses", &rows, limit(args, 200)?)
    ))
}

async fn robots(args: &Value) -> Outcome {
    let site = address(&string_arg(args, "url")?)?;
    let mut text = String::new();
    for name in ["robots.txt", "llms.txt"] {
        let url = site
            .join(&format!("/{name}"))
            .map_err(|error| invalid(error.to_string()))?;
        let found = send(url, Call::default()).await?;
        if found.status >= 400 || found.body.trim_start().starts_with('<') {
            let _ = writeln!(text, "{name}: none");
        } else {
            let shown: String = found.body.chars().take(6000).collect();
            let _ = writeln!(text, "{name}:\n{shown}");
        }
    }
    Ok(text)
}

async fn feed(args: &Value) -> Outcome {
    let mut found = page(args).await?;
    if !fixed(r"(?is)<(rss|feed|rdf:RDF)\b").is_match(&found.body) {
        let named = fixed(r"(?is)<link\b[^>]*>")
            .find_iter(&found.body)
            .filter(|tag| {
                attribute(tag.as_str(), "type")
                    .is_some_and(|kind| kind.contains("rss") || kind.contains("atom"))
            })
            .find_map(|tag| found.url.join(&attribute(tag.as_str(), "href")?).ok())
            .ok_or_else(|| invalid("this page is not a feed and names none"))?;
        found = send(named, Call::default()).await?;
    }
    Ok(report("entries", &entries(&found.body), limit(args, 30)?))
}

pub(super) fn entries(xml: &str) -> Vec<String> {
    let part = |entry: &str, names: &str| {
        fixed(&format!(r"(?is)<({names})\b[^>]*>(.*?)</({names})>"))
            .captures(entry)
            .map(|found| plain(&found[2].replace("<![CDATA[", "").replace("]]>", "")))
    };
    let link = fixed(r"(?is)<link\b[^>]*>");
    fixed(r"(?is)<(item|entry)\b[^>]*>(.*?)</(item|entry)>")
        .captures_iter(xml)
        .map(|entry| {
            let body = &entry[2];
            let address = part(body, "link")
                .filter(|text| !text.is_empty())
                .or_else(|| {
                    link.find(body)
                        .and_then(|tag| attribute(tag.as_str(), "href"))
                })
                .unwrap_or_default();
            format!(
                "{} | {} | {address}",
                part(body, "pubDate|published|updated|dc:date").unwrap_or_default(),
                clip(&part(body, "title").unwrap_or_default())
            )
        })
        .collect()
}

async fn dns(args: &Value) -> Outcome {
    let raw = string_arg(args, "host")?;
    let url = address(&raw)?;
    let (host, addresses) = crate::web::vet(&url).await?;
    let mut rows: Vec<String> = addresses
        .iter()
        .map(|address| address.ip().to_string())
        .collect();
    rows.sort();
    rows.dedup();
    Ok(format!("{host}\n{}", rows.join("\n")))
}

pub(super) async fn request(args: &Value) -> Outcome {
    let url = address(&string_arg(args, "url")?)?;
    let method = optional_string(args, "method")?.unwrap_or_else(|| "GET".to_owned());
    let method: Method = method
        .to_uppercase()
        .parse()
        .map_err(|_| invalid("unknown method"))?;
    let mut headers: Vec<(String, String)> = args["headers"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, value)| {
            (
                name.clone(),
                value
                    .as_str()
                    .map_or_else(|| value.to_string(), str::to_owned),
            )
        })
        .collect();
    let body = match (optional_string(args, "body")?, &args["json"]) {
        (Some(_), Value::Object(_)) => return Err(invalid("give body or json, not both")),
        (None, value @ Value::Object(_)) => {
            if !headers
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case("content-type"))
            {
                headers.push(("content-type".to_owned(), "application/json".to_owned()));
            }
            Some(value.to_string())
        }
        (body, _) => body,
    };
    let started = std::time::Instant::now();
    let found = send(
        url,
        Call {
            most: MAX_BODY,
            method,
            headers: &headers,
            body,
            local: true,
            follow: false,
        },
    )
    .await?;
    let elapsed = started.elapsed().as_millis();
    let mut text = format!(
        "{} in {elapsed} ms, {}\n",
        found.status,
        size(found.body.len() as u64)
    );
    for (name, value) in &found.headers {
        let _ = writeln!(
            text,
            "{name}: {}",
            clip(value.to_str().unwrap_or("(not text)"))
        );
    }
    let shown = serde_json::from_str::<Value>(&found.body)
        .ok()
        .and_then(|value| serde_json::to_string_pretty(&value).ok())
        .unwrap_or(found.body);
    let total = shown.chars().count();
    let _ = write!(
        text,
        "\n{}",
        shown.chars().take(SHOWN_BODY).collect::<String>()
    );
    if total > SHOWN_BODY {
        let _ = write!(text, "\n… {} more characters", total - SHOWN_BODY);
    }
    match args["expect_status"].as_u64() {
        Some(wanted) if wanted != u64::from(found.status) => {
            Err(failed(format!("expected status {wanted}\n{text}")))
        }
        _ => Ok(text),
    }
}

pub(super) fn names(args: &Value) -> Vec<String> {
    strings(args, "names")
        .into_iter()
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .collect()
}
