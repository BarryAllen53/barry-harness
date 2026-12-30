use std::fmt::Write as _;
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

use futures_util::StreamExt as _;
use reqwest::{Method, Url};
use serde_json::{Map, Value, json};

use super::{
    Entry, Outcome, Run, ToolContext, change, clip, count, database, failed, fixed, invalid, net,
    report, size, strings, tool,
};
use crate::{guard::ToolError, string_arg};

pub(super) const SAVED: &str = ".barry/requests.json";
const PART_LIMIT: usize = 20 * 1024 * 1024;

pub(super) const TOOLS: &[Entry] = &[
    tool!(Ask "web_inspect" "speed", "Measure how fast a page loads: answer time, size and time of its scripts, styles and pictures, and what slows it down. Works on localhost too.", "url* s Page address; limit i Most files to list, default 20", Run::Web),
    tool!(Ask "web_inspect" "watch", "Keep asking an address for a while and report when it was down, slow or changed its status. Works on localhost too.", "url* s Address; seconds i How long, default 60, at most 600; every_ms i Time between requests, default 2000; expect_status i Status that counts as up, default any below 400", Run::Web),
    tool!(Ask "web_inspect" "save_request", "Save an API request under a name in .barry/requests.json, to run it again later. Write secrets as {{NAME}}; they are read from the environment or .env when it runs.", "name* s Name; url* s Address; method s Default GET; headers o Headers; json o JSON body; body s Text body; expect_status i Status that counts as success", Run::Web),
    tool!(Read "web_inspect" "saved_requests", "List the saved API requests.", "", Run::Local(saved_list)),
    tool!(Ask "web_inspect" "run_saved", "Run saved API requests and check their status. One name shows the whole answer.", "names l Saved names, default all", Run::Web),
];

pub(super) async fn run(action: &str, context: &ToolContext<'_>, args: &Value) -> Outcome {
    match action {
        "speed" => speed(args).await,
        "watch" => watch(args).await,
        "save_request" => save(context, args),
        "run_saved" => run_saved(context, args).await,
        other => Err(invalid(format!("unknown action {other}"))),
    }
}

struct Loaded {
    url: Url,
    status: u16,
    first: Duration,
    total: Duration,
    bytes: Vec<u8>,
    packed: bool,
    cached: bool,
    kind: String,
}

async fn load(url: Url, packed: bool, local: bool) -> Result<Loaded, ToolError> {
    let started = Instant::now();
    let mut url = url;
    let mut response = None;
    for _ in 0..8 {
        let mut request = net::client(&url, local)
            .await?
            .request(Method::GET, url.clone());
        if packed {
            request = request.header("accept-encoding", "gzip, br");
        }
        let found = request
            .send()
            .await
            .map_err(|error| failed(format!("{url} could not be reached: {error}")))?;
        let next = found
            .headers()
            .get("location")
            .filter(|_| found.status().is_redirection())
            .and_then(|value| url.join(value.to_str().ok()?).ok());
        let Some(next) = next else {
            response = Some(found);
            break;
        };
        url = next;
    }
    let mut response = response.ok_or_else(|| failed("too many redirects"))?;
    let first = started.elapsed();
    let head = |name: &str| {
        response
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_ascii_lowercase()
    };
    let cache = head("cache-control");
    let kind = head("content-type");
    let encoded = !head("content-encoding").is_empty();
    let kept =
        cache.contains("max-age") && !cache.contains("max-age=0") && !cache.contains("no-store");
    let mut bytes = Vec::new();
    while let Some(part) = response
        .chunk()
        .await
        .map_err(|error| failed(error.to_string()))?
    {
        bytes.extend_from_slice(&part);
        if bytes.len() > PART_LIMIT {
            return Err(failed(format!("{url} is larger than 20 MiB")));
        }
    }
    Ok(Loaded {
        status: response.status().as_u16(),
        url,
        first,
        total: started.elapsed(),
        bytes,
        packed: encoded,
        cached: kept,
        kind,
    })
}

