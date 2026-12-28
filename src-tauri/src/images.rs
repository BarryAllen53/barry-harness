use std::{
    collections::HashMap,
    path::Path,
    sync::{Mutex, OnceLock, PoisonError},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use base64::Engine as _;
use serde_json::{Value, json};

const GENERATION_TIMEOUT: Duration = Duration::from_mins(5);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_mins(2);
const MAX_IMAGE_BYTES: usize = 64 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    OpenAi,
    Gemini,
}

#[derive(Clone)]
pub struct Api {
    pub kind: Kind,
    pub base_url: String,
    pub key: Option<String>,
}

impl std::fmt::Debug for Api {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Api")
            .field("kind", &self.kind)
            .field("base_url", &self.base_url)
            .field("has_key", &self.key.is_some())
            .finish()
    }
}

fn registry() -> &'static Mutex<HashMap<String, Api>> {
    static REGISTRY: OnceLock<Mutex<HashMap<String, Api>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn register(session: &str, api: Option<Api>) {
    let mut registry = registry().lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(api) = api {
        registry.insert(session.to_owned(), api);
    } else {
        registry.remove(session);
    }
}

pub(crate) fn registered(session: &str) -> Option<Api> {
    registry()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(session)
        .cloned()
}

impl Api {
    pub(crate) fn sign(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match (&self.key, self.kind) {
            (Some(key), Kind::OpenAi) => request.bearer_auth(key),
            (Some(key), Kind::Gemini) => request.header("x-goog-api-key", key),
            (None, _) => request,
        }
    }

    fn owns(&self, url: &reqwest::Url) -> bool {
        reqwest::Url::parse(&self.base_url).is_ok_and(|base| base.origin() == url.origin())
    }
}

pub(crate) fn client(timeout: Duration) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|error| error.to_string())
}

pub(crate) fn unreachable(error: reqwest::Error) -> String {
    format!("the provider could not be reached: {}", error.without_url())
}

pub(crate) async fn answer(response: reqwest::Response, what: &str) -> Result<Value, String> {
    let status = response.status();
    let body = response.bytes().await.map_err(unreachable)?;
    let value = serde_json::from_slice::<Value>(&body);
    if !status.is_success() {
        let message = value.as_ref().ok().and_then(|body| {
            body["error"]["message"]
                .as_str()
                .or_else(|| body["error"].as_str())
        });
        return Err(format!(
            "{what} generation failed with HTTP {}: {}",
            status.as_u16(),
            message.unwrap_or("the provider refused the request")
        ));
    }
    value.map_err(|error| format!("the {what} provider returned unreadable JSON: {error}"))
}

pub(crate) async fn download(
    api: &Api,
    url: &reqwest::Url,
    limit: usize,
    timeout: Duration,
) -> Result<(Vec<u8>, String), String> {
    let client = client(timeout)?;
    let mut url = url.clone();
    for _ in 0..MAX_REDIRECTS {
        if url.scheme() != "https" && !api.owns(&url) {
            return Err("the provider returned an address that is not secure".to_owned());
        }
        let mut request = client.get(url.clone());
        if api.owns(&url) {
            request = api.sign(request);
        }
        let mut response = request.send().await.map_err(unreachable)?;
        if response.status().is_redirection() {
            url = response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|target| target.to_str().ok())
                .and_then(|target| url.join(target).ok())
                .ok_or("the provider returned an invalid redirect")?;
            continue;
        }
        if !response.status().is_success() {
            return Err(format!(
                "the generated file could not be downloaded: HTTP {}",
                response.status().as_u16()
            ));
        }
        let kind = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(unreachable)? {
            if bytes.len() + chunk.len() > limit {
                return Err("the generated file is too large".to_owned());
            }
            bytes.extend_from_slice(&chunk);
        }
        return Ok((bytes, kind));
    }
    Err("the provider redirected too many times".to_owned())
}

pub(crate) fn save(target: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = target.parent().ok_or("Invalid output directory")?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let mut staged = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    std::io::Write::write_all(&mut staged, bytes).map_err(|e| e.to_string())?;
    staged
        .persist_noclobber(target)
        .map_err(|e| format!("Unable to save the file: {e}"))?;
    Ok(())
}

pub(crate) struct Reference {
    pub(crate) media_type: &'static str,
    pub(crate) data: Vec<u8>,
}

