use std::path::PathBuf;

use bh_config::Settings;
use bh_ext::skills::normalize_name;
use bh_types::{
    AuthStyle, ModelSource, Protocol, ProviderGroup, ProviderSpec, ToolSpec, ipc::ToolPreview,
};
use serde_json::{Map, Value, json};

use super::{
    Agent,
    app_config::{self, Act, Plan, required, text},
    app_history::{Change, Draft, FileEdit, current, global, plan_files},
    spec,
};
use crate::app_control::{self, AppControl};

pub(super) const NAMES: [&str; 7] = [
    "profile_list",
    "profile_save",
    "profile_apply",
    "profile_remove",
    "provider_list",
    "provider_save",
    "provider_remove",
];

pub(super) fn specs() -> Vec<ToolSpec> {
    vec![
        spec(
            "profile_list",
            "List the saved sets of settings and what each one changes.",
            r#"{"type":"object","properties":{},"required":[],"additionalProperties":false}"#,
        ),
        spec(
            "profile_save",
            "Save a named set of settings the user can switch to later, for example a quick or a careful way of working. It changes nothing until profile_apply. Give changes with new values, keys to keep the current values of those settings, or both. Saving under a known name replaces it.",
            r#"{"type":"object","properties":{"name":{"type":"string","minLength":1},"changes":{"type":"object","description":"Setting key to value, as in settings_update."},"keys":{"type":"array","items":{"type":"string"},"description":"Settings whose current value is saved."}},"required":["name"],"additionalProperties":false}"#,
        ),
        spec(
            "profile_apply",
            "Switch to a saved set of settings. The user sees every change first.",
            r#"{"type":"object","properties":{"name":{"type":"string","minLength":1}},"required":["name"],"additionalProperties":false}"#,
        ),
        spec(
            "profile_remove",
            "Delete a saved set of settings. The settings in use stay as they are.",
            r#"{"type":"object","properties":{"name":{"type":"string","minLength":1}},"required":["name"],"additionalProperties":false}"#,
        ),
        spec(
            "provider_list",
            "List the model providers: the ones with usable models now, the switched off ones and the custom ones with their addresses. Never shows keys.",
            r#"{"type":"object","properties":{},"required":[],"additionalProperties":false}"#,
        ),
        spec(
            "provider_save",
            "Add a custom model provider or change one, for example a local LM Studio, Ollama or llama.cpp server or another OpenAI or Anthropic compatible service. A server on this computer needs no key. For any other the user enters the key in Settings > Providers; never ask for a key in the conversation. Omitted fields of an existing provider stay as they are.",
            r#"{"type":"object","properties":{"id":{"type":"string","minLength":1,"description":"Lowercase letters, digits and dashes, for example lm-studio."},"name":{"type":"string"},"base_url":{"type":"string","description":"For example http://localhost:1234/v1. Other computers need https."},"protocol":{"type":"string","enum":["openai_chat","openai_responses","anthropic_messages"],"description":"Defaults to openai_chat."},"models":{"type":"array","items":{"type":"string"},"description":"Fixed model names. Leave out to read the list from the server; an empty list goes back to that."},"needs_key":{"type":"boolean","description":"Defaults to false on this computer and true elsewhere."},"context_window":{"type":"integer","minimum":1000,"maximum":10000000},"max_output":{"type":"integer","minimum":256,"maximum":1000000}},"required":["id"],"additionalProperties":false}"#,
        ),
        spec(
            "provider_remove",
            "Remove a custom model provider and erase its saved key. To keep it, switch it off with settings_update and disabled_providers.",
            r#"{"type":"object","properties":{"id":{"type":"string","minLength":1}},"required":["id"],"additionalProperties":false}"#,
        ),
    ]
}