fn parts(html: &str, base: &Url) -> (Vec<Url>, Vec<String>) {
    let head_end = html.to_ascii_lowercase().find("</head").unwrap_or(0);
    let mut urls: Vec<Url> = Vec::new();
    let mut blocking = Vec::new();
    for tag in fixed(r"(?is)<(?:script|link|img)\b[^>]*>").find_iter(html) {
        let text = tag.as_str();
        let read = |name: &str| net::attribute(text, name);
        let name = text[1..].to_ascii_lowercase();
        let place = if name.starts_with("link") {
            read("href")
                .filter(|_| read("rel").is_some_and(|rel| rel.eq_ignore_ascii_case("stylesheet")))
        } else {
            read("src")
        };
        let Some(url) = place
            .and_then(|place| base.join(place.trim()).ok())
            .filter(|url| matches!(url.scheme(), "http" | "https"))
        else {
            continue;
        };
        let waits = name.starts_with("script")
            && tag.start() < head_end
            && read("async").is_none()
            && read("defer").is_none()
            && read("type").is_none_or(|kind| kind != "module");
        if waits {
            blocking.push(url.path().to_owned());
        }
        if !urls.contains(&url) {
            urls.push(url);
        }
    }
    (urls, blocking)
}

fn advice(page: &Loaded, files: &[Loaded], blocking: &[String], pictures: usize) -> Vec<String> {
    let mut rows = Vec::new();
    if page.first > Duration::from_millis(600) {
        rows.push(format!(
            "the server took {} ms before the first byte; aim below 600",
            page.first.as_millis()
        ));
    }
    let mut loose = Vec::new();
    let mut fresh = Vec::new();
    for file in std::iter::once(page).chain(files) {
        let text = ["text", "javascript", "json", "svg"]
            .iter()
            .any(|kind| file.kind.contains(kind));
        if text && !file.packed && file.bytes.len() > 10_000 {
            loose.push(file.url.path().to_owned());
        }
    }
    for file in files {
        if file.status >= 400 {
            rows.push(format!("{} answers with {}", file.url, file.status));
        } else if !file.cached {
            fresh.push(file.url.path().to_owned());
        }
        if file.kind.starts_with("image/") && file.bytes.len() > 300_000 {
            rows.push(format!(
                "{} is a {} picture; resize it or use WebP or AVIF",
                file.url.path(),
                size(file.bytes.len() as u64)
            ));
        }
    }
    for (what, names) in [
        ("sent without compression", loose),
        (
            "not kept by the browser, because Cache-Control has no max-age",
            fresh,
        ),
        (
            "scripts in the head that hold up the page; add defer",
            blocking.to_vec(),
        ),
    ] {
        if !names.is_empty() {
            rows.push(format!(
                "{} {what}: {}",
                names.len(),
                clip(&names.join(", "))
            ));
        }
    }
    if pictures > 0 {
        rows.push(format!(
            "{pictures} pictures have no width and height, so the page jumps while it loads"
        ));
    }
    rows
}

async fn speed(args: &Value) -> Outcome {
    let url = net::address(&string_arg(args, "url")?)?;
    let local = net::is_local(&url);
    let page = load(url, false, local).await?;
    if page.status >= 400 {
        return Err(failed(format!(
            "{} answered with {}",
            page.url, page.status
        )));
    }
    let html = String::from_utf8_lossy(&page.bytes).into_owned();
    let packed = load(page.url.clone(), true, local).await?;
    let (urls, blocking) = parts(&html, &page.url);
    let left_out = urls.len().saturating_sub(60);
    let started = Instant::now();
    let found: Vec<Result<Loaded, ToolError>> =
        futures_util::stream::iter(urls.into_iter().take(60))
            .map(|url| load(url, true, local))
            .buffer_unordered(6)
            .collect()
            .await;
    let spent = started.elapsed();
    let mut files = Vec::new();
    let mut broken = Vec::new();
    for file in found {
        match file {
            Ok(file) => files.push(file),
            Err(error) => broken.push(clip(&error.message)),
        }
    }
    files.sort_by_key(|file| std::cmp::Reverse(file.bytes.len()));
    let pictures = fixed(r"(?is)<img\b[^>]*>")
        .find_iter(&html)
        .filter(|tag| {
            net::attribute(tag.as_str(), "width").is_none()
                || net::attribute(tag.as_str(), "height").is_none()
        })
        .count();
    let all: usize = packed.bytes.len() + files.iter().map(|file| file.bytes.len()).sum::<usize>();
    let mut text = format!(
        "{}\nfirst byte after {} ms, page after {} ms, all files after about {} ms\n{} in {} requests, page itself {}\n",
        page.url,
        page.first.as_millis(),
        page.total.as_millis(),
        (page.total + spent).as_millis(),
        size(all as u64),
        files.len() + 1,
        size(packed.bytes.len() as u64)
    );
    let mut notes = advice(&packed, &files, &blocking, pictures);
    notes.extend(broken);
    let _ = write!(text, "\n{}", report("things to improve", &notes, 60));
    let rows: Vec<String> = files
        .iter()
        .map(|file| {
            format!(
                "{} in {} ms: {}",
                size(file.bytes.len() as u64),
                file.total.as_millis(),
                clip(file.url.as_str())
            )
        })
        .collect();
    let _ = write!(
        text,
        "\n\n{}",
        report("files, largest first", &rows, super::limit(args, 20)?)
    );
    if left_out > 0 {
        let _ = write!(text, "\n{left_out} more files were not loaded.");
    }
    text.push_str("\nThis measures the files, not the drawing and script work a browser adds.");
    Ok(text)
}

