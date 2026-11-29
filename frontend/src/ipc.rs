use std::{cell::RefCell, rc::Rc, time::Duration};

use bh_types::{
    ErrorCode,
    ipc::{ErrorEnvelope, StreamFrame},
};
use leptos::{logging, prelude::set_timeout, task::spawn_local};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use wasm_bindgen_futures::JsFuture;

use crate::logic::{
    channel_order::Packet,
    frame_stream::{FrameStream, StreamStep},
};

#[wasm_bindgen::prelude::wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = ["window", "__TAURI_INTERNALS__"], js_name = invoke, catch)]
    fn tauri_invoke(command: &str, payload: JsValue) -> Result<js_sys::Promise, JsValue>;

    #[wasm_bindgen(js_namespace = ["window", "__TAURI_INTERNALS__"], js_name = transformCallback, catch)]
    fn transform_callback(callback: &js_sys::Function, once: bool) -> Result<u32, JsValue>;

    #[wasm_bindgen(js_namespace = ["window", "__TAURI_INTERNALS__"], js_name = unregisterCallback)]
    fn unregister_callback(id: u32);
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SendPromptArgs {
    prompt: String,
    on_frame: String,
}

#[derive(Deserialize)]
struct ChannelPacket {
    index: u64,
    #[serde(default)]
    message: Option<StreamFrame>,
    #[serde(default)]
    end: bool,
}

struct Subscription {
    id: u32,
    _callback: Closure<dyn FnMut(JsValue)>,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        unregister_callback(self.id);
    }
}

pub async fn send_prompt(
    prompt: String,
    mut on_frame: impl FnMut(StreamFrame) + 'static,
) -> Result<(), ErrorEnvelope> {
    let slot: Rc<RefCell<Option<Subscription>>> = Rc::default();
    let callback_slot = Rc::clone(&slot);
    let mut stream = FrameStream::default();
    let callback = Closure::<dyn FnMut(JsValue)>::new(move |raw: JsValue| {
        let mut step = match serde_wasm_bindgen::from_value::<ChannelPacket>(raw) {
            Ok(ChannelPacket {
                index,
                message: Some(frame),
                end: false,
            }) => stream.accept(index, Packet::Message(frame)),
            Ok(ChannelPacket {
                index, end: true, ..
            }) => stream.accept(index, Packet::End),
            Ok(ChannelPacket { index, .. }) => {
                logging::error!("stream packet {index} carried no frame");
                stream.malformed()
            }
            Err(error) => {
                logging::error!("malformed stream frame: {error}");
                stream.malformed()
            }
        };
        if step.wait_for_gap {
            let flushed = stream.gap_expired();
            step = StreamStep {
                frames: step.frames.into_iter().chain(flushed.frames).collect(),
                ended: step.ended || flushed.ended,
                wait_for_gap: false,
            };
        }
        for frame in step.frames {
            on_frame(frame);
        }
        if step.ended
            && let Some(subscription) = callback_slot.borrow_mut().take()
        {
            set_timeout(move || drop(subscription), Duration::ZERO);
        }
    });
    let id = transform_callback(callback.as_ref().unchecked_ref(), false)
        .map_err(|raw| internal_error(&format!("{raw:?}")))?;
    *slot.borrow_mut() = Some(Subscription {
        id,
        _callback: callback,
    });
    let args = SendPromptArgs {
        prompt,
        on_frame: format!("__CHANNEL__:{id}"),
    };
    let result = invoke("send_prompt", &args).await;
    if result.is_err() {
        slot.borrow_mut().take();
    }
    result
}

pub async fn cancel_turn() -> Result<(), ErrorEnvelope> {
    invoke("cancel_turn", &()).await
}

