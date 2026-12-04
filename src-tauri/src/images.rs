use std::{
    collections::HashMap,
    path::Path,
    sync::{Mutex, OnceLock, PoisonError},
    time::{SystemTime, UNIX_EPOCH},
};

use base64::Engine as _;
use serde_json::{Value, json};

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
    let api = registry()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(session)
        .cloned()
        .ok_or(
            "image generation needs an OpenAI or Gemini API key. Sign in or add a key in Settings, then try again.",
        )?;
    let (bytes, extension) = match api.kind {
        Kind::OpenAi => openai(&api, model.unwrap_or("gpt-image-1"), prompt, size).await?,
        Kind::Gemini => gemini(&api, model.unwrap_or("gemini-2.5-flash-image"), prompt).await?,
    };
    let relative = args
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map_or_else(
            || {
                let seconds = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |duration| duration.as_secs());
                format!(".barry/images/image-{seconds}.{extension}")
            },
            str::to_owned,
        );
    let mut target = root.join(&relative);
    if !target.starts_with(root) {
        return Err("the image path must stay inside the project".to_owned());
    }
    if let Some(directory) = target.parent() {
        std::fs::create_dir_all(directory)
            .map_err(|error| format!("{} cannot be created: {error}", directory.display()))?;
    }
    if target.extension().is_none() {
        target.set_extension(&extension);
    }
    std::fs::write(&target, bytes)
        .map_err(|error| format!("{} cannot be written: {error}", target.display()))?;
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
) -> Result<(Vec<u8>, String), String> {
    let endpoint = format!("{}/images/generations", api.base_url.trim_end_matches('/'));
    let mut request = reqwest::Client::new()
        .post(&endpoint)
        .json(&json!({ "model": model, "prompt": prompt, "size": size, "n": 1 }));
    if let Some(key) = &api.key {
        request = request.bearer_auth(key);
    }
    let response = request
        .send()
        .await
        .map_err(|error| format!("the image provider could not be reached: {error}"))?;
    let status = response.status();
    let body: Value = response
        .json()
        .await
        .map_err(|error| format!("the image provider returned unreadable JSON: {error}"))?;
    if !status.is_success() {
        return Err(provider_error(status.as_u16(), &body));
    }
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
        let response = reqwest::Client::new()
            .get(url)
            .send()
            .await
            .map_err(|error| format!("the generated image could not be downloaded: {error}"))?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!(
                "the generated image could not be downloaded: HTTP {status}"
            ));
        }
        let extension = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map_or(
                "png",
                |value| if value.contains("jpeg") { "jpg" } else { "png" },
            )
            .to_owned();
        let bytes = response
            .bytes()
            .await
            .map_err(|error| format!("the generated image could not be read: {error}"))?;
        return Ok((bytes.to_vec(), extension));
    }
    Err("the image provider returned no image data".to_owned())
}

async fn gemini(api: &Api, model: &str, prompt: &str) -> Result<(Vec<u8>, String), String> {
    let endpoint = format!(
        "{}/models/{model}:generateContent",
        api.base_url.trim_end_matches('/')
    );
    let mut request = reqwest::Client::new().post(endpoint).json(&json!({
        "contents": [{ "parts": [{ "text": prompt }] }],
        "generationConfig": { "responseModalities": ["IMAGE"] }
    }));
    request = match &api.key {
        Some(key) => request.header("x-goog-api-key", key),
        None => request,
    };
    let response = request
        .send()
        .await
        .map_err(|error| format!("the image provider could not be reached: {error}"))?;
    let status = response.status();
    let body: Value = response
        .json()
        .await
        .map_err(|error| format!("the image provider returned unreadable JSON: {error}"))?;
    if !status.is_success() {
        return Err(provider_error(status.as_u16(), &body));
    }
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

fn provider_error(status: u16, body: &Value) -> String {
    let message = body
        .get("error")
        .and_then(|error| error.get("message"))
        .and_then(Value::as_str)
        .or_else(|| body.get("error").and_then(Value::as_str))
        .unwrap_or("the image provider refused the request");
    format!("image generation failed with HTTP {status}: {message}")
}