async fn watch(args: &Value) -> Outcome {
    let url = net::address(&string_arg(args, "url")?)?;
    let length = Duration::from_secs(count(args, "seconds", 60)?.clamp(1, 600) as u64);
    let pause = Duration::from_millis(count(args, "every_ms", 2_000)?.clamp(250, 60_000) as u64);
    let wanted = args["expect_status"].as_u64();
    let started = Instant::now();
    let mut times = Vec::new();
    let mut changes = Vec::new();
    let mut last = String::new();
    let (mut tries, mut good) = (0_u32, 0_u32);
    loop {
        let at = Instant::now();
        let found = net::client(&url, true).await?.get(url.clone()).send().await;
        let (state, up) = match found {
            Ok(response) => {
                let status = response.status().as_u16();
                times.push(at.elapsed().as_millis());
                (
                    status.to_string(),
                    wanted.map_or(status < 400, |wanted| wanted == u64::from(status)),
                )
            }
            Err(error) if error.is_timeout() => ("no answer in 30 seconds".to_owned(), false),
            Err(_) => ("no connection".to_owned(), false),
        };
        tries += 1;
        good += u32::from(up);
        if state != last {
            changes.push(format!(
                "after {} s: {state}{}",
                started.elapsed().as_secs(),
                if up { ", up" } else { ", down" }
            ));
            last = state;
        }
        if started.elapsed() + pause > length {
            break;
        }
        tokio::time::sleep(pause).await;
    }
    times.sort_unstable();
    let middle = times.get(times.len() / 2).copied().unwrap_or_default();
    Ok(format!(
        "{good} of {tries} requests were fine ({:.1}%)\nanswer time: middle {middle} ms, slowest {} ms\n{}",
        f64::from(good) * 100.0 / f64::from(tries),
        times.last().copied().unwrap_or_default(),
        report("changes", &changes, 100)
    ))
}

type Requests = BTreeMap<String, Value>;

fn read_saved(context: &ToolContext<'_>) -> Result<Requests, ToolError> {
    let path = change::target(context, SAVED)?;
    if !path.is_file() {
        return Ok(Requests::new());
    }
    serde_json::from_str(&super::read_text(&path)?)
        .map_err(|error| invalid(format!("{SAVED} is not valid: {error}")))
}

fn holds_secret(args: &Value) -> Option<String> {
    args["headers"]
        .as_object()?
        .iter()
        .find_map(|(name, value)| {
            let low = name.to_ascii_lowercase();
            let private = [
                "authorization",
                "cookie",
                "token",
                "secret",
                "api-key",
                "apikey",
                "password",
            ]
            .iter()
            .any(|word| low.contains(word));
            (private && !value.as_str().is_some_and(|value| value.contains("{{")))
                .then(|| name.clone())
        })
}

fn save(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let name = string_arg(args, "name")?.trim().to_owned();
    if name.is_empty() || name.chars().count() > 80 {
        return Err(invalid("name must have 1 to 80 characters"));
    }
    if let Some(header) = holds_secret(args) {
        return Err(invalid(format!(
            "the {header} header looks like a secret. Put it in .env and write {{{{NAME}}}} here, so it is not saved in the project"
        )));
    }
    let url = string_arg(args, "url")?;
    if !url.starts_with("{{") {
        net::address(&url)?;
    }
    let mut saved = read_saved(context)?;
    let kept: Map<String, Value> = ["url", "method", "headers", "json", "body", "expect_status"]
        .iter()
        .filter(|key| !args[**key].is_null())
        .map(|key| ((*key).to_owned(), args[*key].clone()))
        .collect();
    let old = saved.insert(name.clone(), Value::Object(kept));
    let path = change::target(context, SAVED)?;
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder).map_err(|error| failed(error.to_string()))?;
    }
    let text = serde_json::to_string_pretty(&saved).map_err(|error| failed(error.to_string()))?;
    std::fs::write(&path, text + "\n").map_err(|error| failed(error.to_string()))?;
    Ok(format!(
        "{} {name} in {SAVED}",
        if old.is_some() { "Replaced" } else { "Saved" }
    ))
}

