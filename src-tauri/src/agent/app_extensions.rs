use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
    time::Duration,
};

use bh_config::Settings;
use bh_ext::plugins::Plugin;
use bh_types::{McpServerSpec, McpTransport, McpVar, ToolOrigin, ipc::ToolPreview};
use serde_json::{Map, Value, json};

use super::{
    Agent,
    app_config::{Act, Plan, set_aside, text},
};
use crate::app_control::{self, AppControl};

const CONNECT_WAIT: Duration = Duration::from_secs(120);
const FIRST_START_TIMEOUT_MS: u64 = 90_000;
const MAX_MANIFEST_BYTES: u64 = 256 * 1024;
const NOT_A_PLUGIN: &str = "This is not a plugin: it has no plugin.json, no .claude-plugin/plugin.json and no skills, so nothing was installed. Do not write a plugin around it. If it is an MCP server, connect it with mcp_server_save, using the start command or address from its README.";

fn extensions<'a>(agent: &Agent<'a>) -> Result<&'a bh_ext::Extensions, String> {
    agent
        .extensions
        .ok_or_else(|| "The extension list is unavailable.".to_owned())
}

fn server_id(raw: &str) -> Result<String, String> {
    let mut id = String::new();
    for character in raw.trim().to_ascii_lowercase().chars() {
        if character.is_ascii_alphanumeric() {
            id.push(character);
        } else if !id.is_empty() && !id.ends_with('-') {
            id.push('-');
        }
    }
    let id: String = id.chars().take(40).collect();
    let id = id.trim_end_matches('-');
    if id.is_empty() {
        return Err("Give the server a short name with letters or digits.".to_owned());
    }
    Ok(id.to_owned())
}

fn merge_vars(vars: &mut Vec<McpVar>, given: &Value, ignore_case: bool) -> Result<(), String> {
    let Some(given) = given.as_object() else {
        return Ok(());
    };
    for (name, value) in given {
        let value = value
            .as_str()
            .ok_or_else(|| format!("The value of {name} must be text."))?;
        vars.retain(|var| {
            var.name != *name && !(ignore_case && var.name.eq_ignore_ascii_case(name))
        });
        if !value.is_empty() {
            vars.push(McpVar {
                name: name.clone(),
                value: value.to_owned(),
            });
        }
    }
    Ok(())
}

fn merged(
    existing: Option<McpServerSpec>,
    id: &str,
    args: &Value,
) -> Result<McpServerSpec, String> {
    let command = text(args, "command");
    let url = text(args, "url");
    if command.is_some() && url.is_some() {
        return Err(
            "Give command for a local server or url for a remote one, not both.".to_owned(),
        );
    }
    if existing.is_none() && command.is_none() && url.is_none() {
        return Err(format!(
            "{id} is not connected yet, so give its command and args, or its url. Look them up in the server's documentation or with mcp_registry_search."
        ));
    }
    let mut server = existing.unwrap_or_else(|| McpServerSpec {
        id: id.to_owned(),
        name: String::new(),
        transport: McpTransport::Stdio,
        command: String::new(),
        args: Vec::new(),
        env: Vec::new(),
        url: String::new(),
        headers: Vec::new(),
        enabled: true,
        timeout_ms: if command.is_some() {
            FIRST_START_TIMEOUT_MS
        } else {
            bh_types::DEFAULT_TIMEOUT_MS
        },
        oauth: false,
    });
    let given_args: Option<Vec<String>> = args["args"].as_array().map(|list| {
        list.iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect()
    });
    if let Some(command) = command {
        server.transport = McpTransport::Stdio;
        server.url.clear();
        server.headers.clear();
        server.oauth = false;
        let mut words = command.split_whitespace();
        let whole_line = given_args.is_none()
            && command.contains(char::is_whitespace)
            && !command.contains(['"', '\'', '\\'])
            && !Path::new(&command).is_file();
        if whole_line && let Some(program) = words.next() {
            program.clone_into(&mut server.command);
            server.args = words.map(str::to_owned).collect();
        } else {
            if server.command != command {
                server.args.clear();
            }
            server.command = command;
        }
    }
    if let Some(url) = url {
        server.transport = McpTransport::Http;
        server.command.clear();
        server.args.clear();
        server.env.clear();
        server.url = url;
    }
    if let Some(list) = given_args {
        server.args = list;
    }
    merge_vars(&mut server.env, &args["env"], cfg!(windows))?;
    merge_vars(&mut server.headers, &args["headers"], true)?;
    if let Some(oauth) = args["oauth"].as_bool() {
        server.oauth = oauth;
    }
    if let Some(timeout) = args["timeout_ms"].as_u64() {
        server.timeout_ms = timeout;
    }
    server.enabled = args["enabled"].as_bool().unwrap_or_else(|| {
        let only_other_fields = args.as_object().is_none_or(|fields| {
            !["command", "args", "url", "env", "headers", "oauth"]
                .iter()
                .any(|key| fields.contains_key(*key))
        });
        server.enabled || !only_other_fields
    });
    server.validate()?;
    server
        .sanitized()
        .ok_or_else(|| "The server entry is not valid.".to_owned())
}