pub(super) async fn plan(
    agent: &Agent<'_>,
    app: &dyn AppControl,
    name: &str,
    args: &Value,
) -> Result<Plan, String> {
    match name {
        "profile_list" => list_profiles(agent),
        "profile_save" => save_profile(agent, app, args).await,
        "profile_apply" => {
            let (name, path) = profile(agent, args)?;
            let changes = read_profile(&path)?;
            let mut plan = app_config::plan_settings(app, &json!({ "changes": changes })).await?;
            plan.preview.title = format!("Switch to the settings profile {name}");
            Ok(plan)
        }
        "profile_remove" => {
            let (name, path) = profile(agent, args)?;
            let before = Some(current(&path)?.ok_or("There is no such profile.")?);
            plan_files(
                agent,
                Draft {
                    title: format!("Delete the settings profile {name}"),
                    note: None,
                    summary: format!(
                        "Deleted the profile {name}. The settings in use did not change."
                    ),
                    edits: vec![FileEdit {
                        path,
                        before,
                        after: None,
                    }],
                    source: None,
                    created: None,
                },
            )
        }
        "provider_list" => list_providers(app).await,
        "provider_save" => save_provider(&app.settings()?, args),
        "provider_remove" => remove_provider(&app.settings()?, args),
        _ => Err("Unknown operation.".to_owned()),
    }
}

fn profile(agent: &Agent<'_>, args: &Value) -> Result<(String, PathBuf), String> {
    let name = normalize_name(&required(args, "name")?)
        .ok_or("The name needs letters or digits, at most 64.")?;
    let path = global(agent)?.join("profiles").join(format!("{name}.json"));
    Ok((name, path))
}

fn read_profile(path: &std::path::Path) -> Result<Map<String, Value>, String> {
    let text = current(path)?.ok_or("There is no such profile. See profile_list.")?;
    serde_json::from_str(&text).map_err(|error| format!("The profile cannot be read: {error}"))
}

fn list_profiles(agent: &Agent<'_>) -> Result<Plan, String> {
    let folder = global(agent)?.join("profiles");
    let mut rows = Map::new();
    for entry in std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
    {
        let path = entry.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "json")
            && let Some(name) = path.file_stem()
        {
            let shown = read_profile(&path).map_or_else(Value::String, Value::Object);
            rows.insert(name.to_string_lossy().into_owned(), shown);
        }
    }
    Ok(Plan::report(
        "List settings profiles",
        if rows.is_empty() {
            "No profiles are saved yet.".to_owned()
        } else {
            Value::Object(rows).to_string()
        },
    ))
}

async fn save_profile(
    agent: &Agent<'_>,
    app: &dyn AppControl,
    args: &Value,
) -> Result<Plan, String> {
    let (name, path) = profile(agent, args)?;
    let mut wanted = args["changes"].as_object().cloned().unwrap_or_default();
    let settings = app.settings()?;
    for key in args["keys"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        let (key, value) = app_config::value_of(&settings, key)?;
        wanted.entry(key).or_insert(value);
    }
    let checked = app_config::plan_settings(app, &json!({ "changes": wanted })).await?;
    let Act::Settings(changes) = checked.act else {
        return Err("The settings could not be read.".to_owned());
    };
    let changes: Map<String, Value> = changes
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect();
    let text = serde_json::to_string_pretty(&changes).map_err(|error| error.to_string())?;
    let before = current(&path)?;
    plan_files(
        agent,
        Draft {
            title: format!("Save the settings profile {name}"),
            note: Some("Nothing changes until you switch to it.".to_owned()),
            summary: format!("Saved the profile {name}. Switch to it with profile_apply."),
            edits: vec![FileEdit {
                path,
                before,
                after: Some(format!("{text}\n")),
            }],
            source: None,
            created: None,
        },
    )
}

pub(super) fn provider(settings: &Settings, id: &str) -> Option<ProviderSpec> {
    settings
        .custom_providers
        .iter()
        .find(|spec| spec.id == id)
        .cloned()
}

fn protocol_name(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::OpenAiChat => "openai_chat",
        Protocol::OpenAiResponses => "openai_responses",
        Protocol::AnthropicMessages => "anthropic_messages",
    }
}