fn saved_list(context: &ToolContext<'_>, _: &Value) -> Outcome {
    let rows: Vec<String> = read_saved(context)?
        .iter()
        .map(|(name, request)| {
            format!(
                "{name}: {} {}",
                request["method"].as_str().unwrap_or("GET"),
                request["url"].as_str().unwrap_or("?")
            )
        })
        .collect();
    Ok(report("saved requests", &rows, 500))
}

fn filled(context: &ToolContext<'_>, value: &Value) -> Result<Value, ToolError> {
    Ok(match value {
        Value::String(text) => {
            let mut done = String::new();
            let mut rest = text.as_str();
            while let Some((before, after)) = rest.split_once("{{") {
                let (name, after) = after
                    .split_once("}}")
                    .ok_or_else(|| invalid("a {{NAME}} is not closed"))?;
                let name = name.trim();
                let found = database::stored(context.root, name).ok_or_else(|| {
                    invalid(format!(
                        "{name} is not set in the environment, .env.local or .env"
                    ))
                })?;
                done.push_str(before);
                done.push_str(&found);
                rest = after;
            }
            json!(done + rest)
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| filled(context, item))
                .collect::<Result<_, _>>()?,
        ),
        Value::Object(items) => Value::Object(
            items
                .iter()
                .map(|(key, item)| Ok((key.clone(), filled(context, item)?)))
                .collect::<Result<_, ToolError>>()?,
        ),
        other => other.clone(),
    })
}

async fn run_saved(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let saved = read_saved(context)?;
    let mut names = strings(args, "names");
    if names.is_empty() {
        names = saved.keys().cloned().collect();
    }
    let request = |name: &String| {
        saved
            .get(name)
            .ok_or_else(|| invalid(format!("there is no saved request {name}")))
            .and_then(|request| filled(context, request))
    };
    if let [name] = names.as_slice() {
        return net::request(&request(name)?).await;
    }
    let mut rows = Vec::new();
    let mut wrong = 0;
    for name in names.iter().take(100) {
        let request = request(name)?;
        let checked = request["expect_status"].is_u64();
        let row = match net::request(&request).await {
            Ok(text) => {
                let line = text.lines().next().unwrap_or_default();
                let bad = !checked && line.starts_with(['4', '5']);
                wrong += usize::from(bad);
                format!("{} {name}: {line}", if bad { "FAIL" } else { "ok  " })
            }
            Err(error) => {
                wrong += 1;
                let mut lines = error.message.lines().take(2).map(clip);
                format!(
                    "FAIL {name}: {}",
                    lines.by_ref().collect::<Vec<_>>().join(", ")
                )
            }
        };
        rows.push(row);
    }
    let text = report("requests", &rows, 100);
    if wrong > 0 {
        return Err(failed(format!("{wrong} failed\n{text}")));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{filled, holds_secret, parts, read_saved, save};
    use crate::tests::{context, scratch};

    #[test]
    fn scripts_that_hold_up_the_page_are_found() {
        let base = reqwest::Url::parse("https://a.test/x/").unwrap();
        let (urls, blocking) = parts(
            "<head><script src='/a.js'></script><script defer src='b.js'></script><link rel=\"stylesheet\" href=\"c.css\"><link rel=icon href=i.png></head><img src='data:image/png;base64,AA'><script src='/a.js'></script>",
            &base,
        );
        let urls: Vec<&str> = urls.iter().map(reqwest::Url::as_str).collect();
        assert_eq!(
            urls,
            [
                "https://a.test/a.js",
                "https://a.test/x/b.js",
                "https://a.test/x/c.css"
            ]
        );
        assert_eq!(blocking, ["/a.js"]);
    }

    #[test]
    fn saved_requests_keep_secrets_outside_the_project_file() {
        let root = scratch();
        std::fs::write(root.join(".env"), "BH_TEST_TOKEN=abc123\n").unwrap();
        let context = context(&root);
        let request =
            json!({"name":"me","url":"https://a.test/me","headers":{"Authorization":"Bearer abc"}});
        assert_eq!(holds_secret(&request).as_deref(), Some("Authorization"));
        assert!(save(&context, &request).is_err());
        let request = json!({"name":"me","url":"https://a.test/me","headers":{"Authorization":"Bearer {{BH_TEST_TOKEN}}"}});
        save(&context, &request).unwrap();
        let saved = read_saved(&context).unwrap();
        assert!(!saved["me"].to_string().contains("abc123"));
        let ready = filled(&context, &saved["me"]).unwrap();
        assert_eq!(ready["headers"]["Authorization"], "Bearer abc123");
        assert!(filled(&context, &json!("{{BH_TEST_ABSENT}}")).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
}