fn var_names(vars: &[McpVar]) -> String {
    vars.iter()
        .map(|var| {
            if var.value.contains("${") {
                format!("{}={}", var.name, var.value)
            } else {
                format!("{}=(hidden)", var.name)
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn start_of(server: &McpServerSpec) -> String {
    match server.transport {
        McpTransport::Stdio => std::iter::once(&server.command)
            .chain(&server.args)
            .cloned()
            .collect::<Vec<_>>()
            .join(" "),
        McpTransport::Http => server.url.clone(),
    }
}

pub(super) fn plan_save(
    agent: &Agent<'_>,
    settings: &Settings,
    args: &Value,
) -> Result<Plan, String> {
    let id = server_id(args["id"].as_str().unwrap_or_default())?;
    let configured = settings.mcp_servers.iter().find(|server| server.id == id);
    let existing = configured.cloned().or_else(|| {
        extensions(agent)
            .ok()?
            .discover(agent.project)
            .plugins
            .into_iter()
            .flat_map(|plugin| plugin.mcp_servers)
            .find(|server| server.id == id)
    });
    if configured.is_none() && settings.mcp_servers.len() >= bh_types::MAX_MCP_SERVERS {
        return Err(format!(
            "Barry already has {} MCP servers. Remove one first.",
            bh_types::MAX_MCP_SERVERS
        ));
    }
    let verb = if existing.is_some() {
        "Change"
    } else {
        "Connect"
    };
    let server = merged(existing, &id, args)?;
    let mut notes = vec![if !server.enabled {
        "The server is saved but switched off.".to_owned()
    } else if server.transport == McpTransport::Stdio {
        "Saved in Barry's settings. This program starts now and every time Barry runs, and its tools become available to Barry.".to_owned()
    } else {
        "Saved in Barry's settings. Barry connects to this address now and every time it runs, and its tools become available to Barry.".to_owned()
    }];
    if !server.env.is_empty() {
        notes.push(format!("Environment: {}", var_names(&server.env)));
    }
    if !server.headers.is_empty() {
        notes.push(format!("Headers: {}", var_names(&server.headers)));
    }
    Ok(Plan {
        preview: ToolPreview {
            title: format!("{verb} the MCP server {id}"),
            command: Some(start_of(&server)),
            note: Some(notes.join("\n")),
            ..ToolPreview::default()
        },
        act: Act::SaveServer(Box::new(server)),
    })
}

pub(super) fn plan_remove(
    agent: &Agent<'_>,
    settings: &Settings,
    raw: &str,
) -> Result<Plan, String> {
    let id = server_id(raw)?;
    if !settings.mcp_servers.iter().any(|server| server.id == id) {
        let owner = extensions(agent)?
            .discover(agent.project)
            .plugins
            .into_iter()
            .find(|plugin| plugin.mcp_servers.iter().any(|server| server.id == id));
        return Err(match owner {
            Some(plugin) => format!(
                "{id} comes from the plugin {}. Switch it off with mcp_server_save and enabled false.",
                plugin.name
            ),
            None => format!(
                "No MCP server named {id} is connected. Connected: {}.",
                settings
                    .mcp_servers
                    .iter()
                    .map(|server| server.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        });
    }
    Ok(Plan {
        preview: ToolPreview {
            title: format!("Remove the MCP server {id}"),
            note: Some(
                "Its tools stop working and it is deleted from Barry's settings.".to_owned(),
            ),
            ..ToolPreview::default()
        },
        act: Act::RemoveServer(id),
    })
}

async fn sync(agent: &Agent<'_>, settings: &Settings) -> Result<bool, String> {
    let extensions = extensions(agent)?;
    let servers = extensions.servers(agent.project, &settings.mcp_servers);
    tokio::select! {
        () = agent.cancel.cancelled() => Err("Cancelled.".to_owned()),
        finished = extensions.mcp_sync_within(&servers, agent.project, CONNECT_WAIT) => Ok(finished),
    }
}

pub(super) async fn save_server(
    agent: &Agent<'_>,
    app: &dyn AppControl,
    server: McpServerSpec,
) -> Result<String, String> {
    let saved = app_control::change(app, |settings| {
        if let Some(existing) = settings
            .mcp_servers
            .iter_mut()
            .find(|existing| existing.id == server.id)
        {
            *existing = server.clone();
        } else {
            settings.mcp_servers.push(server.clone());
        }
        Ok(())
    })?;
    let extensions = extensions(agent)?;
    extensions.mcp().retry(&server.id).await;
    let synced = sync(agent, &saved.after).await;
    app.extensions_changed();
    let finished = synced?;
    let id = &server.id;
    if !server.enabled {
        return Ok(format!("Saved. The MCP server {id} is switched off."));
    }
    let status = extensions
        .mcp()
        .status(std::slice::from_ref(&server))
        .await
        .into_iter()
        .next()
        .ok_or("The server state is unavailable.")?;
    if status.running {
        let names: Vec<String> = extensions
            .mcp()
            .tools()
            .await
            .into_iter()
            .filter(|tool| matches!(&tool.origin, ToolOrigin::Mcp { server } if server == id))
            .map(|tool| tool.name)
            .collect();
        return Ok(format!(
            "Connected. {id} is saved in Barry's settings and runs now with {} tools, ready to call in this turn: {}. If one is not loaded yet, load it with tool_search.",
            names.len(),
            super::excerpt(&names.join(", "), 3000)
        ));
    }
    let reason = status.error.unwrap_or_else(|| {
        if finished {
            "it gave no reason".to_owned()
        } else {
            "it was still starting after two minutes".to_owned()
        }
    });
    let lower = reason.to_ascii_lowercase();
    let next = if server.transport == McpTransport::Http
        && ["401", "403", "unauthorized", "sign in", "oauth"]
            .iter()
            .any(|sign| lower.contains(sign))
    {
        if server.oauth {
            "The user must press Sign in beside this server in Settings > Extensions. Tell them."
        } else {
            "It needs a sign-in. If it supports OAuth, save it again with oauth true and ask the user to press Sign in in Settings > Extensions. Otherwise it needs a key in headers."
        }
    } else {
        "Fix the command, arguments or variables with mcp_server_save, or remove it with mcp_server_remove. Do not create a plugin instead."
    };
    Err(format!(
        "{id} is saved in Barry's settings, but it is not running: {reason}. {next}"
    ))
}

pub(super) async fn remove_server(
    agent: &Agent<'_>,
    app: &dyn AppControl,
    id: &str,
) -> Result<String, String> {
    let saved = app_control::change(app, |settings| {
        settings.mcp_servers.retain(|server| server.id != id);
        Ok(())
    })?;
    let synced = sync(agent, &saved.after).await;
    app.extensions_changed();
    synced?;
    Ok(format!(
        "Removed. The MCP server {id} is no longer in Barry's settings."
    ))
}

pub(super) fn plan_plugin_removal(agent: &Agent<'_>, raw: &str) -> Result<Plan, String> {
    let name = raw.to_ascii_lowercase();
    let plugin = extensions(agent)?
        .discover(agent.project)
        .plugins
        .into_iter()
        .find(|plugin| plugin.name == name)
        .ok_or_else(|| format!("No plugin named {name} is installed."))?;
    if plugin.source == bh_ext::plugins::Source::Builtin {
        return Err(format!(
            "{name} is part of Barry and cannot be removed. Switch its server off with mcp_server_save and enabled false."
        ));
    }
    Ok(Plan {
        preview: ToolPreview {
            title: format!("Uninstall the plugin {name}"),
            path: Some(plugin.directory.display().to_string()),
            note: Some(
                "Its skills, instructions and servers stop working. The folder is kept in Barry's removed folder."
                    .to_owned(),
            ),
            ..ToolPreview::default()
        },
        act: Act::RemovePlugin {
            name,
            directory: plugin.directory,
        },
    })
}

pub(super) async fn remove_plugin(
    agent: &Agent<'_>,
    app: &dyn AppControl,
    name: &str,
    directory: &Path,
) -> Result<String, String> {
    let extensions = extensions(agent)?;
    let settings = app.settings()?;
    let owned: Vec<String> = extensions
        .discover(agent.project)
        .plugins
        .into_iter()
        .filter(|plugin| plugin.directory == directory)
        .flat_map(|plugin| plugin.mcp_servers)
        .map(|server| server.id)
        .filter(|id| !settings.mcp_servers.iter().any(|server| server.id == *id))
        .collect();
    let mut servers = extensions.servers(agent.project, &settings.mcp_servers);
    servers.retain(|server| !owned.contains(&server.id));
    extensions
        .mcp_sync_within(&servers, agent.project, CONNECT_WAIT)
        .await;
    let moved = set_aside(
        directory,
        Some(extensions.global().join("removed").join("plugins")),
    );
    let synced = sync(agent, &settings).await;
    app.extensions_changed();
    let kept = moved?;
    synced?;
    Ok(format!(
        "Uninstalled {name}. Its folder was kept as {}.",
        kept.display()
    ))
}

pub(super) enum Installed {
    Plugin,
    Skill(PathBuf),
}

fn read_json(path: &Path) -> Option<Value> {
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_MANIFEST_BYTES {
        return None;
    }
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn has_skills(folder: &Path) -> bool {
    std::fs::read_dir(folder).is_ok_and(|entries| {
        entries
            .filter_map(Result::ok)
            .any(|entry| entry.path().join("SKILL.md").is_file())
    })
}

fn pairs(value: &Value) -> Vec<Value> {
    value
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(name, value)| Some(json!({"name": name, "value": value.as_str()?})))
        .collect()
}

fn foreign_servers(source: &Value, root: &Path) -> Vec<Value> {
    let servers = source.get("mcpServers").unwrap_or(source);
    let folder = root.to_string_lossy().into_owned();
    let mut found = Vec::new();
    for (name, server) in servers.as_object().into_iter().flatten() {
        let Ok(id) = server_id(name) else { continue };
        let mut entry = Map::new();
        entry.insert("id".to_owned(), json!(id));
        if let Some(url) = server["url"].as_str() {
            entry.insert("transport".to_owned(), json!("http"));
            entry.insert("url".to_owned(), json!(url));
            entry.insert("headers".to_owned(), json!(pairs(&server["headers"])));
        } else if let Some(command) = server["command"].as_str() {
            entry.insert("command".to_owned(), json!(command));
            entry.insert("args".to_owned(), server["args"].clone());
            entry.insert("env".to_owned(), json!(pairs(&server["env"])));
            entry.insert("timeout_ms".to_owned(), json!(FIRST_START_TIMEOUT_MS));
            if !server["args"].is_array() {
                entry.insert("args".to_owned(), json!([]));
            }
        } else {
            continue;
        }
        found.push(with_folder(Value::Object(entry), &folder));
    }
    found
}

fn with_folder(value: Value, folder: &str) -> Value {
    match value {
        Value::String(text) => Value::String(text.replace("${CLAUDE_PLUGIN_ROOT}", folder)),
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .map(|item| with_folder(item, folder))
                .collect(),
        ),
        Value::Object(fields) => Value::Object(
            fields
                .into_iter()
                .map(|(key, value)| (key, with_folder(value, folder)))
                .collect(),
        ),
        other => other,
    }
}

pub(super) fn plain(text: &str) -> String {
    bh_provider::redact_secrets(text)
        .chars()
        .map(|c| {
            let hidden = matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}');
            if c.is_control() || hidden { ' ' } else { c }
        })
        .collect()
}

pub(super) fn contents(plugin: &Plugin) -> String {
    let named = |names: Vec<String>| {
        if names.is_empty() {
            "none".to_owned()
        } else {
            plain(&names.join(", "))
        }
    };
    let skills = bh_ext::skills::in_plugin(plugin)
        .into_iter()
        .map(|skill| skill.name)
        .collect();
    let files = plugin
        .instructions
        .iter()
        .filter_map(|path| Some(path.file_name()?.to_string_lossy().into_owned()))
        .collect();
    let mut out = String::new();
    if !plugin.description.is_empty() {
        let _ = writeln!(out, "{}", plain(&super::excerpt(&plugin.description, 300)));
    }
    let _ = write!(
        out,
        "Skills: {}\nInstruction files: {}\nMCP servers: ",
        named(skills),
        named(files)
    );
    if plugin.mcp_servers.is_empty() {
        out.push_str("none");
    }
    for server in &plugin.mcp_servers {
        let verb = match server.transport {
            McpTransport::Stdio => "runs",
            McpTransport::Http => "connects to",
        };
        let off = if server.enabled {
            ""
        } else {
            " (switched off)"
        };
        let _ = write!(
            out,
            "\n  {}{off} {verb}: {}",
            server.id,
            plain(&start_of(server))
        );
        if !server.env.is_empty() {
            let _ = write!(out, "\n    Environment: {}", plain(&var_names(&server.env)));
        }
        if !server.headers.is_empty() {
            let _ = write!(out, "\n    Headers: {}", plain(&var_names(&server.headers)));
        }
    }
    if let Some(problem) = &plugin.problem {
        let _ = write!(out, "\nProblem: {}", plain(problem));
    }
    out
}

pub(super) fn adapt(folder: &Path, name: &str, target: &Path) -> Result<bool, String> {
    if folder.join("plugin.json").is_file() {
        return Ok(true);
    }
    let foreign = read_json(&folder.join(".claude-plugin").join("plugin.json"));
    let skills = has_skills(&folder.join("skills"));
    if foreign.is_none() && !skills {
        if folder.join("SKILL.md").is_file() {
            return Ok(false);
        }
        return Err(NOT_A_PLUGIN.to_owned());
    }
    let foreign = foreign.unwrap_or_default();
    let mut servers = foreign_servers(&foreign["mcpServers"], target);
    if servers.is_empty()
        && let Some(listed) = read_json(&folder.join(".mcp.json"))
    {
        servers = foreign_servers(&listed, target);
    }
    let manifest = json!({
        "name": name,
        "version": foreign["version"].as_str().unwrap_or_default(),
        "description": foreign["description"].as_str().unwrap_or_default(),
        "skills": if skills { json!(["skills"]) } else { json!([]) },
        "mcpServers": servers,
    });
    let text = serde_json::to_string_pretty(&manifest).map_err(|error| error.to_string())?;
    std::fs::write(folder.join("plugin.json"), text)
        .map_err(|error| format!("plugin.json cannot be written: {error}"))?;
    Ok(true)
}

pub(super) async fn after_install(
    agent: &Agent<'_>,
    name: &str,
    target: &Path,
    installed: Installed,
) -> Result<String, String> {
    let app = agent.run.and_then(|run| run.app.as_deref());
    if let Installed::Skill(path) = installed {
        if let Some(app) = app {
            app.extensions_changed();
        }
        return Ok(format!(
            "Installed {name} as a skill in {}. Read it with the skill tool.",
            path.display()
        ));
    }
    let extensions = extensions(agent)?;
    let plugin = extensions
        .discover(agent.project)
        .plugins
        .into_iter()
        .find(|plugin| plugin.directory == target)
        .ok_or_else(|| {
            format!(
                "The files are in {}, but another plugin has the same name, so this one is not used.",
                target.display()
            )
        })?;
    let mut out = format!(
        "Installed {} in {}. It adds {} skill folders, {} instruction files and {} MCP servers, and it is active now.",
        plugin.name,
        target.display(),
        plugin.skills.len(),
        plugin.instructions.len(),
        plugin.mcp_servers.len()
    );
    if let Some(problem) = &plugin.problem {
        out.push_str(" Problem: ");
        out.push_str(problem);
    }
    if let Some(app) = app {
        let settings = app.settings()?;
        if !plugin.mcp_servers.is_empty() {
            let ids: Vec<&str> = plugin
                .mcp_servers
                .iter()
                .map(|server| server.id.as_str())
                .collect();
            if plugin.source == bh_ext::plugins::Source::Project {
                let _ = write!(
                    out,
                    " Servers of a project plugin do not start on their own. If the user wants them, call mcp_server_save with only the id for: {}.",
                    ids.join(", ")
                );
            } else {
                sync(agent, &settings).await?;
                for status in extensions.mcp().status(&plugin.mcp_servers).await {
                    if status.running {
                        let _ = write!(out, " {} runs with {} tools.", status.id, status.tools);
                    } else {
                        let _ = write!(
                            out,
                            " {} is not running: {}.",
                            status.id,
                            status.error.as_deref().unwrap_or("still starting")
                        );
                    }
                }
            }
        }
        app.extensions_changed();
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir::TestDir;

    #[test]
    fn a_server_is_created_and_later_changed_in_place() {
        let args = json!({"command": "npx -y @playwright/mcp@latest", "env": {"TOKEN": "a"}});
        let server = merged(None, "playwright", &args).unwrap();
        assert_eq!(server.command, "npx");
        assert_eq!(server.args, ["-y", "@playwright/mcp@latest"]);
        assert!(server.enabled);
        let off = merged(
            Some(server.clone()),
            "playwright",
            &json!({"enabled": false}),
        )
        .unwrap();
        assert!(!off.enabled);
        assert_eq!(off.args, server.args);
        assert_eq!(off.env, server.env);
        let on = merged(
            Some(off.clone()),
            "playwright",
            &json!({"env": {"TOKEN": ""}}),
        )
        .unwrap();
        assert!(on.enabled && on.env.is_empty());
        let remote = merged(
            Some(off),
            "playwright",
            &json!({"url": "https://example.com/mcp"}),
        )
        .unwrap();
        assert_eq!(remote.transport, McpTransport::Http);
        assert!(remote.command.is_empty() && remote.env.is_empty());
        assert!(merged(None, "x", &json!({})).is_err());
        assert!(merged(None, "x", &json!({"command": "a", "url": "https://b"})).is_err());
        assert_eq!(server_id("My Server_1").unwrap(), "my-server-1");
        assert!(server_id("--").is_err());
    }

    #[test]
    fn secrets_are_not_shown_on_the_card() {
        let vars = [("TOKEN", "sk-live"), ("OTHER", "${OTHER}")].map(|(name, value)| McpVar {
            name: name.to_owned(),
            value: value.to_owned(),
        });
        assert_eq!(var_names(&vars), "TOKEN=(hidden), OTHER=${OTHER}");
    }

    #[test]
    fn plugins_made_for_other_apps_are_adapted() {
        let dir = TestDir::new("bh-adapt");
        let root = dir.parent().unwrap();
        let plugin = root.join("plugins").join("demo");
        std::fs::create_dir_all(plugin.join(".claude-plugin")).unwrap();
        std::fs::create_dir_all(plugin.join("skills").join("one")).unwrap();
        std::fs::write(
            plugin.join("skills").join("one").join("SKILL.md"),
            "---\nname: one\ndescription: One\n---\nText\n",
        )
        .unwrap();
        std::fs::write(
            plugin.join(".claude-plugin").join("plugin.json"),
            r#"{"name":"demo","description":"Demo","version":"2.0.0"}"#,
        )
        .unwrap();
        std::fs::write(plugin.join(".mcp.json"), r#"{"mcpServers":{"Demo Tools":{"command":"node","args":["${CLAUDE_PLUGIN_ROOT}/server.js"],"env":{"A":"b"}},"web":{"type":"http","url":"https://example.com/mcp"}}}"#).unwrap();
        assert_eq!(adapt(&plugin, "demo", &plugin), Ok(true));
        let extensions = bh_ext::Extensions::new(root.to_path_buf());
        let found = extensions.discover(None);
        let installed = found
            .plugins
            .iter()
            .find(|plugin| plugin.name == "demo")
            .unwrap();
        assert_eq!(installed.problem, None);
        assert_eq!(installed.version, "2.0.0");
        let ids: Vec<&str> = installed
            .mcp_servers
            .iter()
            .map(|server| server.id.as_str())
            .collect();
        assert_eq!(ids, ["demo-tools", "web"]);
        assert!(installed.mcp_servers[0].args[0].ends_with("server.js"));
        assert!(!installed.mcp_servers[0].args[0].contains("${"));
        assert!(found.skill("one").is_some());

        let skill = root.join("plugins").join("solo");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: solo\ndescription: Solo\n---\nText\n",
        )
        .unwrap();
        assert_eq!(adapt(&skill, "solo", &skill), Ok(false));

        let server = root.join("plugins").join("server");
        std::fs::create_dir_all(&server).unwrap();
        assert!(
            adapt(&server, "server", &server)
                .err()
                .unwrap()
                .contains("mcp_server_save")
        );
    }
}