async fn invoke(command: &str, args: &impl Serialize) -> Result<(), ErrorEnvelope> {
    if in_browser_only() {
        return Err(ErrorEnvelope {
            code: ErrorCode::Internal,
            message: format!(
                "{command} needs the desktop app. Start barry.exe or run cargo tauri dev."
            ),
            retryable: false,
            user_action: None,
            request_id: None,
            correlation_id: "preview".to_owned(),
        });
    }
    let payload = match args.serialize(&serde_wasm_bindgen::Serializer::json_compatible()) {
        Ok(payload) if payload.is_object() => payload,
        Ok(_) => js_sys::Object::new().into(),
        Err(error) => return Err(internal_error(&error.to_string())),
    };
    let promise =
        tauri_invoke(command, payload).map_err(|raw| internal_error(&format!("{raw:?}")))?;
    match JsFuture::from(promise).await {
        Ok(_) => Ok(()),
        Err(raw) => Err(serde_wasm_bindgen::from_value::<ErrorEnvelope>(raw.clone())
            .unwrap_or_else(|_| internal_error(&format!("{raw:?}")))),
    }
}

fn internal_error(detail: &str) -> ErrorEnvelope {
    logging::error!("IPC failure: {detail}");
    ErrorEnvelope {
        code: ErrorCode::Internal,
        message: "Barry Harness could not reach its backend. Restart the app.".to_owned(),
        retryable: false,
        user_action: None,
        request_id: None,
        correlation_id: "ipc".to_owned(),
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Settings {
    pub version: u32,
    pub provider: String,
    pub model: String,
    pub effort: String,
    pub system_prompt: String,
    pub font_scale: f32,
    pub theme: String,
    pub permission_mode: String,
    #[serde(default)]
    pub projects: Vec<ProjectEntry>,
    #[serde(default)]
    pub active_project: Option<String>,
    #[serde(default)]
    pub custom_providers: Vec<serde_json::Value>,
    #[serde(default)]
    pub enabled_providers: Vec<String>,
    #[serde(default)]
    pub disabled_providers: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectEntry {
    pub id: String,
    pub name: String,
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelInfo {
    pub provider: String,
    #[serde(default)]
    pub provider_name: String,
    #[serde(default)]
    pub group: String,
    #[serde(default)]
    pub family: String,
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub free: bool,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub stale: bool,
    #[serde(default)]
    pub efforts: Vec<String>,
    #[serde(default)]
    pub context_window: Option<u32>,
    #[serde(default)]
    pub max_output: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderInfo {
    pub id: String,
    pub name: String,
    pub group: String,
    pub protocol: String,
    pub base_url: String,
    pub enabled: bool,
    #[serde(default)]
    pub key_source: Option<KeySource>,
    pub kind: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum KeySource {
    Stored,
    Environment,
    NotNeeded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ListState {
    Ok,
    Stale,
    NeedsLogin,
    Error,
    Loading,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderStatus {
    pub provider: String,
    pub state: ListState,
    #[serde(default)]
    pub message: Option<String>,
}

impl ProviderInfo {
    pub fn built_in(&self) -> bool {
        self.kind == "builtin"
    }

    pub fn custom(&self) -> bool {
        self.kind == "custom"
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CustomProviderDraft {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub protocol: String,
    pub auth: String,
    pub auth_header: String,
    pub models_path: String,
    pub model_ids: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: 1,
            provider: "anthropic".to_owned(),
            model: "claude-opus-5-5".to_owned(),
            effort: "high".to_owned(),
            system_prompt: String::new(),
            font_scale: 1.0,
            theme: "system".to_owned(),
            permission_mode: "ask".to_owned(),
            projects: Vec::new(),
            active_project: None,
            custom_providers: Vec::new(),
            enabled_providers: Vec::new(),
            disabled_providers: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignInStatus {
    pub provider: String,
    pub signed_in: bool,
    pub account_label: Option<String>,
    pub expires_at: Option<u64>,
    pub has_api_key: bool,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignInOutcome {
    pub kind: String,
    pub account_label: Option<String>,
    pub expires_at: Option<u64>,
    pub url: Option<String>,
}

impl SignInOutcome {
    pub fn signed_in(&self) -> bool {
        self.kind == "signedIn"
    }

    pub fn needs_code(&self) -> bool {
        self.kind == "needsCode"
    }
}

pub async fn settings_get() -> Result<Settings, ErrorEnvelope> {
    invoke_value("settings_get", &()).await
}

pub async fn settings_set(settings: &Settings) -> Result<Settings, ErrorEnvelope> {
    invoke_value("settings_set", &serde_json::json!({ "settings": settings })).await
}

pub async fn credential_state() -> Result<Vec<SignInStatus>, ErrorEnvelope> {
    invoke_value("credential_state", &()).await
}

pub async fn credential_set(provider: &str, api_key: &str) -> Result<SignInStatus, ErrorEnvelope> {
    invoke_value(
        "credential_set",
        &serde_json::json!({ "provider": provider, "apiKey": api_key }),
    )
    .await
}

pub async fn credential_delete(provider: &str) -> Result<SignInStatus, ErrorEnvelope> {
    invoke_value(
        "credential_delete",
        &serde_json::json!({ "provider": provider }),
    )
    .await
}

pub async fn sign_in(provider: &str) -> Result<SignInOutcome, ErrorEnvelope> {
    invoke_value("sign_in", &serde_json::json!({ "provider": provider })).await
}

pub async fn sign_in_paste(provider: &str) -> Result<SignInOutcome, ErrorEnvelope> {
    invoke_value(
        "sign_in_paste",
        &serde_json::json!({ "provider": provider }),
    )
    .await
}

pub async fn sign_in_code(provider: &str, code: &str) -> Result<SignInOutcome, ErrorEnvelope> {
    invoke_value(
        "sign_in_code",
        &serde_json::json!({ "provider": provider, "code": code }),
    )
    .await
}

pub async fn sign_out(provider: &str) -> Result<SignInStatus, ErrorEnvelope> {
    invoke_value("sign_out", &serde_json::json!({ "provider": provider })).await
}

async fn invoke_value<T: DeserializeOwned>(
    command: &str,
    args: &impl Serialize,
) -> Result<T, ErrorEnvelope> {
    if in_browser_only() {
        return preview_value(command, args);
    }
    let raw = invoke_raw(command, args).await?;
    serde_wasm_bindgen::from_value(raw).map_err(|error| internal_error(&error.to_string()))
}

fn in_browser_only() -> bool {
    let scope = js_sys::global();
    js_sys::Reflect::get(&scope, &JsValue::from_str("__TAURI_INTERNALS__"))
        .map_or(true, |bridge| bridge.is_undefined() || bridge.is_null())
}

fn preview_value<T: DeserializeOwned>(
    command: &str,
    args: &impl Serialize,
) -> Result<T, ErrorEnvelope> {
    let value = match command {
        "settings_get" => serde_wasm_bindgen::to_value(&Settings::default())
            .map_err(|error| internal_error(&error.to_string()))?,
        "settings_set" => serde_wasm_bindgen::to_value(&preview_saved_settings(args))
            .map_err(|error| internal_error(&error.to_string()))?,
        "credential_state" => serde_wasm_bindgen::to_value(&preview_statuses())
            .map_err(|error| internal_error(&error.to_string()))?,
        "providers_list" => serde_wasm_bindgen::to_value(&preview_providers())
            .map_err(|error| internal_error(&error.to_string()))?,
        "models_list" | "models_refresh" => serde_wasm_bindgen::to_value(&preview_models())
            .map_err(|error| internal_error(&error.to_string()))?,
        "provider_status" => serde_wasm_bindgen::to_value(&preview_provider_status())
            .map_err(|error| internal_error(&error.to_string()))?,
        other => {
            return Err(ErrorEnvelope {
                code: ErrorCode::Internal,
                message: format!(
                    "{other} needs the desktop app. Start barry.exe or run cargo tauri dev."
                ),
                retryable: false,
                user_action: None,
                request_id: None,
                correlation_id: "preview".to_owned(),
            });
        }
    };
    serde_wasm_bindgen::from_value(value).map_err(|error| internal_error(&error.to_string()))
}

fn preview_saved_settings(args: &impl Serialize) -> Settings {
    serde_json::to_value(args)
        .ok()
        .and_then(|payload| payload.get("settings").cloned())
        .and_then(|settings| serde_json::from_value(settings).ok())
        .unwrap_or_default()
}

fn preview_statuses() -> Vec<SignInStatus> {
    ["anthropic", "openai", "gemini"]
        .into_iter()
        .map(|provider| SignInStatus {
            provider: provider.to_owned(),
            signed_in: false,
            account_label: None,
            expires_at: None,
            has_api_key: false,
        })
        .collect()
}

const PREVIEW_MODELS: [(&str, &str, &str, &str, &str, u32, bool); 28] = [
    (
        "opencode-go",
        "OpenCode Go",
        "DeepSeek",
        "deepseek-v4-pro",
        "DeepSeek V4 Pro",
        1_000_000,
        false,
    ),
    (
        "opencode-go",
        "OpenCode Go",
        "DeepSeek",
        "deepseek-v4-flash",
        "DeepSeek V4 Flash",
        1_000_000,
        false,
    ),
    (
        "opencode-go",
        "OpenCode Go",
        "DeepSeek",
        "deepseek-r2",
        "DeepSeek R2",
        256_000,
        false,
    ),
    (
        "opencode-go",
        "OpenCode Go",
        "GLM",
        "glm-5",
        "GLM 5",
        200_000,
        false,
    ),
    (
        "opencode-go",
        "OpenCode Go",
        "GLM",
        "glm-5-air",
        "GLM 5 Air",
        128_000,
        false,
    ),
    (
        "opencode-go",
        "OpenCode Go",
        "GLM",
        "glm-4.7",
        "GLM 4.7",
        128_000,
        false,
    ),
    (
        "opencode-go",
        "OpenCode Go",
        "Kimi",
        "kimi-k3",
        "Kimi K3",
        512_000,
        false,
    ),
    (
        "opencode-go",
        "OpenCode Go",
        "Kimi",
        "kimi-k2-thinking",
        "Kimi K2 Thinking",
        256_000,
        false,
    ),
    (
        "opencode-go",
        "OpenCode Go",
        "Qwen",
        "qwen3-max",
        "Qwen3 Max",
        262_000,
        false,
    ),
    (
        "opencode-go",
        "OpenCode Go",
        "Qwen",
        "qwen3-coder-plus",
        "Qwen3 Coder Plus",
        1_000_000,
        false,
    ),
    (
        "opencode-go",
        "OpenCode Go",
        "Qwen",
        "qwen3-coder-flash",
        "Qwen3 Coder Flash",
        1_000_000,
        false,
    ),
    (
        "opencode-go",
        "OpenCode Go",
        "MiniMax",
        "minimax-m3",
        "MiniMax M3",
        1_000_000,
        false,
    ),
    (
        "opencode-go",
        "OpenCode Go",
        "MiniMax",
        "minimax-m2.5",
        "MiniMax M2.5",
        204_000,
        false,
    ),
    (
        "opencode-go",
        "OpenCode Go",
        "DeepSeek",
        "deepseek-v3.2",
        "DeepSeek V3.2",
        128_000,
        false,
    ),
    (
        "opencode-go",
        "OpenCode Go",
        "GLM",
        "glm-4.6v",
        "GLM 4.6V",
        128_000,
        false,
    ),
    (
        "opencode-go",
        "OpenCode Go",
        "Kimi",
        "kimi-k2",
        "Kimi K2",
        128_000,
        false,
    ),
    (
        "opencode",
        "OpenCode",
        "Big Pickle",
        "big-pickle",
        "Big Pickle",
        200_000,
        true,
    ),
    (
        "opencode",
        "OpenCode",
        "Grok",
        "grok-code-fast-2",
        "Grok Code Fast 2",
        256_000,
        true,
    ),
    (
        "opencode",
        "OpenCode",
        "GLM",
        "glm-5-free",
        "GLM 5 Free",
        200_000,
        true,
    ),
    (
        "opencode",
        "OpenCode",
        "Claude",
        "claude-sonnet-5-5",
        "Claude Sonnet 5.5",
        1_000_000,
        false,
    ),
    (
        "opencode", "OpenCode", "GPT", "gpt-5.5", "GPT 5.5", 400_000, false,
    ),
    (
        "openrouter",
        "OpenRouter",
        "Llama",
        "meta-llama/llama-4-maverick",
        "Llama 4 Maverick",
        1_000_000,
        false,
    ),
    (
        "openrouter",
        "OpenRouter",
        "Mistral",
        "mistralai/mistral-large-3",
        "Mistral Large 3",
        128_000,
        false,
    ),
    (
        "openrouter",
        "OpenRouter",
        "Qwen",
        "qwen/qwen3-coder:free",
        "Qwen3 Coder",
        262_000,
        true,
    ),
    (
        "openrouter",
        "OpenRouter",
        "DeepSeek",
        "deepseek/deepseek-r2:free",
        "DeepSeek R2",
        128_000,
        true,
    ),
    (
        "anthropic",
        "",
        "Claude",
        "claude-opus-5-5",
        "Claude Opus 5.5",
        1_000_000,
        false,
    ),
    (
        "anthropic",
        "",
        "Claude",
        "claude-sonnet-5-5",
        "Claude Sonnet 5.5",
        1_000_000,
        false,
    ),
    (
        "anthropic",
        "",
        "Claude",
        "claude-haiku-5",
        "Claude Haiku 5",
        200_000,
        false,
    ),
];

fn preview_models() -> Vec<ModelInfo> {
    PREVIEW_MODELS
        .iter()
        .map(
            |&(provider, provider_name, family, id, label, context, free)| ModelInfo {
                provider: provider.to_owned(),
                provider_name: provider_name.to_owned(),
                group: String::new(),
                family: family.to_owned(),
                id: id.to_owned(),
                label: label.to_owned(),
                free,
                note: (free && provider == "opencode")
                    .then(|| "May return 429 through an API key".to_owned()),
                stale: provider == "openrouter",
                efforts: Vec::new(),
                context_window: Some(context),
                max_output: None,
            },
        )
        .collect()
}

fn preview_provider_status() -> Vec<ProviderStatus> {
    [
        ("opencode-go", ListState::Ok, None),
        ("opencode", ListState::Ok, None),
        (
            "openrouter",
            ListState::Stale,
            Some("The list could not be refreshed. Showing the last one that loaded."),
        ),
        ("anthropic", ListState::Ok, None),
        (
            "openai",
            ListState::NeedsLogin,
            Some("Your sign-in was refused. Sign in again to list models."),
        ),
        (
            "gemini",
            ListState::Error,
            Some("The model list request failed. Check your connection and try again."),
        ),
    ]
    .into_iter()
    .map(|(provider, state, message)| ProviderStatus {
        provider: provider.to_owned(),
        state,
        message: message.map(str::to_owned),
    })
    .collect()
}

fn preview_providers() -> Vec<ProviderInfo> {
    let built_in = ["anthropic", "openai", "gemini", "antigravity"]
        .into_iter()
        .map(|id| (id, "builtin", None));
    let configurable = [
        ("opencode", Some(KeySource::Stored)),
        ("openrouter", Some(KeySource::Environment)),
        ("ollama", Some(KeySource::NotNeeded)),
        ("together", None),
    ]
    .into_iter()
    .map(|(id, source)| (id, "configurable", source));
    built_in
        .chain(configurable)
        .map(|(id, kind, key_source)| ProviderInfo {
            id: id.to_owned(),
            name: id.to_owned(),
            group: "lab".to_owned(),
            protocol: "built_in".to_owned(),
            base_url: String::new(),
            enabled: true,
            key_source,
            kind: kind.to_owned(),
        })
        .collect()
}

async fn invoke_raw(command: &str, args: &impl Serialize) -> Result<JsValue, ErrorEnvelope> {
    let payload = match args.serialize(&serde_wasm_bindgen::Serializer::json_compatible()) {
        Ok(payload) if payload.is_object() => payload,
        Ok(_) => js_sys::Object::new().into(),
        Err(error) => return Err(internal_error(&error.to_string())),
    };
    let promise =
        tauri_invoke(command, payload).map_err(|raw| internal_error(&format!("{raw:?}")))?;
    match JsFuture::from(promise).await {
        Ok(value) => Ok(value),
        Err(raw) => Err(serde_wasm_bindgen::from_value::<ErrorEnvelope>(raw.clone())
            .unwrap_or_else(|_| internal_error(&format!("{raw:?}")))),
    }
}

pub async fn new_chat() -> Result<(), ErrorEnvelope> {
    invoke("new_chat", &()).await
}

#[derive(Deserialize)]
struct MenuEvent {
    payload: String,
}

fn listen_event(event: &'static str, handler: impl Fn(JsValue) + 'static) {
    if in_browser_only() {
        return;
    }
    let callback = Closure::<dyn FnMut(JsValue)>::new(handler);
    let Ok(id) = transform_callback(callback.as_ref().unchecked_ref(), false) else {
        logging::error!("the {event} listener could not be registered");
        return;
    };
    callback.forget();
    let args = serde_json::json!({
        "event": event,
        "target": { "kind": "Any" },
        "handler": id
    });
    spawn_local(async move {
        if let Err(error) = invoke_raw("plugin:event|listen", &args).await {
            logging::error!("the {event} listener was rejected: {}", error.message);
        }
    });
}

pub fn listen_menu(handler: impl Fn(String) + 'static) {
    listen_event("menu", move |raw| {
        match serde_wasm_bindgen::from_value::<MenuEvent>(raw) {
            Ok(event) => handler(event.payload),
            Err(error) => logging::error!("malformed menu event: {error}"),
        }
    });
}

pub fn listen_models_changed(handler: impl Fn() + 'static) {
    listen_event("models-changed", move |_| handler());
}

pub async fn models_list() -> Result<Vec<ModelInfo>, ErrorEnvelope> {
    invoke_value("models_list", &()).await
}

pub async fn models_refresh(provider: Option<&str>) -> Result<Vec<ModelInfo>, ErrorEnvelope> {
    invoke_value(
        "models_refresh",
        &serde_json::json!({ "provider": provider }),
    )
    .await
}

pub async fn provider_status() -> Result<Vec<ProviderStatus>, ErrorEnvelope> {
    invoke_value("provider_status", &()).await
}

pub async fn providers_list() -> Result<Vec<ProviderInfo>, ErrorEnvelope> {
    invoke_value("providers_list", &()).await
}

pub async fn custom_provider_save(
    draft: &CustomProviderDraft,
) -> Result<Vec<ProviderInfo>, ErrorEnvelope> {
    let models = if draft.models_path.trim().is_empty() {
        serde_json::json!({ "kind": "static" })
    } else {
        serde_json::json!({
            "kind": "live",
            "path": draft.models_path.trim(),
            "list_key": "data",
            "id_key": "id",
            "label_key": "name"
        })
    };
    let auth = match draft.auth.as_str() {
        "header" => serde_json::json!({ "kind": "header", "name": draft.auth_header.trim() }),
        "x_api_key" => serde_json::json!({ "kind": "x_api_key" }),
        "none" => serde_json::json!({ "kind": "none" }),
        _ => serde_json::json!({ "kind": "bearer" }),
    };
    let fallback: Vec<String> = draft
        .model_ids
        .split(',')
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .collect();
    let spec = serde_json::json!({
        "id": draft.id.trim(),
        "name": draft.name.trim(),
        "group": "custom",
        "base_url": draft.base_url.trim(),
        "protocol": draft.protocol,
        "auth": auth,
        "extra_headers": [],
        "models": models,
        "fallback_models": fallback,
        "models_dev_key": serde_json::Value::Null,
        "reasoning": { "kind": "none" },
        "reasoning_delta_fields": [],
        "credential_key": draft.id.trim(),
        "env_var": serde_json::Value::Null,
        "send_version": draft.protocol == "anthropic_messages",
        "context_window": serde_json::Value::Null,
        "max_output": serde_json::Value::Null,
        "notes_url": serde_json::Value::Null
    });
    invoke_value("custom_provider_save", &serde_json::json!({ "spec": spec })).await
}

pub async fn custom_provider_delete(id: &str) -> Result<Vec<ProviderInfo>, ErrorEnvelope> {
    invoke_value("custom_provider_delete", &serde_json::json!({ "id": id })).await
}

pub async fn provider_enable(id: &str, enabled: bool) -> Result<Vec<ProviderInfo>, ErrorEnvelope> {
    invoke_value(
        "provider_enable",
        &serde_json::json!({ "id": id, "enabled": enabled }),
    )
    .await
}

pub async fn project_pick() -> Result<Vec<ProjectEntry>, ErrorEnvelope> {
    invoke_value("project_pick", &()).await
}

pub async fn project_remove(id: &str) -> Result<Vec<ProjectEntry>, ErrorEnvelope> {
    invoke_value("project_remove", &serde_json::json!({ "id": id })).await
}