pub(crate) fn reference(root: &Path, name: &str) -> Result<Reference, String> {
    use std::io::Read as _;
    let path = bh_tools::resolve_project_path(root, name).map_err(|e| e.message)?;
    bh_tools::ignore_file::refuse(root, &path).map_err(|e| e.message)?;
    if !path.is_file() {
        return Err("Reference must be a project image file.".into());
    }
    let mut data = Vec::new();
    std::fs::File::open(path)
        .map_err(|e| e.to_string())?
        .take(8 * 1024 * 1024 + 1)
        .read_to_end(&mut data)
        .map_err(|e| e.to_string())?;
    if data.len() > 8 * 1024 * 1024 {
        return Err("Reference exceeds 8 MiB.".into());
    }
    let media_type = bh_tools::image_fit::sniff(&data)
        .filter(|kind| matches!(*kind, "image/png" | "image/jpeg" | "image/webp"))
        .ok_or("Use PNG, JPEG or WebP references.")?;
    Ok(Reference { media_type, data })
}

impl Reference {
    fn part(self) -> Result<reqwest::multipart::Part, String> {
        let extension = self.media_type.trim_start_matches("image/");
        reqwest::multipart::Part::bytes(self.data)
            .file_name(format!("input.{extension}"))
            .mime_str(self.media_type)
            .map_err(|e| e.to_string())
    }
}

#[allow(clippy::too_many_lines)]
pub async fn generate(session: &str, root: &Path, args: &Value) -> Result<String, String> {
    let prompt = args
        .get("prompt")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|prompt| !prompt.is_empty())
        .ok_or("prompt must describe the image")?;
    let size = args
        .get("size")
        .and_then(Value::as_str)
        .unwrap_or("1024x1024");
    let model = args
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|model| !model.is_empty());
    let api = registered(session).ok_or(
            "image generation needs an OpenAI or Gemini API key. Sign in or add a key in Settings, then try again.",
        )?;
    if let Some(raw) = args.get("path") {
        let target =
            bh_tools::resolve_project_path(root, raw.as_str().ok_or("Invalid output path")?)
                .map_err(|e| e.message)?;
        if target.exists() {
            return Err("Choose a new output file.".into());
        }
    }
    let mut references = Vec::new();
    if let Some(images) = args.get("images") {
        for name in images
            .as_array()
            .filter(|items| (1..=4).contains(&items.len()))
            .ok_or("Provide one to four image paths.")?
        {
            references.push(reference(
                root,
                name.as_str().ok_or("Invalid reference path")?,
            )?);
        }
    }
    let mask = args
        .get("mask")
        .map(|value| reference(root, value.as_str().ok_or("Invalid mask path")?))
        .transpose()?;
    if mask
        .as_ref()
        .is_some_and(|m| m.media_type != "image/png" || references.is_empty())
    {
        return Err("A PNG mask requires a reference image.".into());
    }
    let transparent = args["transparent"].as_bool().unwrap_or(false);
    let (bytes, extension) = match api.kind {
        Kind::OpenAi => {
            openai(
                &api,
                model.unwrap_or("gpt-image-1"),
                prompt,
                size,
                references,
                mask,
                transparent,
            )
            .await?
        }
        Kind::Gemini => {
            if mask.is_some() || transparent {
                return Err(
                    "The selected image provider does not support masks or explicit transparency."
                        .into(),
                );
            }
            gemini(
                &api,
                model.unwrap_or("gemini-2.5-flash-image"),
                prompt,
                references,
            )
            .await?
        }
    };
    if bh_tools::image_fit::sniff(&bytes).is_none() {
        return Err("Provider returned unrecognized image data.".into());
    }
    let relative = args
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map_or_else(
            || {
                let seconds = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |duration| duration.as_nanos());
                format!(".barry/images/image-{seconds}.{extension}")
            },
            str::to_owned,
        );
    let mut target = bh_tools::resolve_project_path(root, &relative).map_err(|e| e.message)?;
    if target.extension().is_none() {
        target.set_extension(&extension);
    }
    save(&target, &bytes)?;
    Ok(format!(
        "saved the generated image to {}",
        target
            .strip_prefix(root)
            .unwrap_or(&target)
            .display()
            .to_string()
            .replace('\\', "/")
    ))
}