pub(super) fn about(spec: &ProviderSpec) -> String {
    let models = match &spec.models {
        ModelSource::Live { .. } => "models listed by the server".to_owned(),
        ModelSource::Static => format!("models {}", spec.static_models.join(", ")),
    };
    format!(
        "{} at {} ({}, {models}, {})",
        spec.name,
        spec.base_url,
        protocol_name(spec.protocol),
        if spec.auth == AuthStyle::None {
            "no key"
        } else {
            "needs a key"
        }
    )
}

async fn list_providers(app: &dyn AppControl) -> Result<Plan, String> {
    let settings = app.settings()?;
    let mut usable: Vec<String> = app
        .models()
        .await?
        .into_iter()
        .map(|model| model.provider)
        .collect();
    usable.sort();
    usable.dedup();
    let custom: Vec<Value> = settings
        .custom_providers
        .iter()
        .map(|spec| json!({"id": spec.id, "about": about(spec)}))
        .collect();
    Ok(Plan::report(
        "List model providers",
        json!({
            "chat": settings.provider,
            "usable": usable,
            "switched_off": settings.disabled_providers,
            "custom": custom,
        })
        .to_string(),
    ))
}

fn on_this_computer(address: &str) -> bool {
    reqwest::Url::parse(address).is_ok_and(|url| {
        url.host_str().is_some_and(|host| {
            host.eq_ignore_ascii_case("localhost")
                || host
                    .trim_matches(['[', ']'])
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|address| address.is_loopback())
        })
    })
}

fn live() -> ModelSource {
    ModelSource::Live {
        path: "/models".to_owned(),
        list_key: "data".to_owned(),
        id_key: "id".to_owned(),
        label_key: Some("name".to_owned()),
    }
}

fn number(args: &Value, key: &str) -> Option<u32> {
    args[key]
        .as_u64()
        .and_then(|value| u32::try_from(value).ok())
}

fn save_provider(settings: &Settings, args: &Value) -> Result<Plan, String> {
    let id = required(args, "id")?.to_ascii_lowercase();
    let before = provider(settings, &id);
    let mut next = if let Some(spec) = &before {
        spec.clone()
    } else {
        ProviderSpec {
            name: text(args, "name").unwrap_or_else(|| id.clone()),
            id: id.clone(),
            group: ProviderGroup::Custom,
            base_url: required(args, "base_url")?,
            protocol: Protocol::OpenAiChat,
            auth: AuthStyle::Bearer,
            extra_headers: Vec::new(),
            models: live(),
            static_models: Vec::new(),
            models_dev_key: None,
            reasoning: bh_types::ReasoningStyle::None,
            reasoning_delta_fields: Vec::new(),
            credential_key: id.clone(),
            env_var: None,
            send_version: false,
            context_window: None,
            max_output: None,
            routes: Vec::new(),
            models_url: None,
            filter_models_by_protocol: false,
            session_header: None,
            notes_url: None,
        }
    };
    let moved = before
        .as_ref()
        .zip(text(args, "base_url"))
        .is_some_and(|(spec, address)| spec.base_url != address);
    if moved && !(next.routes.is_empty() && next.models_url.is_none()) {
        return Err(
            "This provider uses several addresses. Change it in Settings > Providers.".to_owned(),
        );
    }
    if let Some(name) = text(args, "name") {
        next.name = name;
    }
    if let Some(address) = text(args, "base_url") {
        next.base_url = address;
    }
    if let Some(protocol) = text(args, "protocol") {
        next.protocol = match protocol.as_str() {
            "openai_chat" => Protocol::OpenAiChat,
            "openai_responses" => Protocol::OpenAiResponses,
            "anthropic_messages" => Protocol::AnthropicMessages,
            _ => return Err(format!("{protocol} is not a known protocol.")),
        };
    }
    if let Some(models) = args["models"].as_array() {
        next.static_models = models
            .iter()
            .filter_map(Value::as_str)
            .map(|model| model.trim().to_owned())
            .filter(|model| !model.is_empty())
            .collect();
        next.models = if next.static_models.is_empty() {
            live()
        } else {
            ModelSource::Static
        };
    }
    next.context_window = number(args, "context_window").or(next.context_window);
    next.max_output = number(args, "max_output").or(next.max_output);
    let local = on_this_computer(&next.base_url);
    let key = args["needs_key"].as_bool();
    if before.is_none() || moved || key.is_some() {
        if key.unwrap_or(!local) {
            if next.auth == AuthStyle::None {
                next.auth = AuthStyle::Bearer;
            }
            next.group = ProviderGroup::Custom;
        } else if local {
            next.auth = AuthStyle::None;
            next.group = ProviderGroup::Local;
        } else {
            return Err("Only a server on this computer can work without a key.".to_owned());
        }
    }
    let next = crate::providers::prepare(next, settings).map_err(|error| error.message)?;
    let needs = next.auth != AuthStyle::None;
    let title = format!(
        "{} the model provider {id}",
        if before.is_some() { "Change" } else { "Add" }
    );
    let summary = format!(
        "Saved the provider {}. {}",
        about(&next),
        if needs {
            "The user enters its key in Settings > Providers, unless it is already there for this address."
        } else {
            "Find its models with model_search."
        }
    );
    Ok(provider_plan(title, summary, id, before, Some(next)))
}