async fn openai(
    api: &Api,
    model: &str,
    prompt: &str,
    size: &str,
    references: Vec<Reference>,
    mask: Option<Reference>,
    transparent: bool,
) -> Result<(Vec<u8>, String), String> {
    let base = api.base_url.trim_end_matches('/');
    let client = client(GENERATION_TIMEOUT)?;
    let request = if references.is_empty() {
        let mut body = json!({"model":model,"prompt":prompt,"size":size,"n":1});
        if transparent {
            body["background"] = "transparent".into();
        }
        client
            .post(format!("{base}/images/generations"))
            .json(&body)
    } else {
        let mut form = reqwest::multipart::Form::new()
            .text("model", model.to_owned())
            .text("prompt", prompt.to_owned())
            .text("size", size.to_owned());
        let field = if references.len() == 1 {
            "image"
        } else {
            "image[]"
        };
        for image in references {
            form = form.part(field, image.part()?);
        }
        if let Some(mask) = mask {
            form = form.part("mask", mask.part()?);
        }
        if transparent {
            form = form.text("background", "transparent");
        }
        client.post(format!("{base}/images/edits")).multipart(form)
    };
    let response = api.sign(request).send().await.map_err(unreachable)?;
    let body = answer(response, "image").await?;
    let data = body
        .get("data")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .ok_or("the image provider returned no image")?;
    if let Some(encoded) = data.get("b64_json").and_then(Value::as_str) {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|error| format!("the image data is not valid base64: {error}"))?;
        return Ok((bytes, "png".to_owned()));
    }
    if let Some(url) = data.get("url").and_then(Value::as_str) {
        let url = reqwest::Url::parse(url)
            .map_err(|_| "the image provider returned an invalid address".to_owned())?;
        let (bytes, kind) = download(api, &url, MAX_IMAGE_BYTES, DOWNLOAD_TIMEOUT).await?;
        let extension = if kind.contains("jpeg") { "jpg" } else { "png" };
        return Ok((bytes, extension.to_owned()));
    }
    Err("the image provider returned no image data".to_owned())
}

async fn gemini(
    api: &Api,
    model: &str,
    prompt: &str,
    references: Vec<Reference>,
) -> Result<(Vec<u8>, String), String> {
    let endpoint = format!(
        "{}/models/{model}:generateContent",
        api.base_url.trim_end_matches('/')
    );
    let mut parts = vec![json!({"text":prompt})];
    for image in references {
        parts.push(json!({"inlineData":{"mimeType":image.media_type,"data":base64::engine::general_purpose::STANDARD.encode(image.data)}}));
    }
    let request = client(GENERATION_TIMEOUT)?.post(endpoint).json(&json!({
        "contents": [{ "parts": parts }],
        "generationConfig": { "responseModalities": ["IMAGE"] }
    }));
    let response = api.sign(request).send().await.map_err(unreachable)?;
    let body = answer(response, "image").await?;
    let part = body
        .get("candidates")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .and_then(|candidate| candidate.get("content"))
        .and_then(|content| content.get("parts"))
        .and_then(Value::as_array)
        .and_then(|parts| {
            parts.iter().find_map(|part| {
                part.get("inlineData")
                    .or_else(|| part.get("inline_data"))
                    .map(|data| (part, data))
            })
        })
        .ok_or("the image provider returned no image")?;
    let data = part.1;
    let encoded = data
        .get("data")
        .and_then(Value::as_str)
        .ok_or("the image provider returned no image data")?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|error| format!("the image data is not valid base64: {error}"))?;
    let extension = data
        .get("mimeType")
        .or_else(|| data.get("mime_type"))
        .and_then(Value::as_str)
        .map_or(
            "png",
            |value| if value.contains("jpeg") { "jpg" } else { "png" },
        )
        .to_owned();
    Ok((bytes, extension))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use axum::{Router, http::HeaderMap, response::Redirect, routing::get};

    use super::{Api, Kind, download};

    async fn serve(router: Router) -> String {
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", socket.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(socket, router).await.unwrap() });
        base
    }

    #[tokio::test]
    async fn a_download_is_bounded_and_keeps_the_key_at_home() {
        let base = serve(
            Router::new()
                .route("/moved", get(|| async { Redirect::temporary("/file") }))
                .route(
                    "/away",
                    get(|| async { Redirect::temporary("http://127.0.0.1:9/x") }),
                )
                .route(
                    "/file",
                    get(|headers: HeaderMap| async move {
                        headers["x-goog-api-key"].to_str().unwrap().to_owned()
                    }),
                ),
        )
        .await;
        let api = Api {
            kind: Kind::Gemini,
            base_url: format!("{base}/v1"),
            key: Some("secret".to_owned()),
        };
        let fetch = |path: &str, limit| {
            let url = format!("{base}{path}").parse().unwrap();
            let api = api.clone();
            async move { download(&api, &url, limit, Duration::from_secs(10)).await }
        };
        assert_eq!(fetch("/moved", 100).await.unwrap().0, b"secret");
        assert!(fetch("/file", 3).await.unwrap_err().contains("too large"));
        assert!(
            fetch("/away", 100)
                .await
                .unwrap_err()
                .contains("not secure")
        );
    }
}