fn provider_plan(
    title: String,
    summary: String,
    id: String,
    before: Option<ProviderSpec>,
    after: Option<ProviderSpec>,
) -> Plan {
    let line = |sign: &str, spec: &Option<ProviderSpec>| {
        spec.as_ref().map(|spec| format!("{sign} {}", about(spec)))
    };
    let diff: Vec<String> = [line("-", &before), line("+", &after)]
        .into_iter()
        .flatten()
        .collect();
    let note = if after.is_some() {
        "Conversations that use this provider are sent to this address."
    } else {
        "Its saved key is erased and does not come back with undo."
    };
    Plan {
        preview: ToolPreview {
            title,
            path: after.as_ref().map(|spec| spec.base_url.clone()),
            diff: Some(diff.join("\n")),
            note: Some(note.to_owned()),
            ..ToolPreview::default()
        },
        act: Act::Change {
            change: Change::Provider {
                id,
                before: before.map(Box::new),
                after: after.map(Box::new),
            },
            summary,
        },
    }
}

fn remove_provider(settings: &Settings, args: &Value) -> Result<Plan, String> {
    let id = required(args, "id")?.to_ascii_lowercase();
    let before = provider(settings, &id).ok_or_else(|| {
        format!("{id} is not a custom provider. Switch it off with disabled_providers instead.")
    })?;
    in_use(settings, &id)?;
    Ok(provider_plan(
        format!("Remove the model provider {id}"),
        format!("Removed the provider {id} and its saved key."),
        id,
        Some(before),
        None,
    ))
}

fn in_use(settings: &Settings, id: &str) -> Result<(), String> {
    if settings.provider == id {
        return Err(format!(
            "The chat model comes from {id}. Choose another model first."
        ));
    }
    Ok(())
}

pub(super) fn store_provider(
    app: &dyn AppControl,
    id: &str,
    before: Option<&ProviderSpec>,
    after: Option<&ProviderSpec>,
) -> Result<(), String> {
    app_control::change(app, |settings| {
        if provider(settings, id).as_ref() != before {
            return Err(format!(
                "The provider {id} changed in the meantime, so nothing was saved."
            ));
        }
        settings.custom_providers.retain(|spec| spec.id != id);
        if let Some(spec) = after {
            let spec =
                crate::providers::prepare(spec.clone(), settings).map_err(|error| error.message)?;
            settings.custom_providers.push(spec);
            settings.disabled_providers.retain(|known| known != id);
            if !settings.enabled_providers.iter().any(|known| known == id) {
                settings.enabled_providers.push(id.to_owned());
            }
            if provider(&settings.clone().sanitized(), id).is_none() {
                return Err("There are too many custom providers.".to_owned());
            }
        } else {
            in_use(settings, id)?;
            settings.enabled_providers.retain(|known| known != id);
            settings.disabled_providers.retain(|known| known != id);
        }
        Ok(())
    })?;
    let erased = if after.is_none() {
        before.map(|spec| spec.credential_key.as_str())
    } else {
        None
    };
    app.provider_changed(id, erased)
}
