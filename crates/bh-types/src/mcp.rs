use serde::{Deserialize, Serialize};

pub const CONNECTORS: [(&str, &str, &str); 4] = [
    (
        "microsoft-learn",
        "Microsoft Learn",
        "https://learn.microsoft.com/api/mcp",
    ),
    (
        "cloudflare-docs",
        "Cloudflare Docs",
        "https://docs.mcp.cloudflare.com/mcp",
    ),
    (
        "aws-knowledge",
        "AWS Knowledge",
        "https://knowledge-mcp.global.api.aws",
    ),
    (
        "deepwiki",
        "DeepWiki · public repositories",
        "https://mcp.deepwiki.com/mcp",
    ),
];

pub const MAX_MCP_SERVERS: usize = 32;
pub const MAX_MCP_ARGS: usize = 64;
pub const MAX_MCP_VARS: usize = 32;
pub const MIN_TIMEOUT_MS: u64 = 1_000;
pub const MAX_TIMEOUT_MS: u64 = 600_000;
pub const DEFAULT_TIMEOUT_MS: u64 = 30_000;

const MAX_ID_LEN: usize = 40;
const MAX_NAME_CHARS: usize = 80;
const MAX_ARG_CHARS: usize = 4_096;
const MAX_VAR_VALUE_CHARS: usize = 4_096;
const MAX_VAR_NAME_CHARS: usize = 64;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpTransport {
    #[default]
    Stdio,
    Http,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpVar {
    pub name: String,
    #[serde(default)]
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerSpec {
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default)]
    pub transport: McpTransport,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub command: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env: Vec<McpVar>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub headers: Vec<McpVar>,
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
    #[serde(default = "default_timeout")]
    pub timeout_ms: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub oauth: bool,
}

impl McpServerSpec {
    pub fn validate(&self) -> Result<(), String> {
        if !is_server_id(&self.id) {
            return Err(format!(
                "the server id \"{}\" must be 1 to {MAX_ID_LEN} lowercase letters, digits or dashes, starting with a letter or digit",
                self.id
            ));
        }
        match self.transport {
            McpTransport::Stdio => {
                if self.command.trim().is_empty() {
                    return Err(format!("the server \"{}\" has no command", self.id));
                }
                if self.command.chars().any(char::is_control) {
                    return Err(format!(
                        "the command of the server \"{}\" contains a control character",
                        self.id
                    ));
                }
                if self.args.len() > MAX_MCP_ARGS {
                    return Err(format!(
                        "the server \"{}\" has more than {MAX_MCP_ARGS} arguments",
                        self.id
                    ));
                }
            }
            McpTransport::Http => {
                if !is_http_url(&self.url) {
                    return Err(format!(
                        "the server \"{}\" needs an http or https url",
                        self.id
                    ));
                }
            }
        }
        if self.oauth && self.transport != McpTransport::Http {
            return Err(format!(
                "the server \"{}\" can sign in with OAuth only over http",
                self.id
            ));
        }
        if self.env.len() > MAX_MCP_VARS || self.headers.len() > MAX_MCP_VARS {
            return Err(format!(
                "the server \"{}\" has more than {MAX_MCP_VARS} environment variables or headers",
                self.id
            ));
        }
        for var in &self.env {
            if !is_env_name(&var.name) {
                return Err(format!(
                    "the environment variable \"{}\" of the server \"{}\" is not a valid name",
                    var.name, self.id
                ));
            }
            if var.value.chars().any(char::is_control) {
                return Err(format!(
                    "the value of the environment variable \"{}\" contains a control character",
                    var.name
                ));
            }
        }
        for header in &self.headers {
            if !is_header_name(&header.name) {
                return Err(format!(
                    "the header \"{}\" of the server \"{}\" is not a valid name",
                    header.name, self.id
                ));
            }
            if header.value.chars().any(char::is_control) {
                return Err(format!(
                    "the value of the header \"{}\" contains a control character",
                    header.name
                ));
            }
        }
        if !(MIN_TIMEOUT_MS..=MAX_TIMEOUT_MS).contains(&self.timeout_ms) {
            return Err(format!(
                "the timeout of the server \"{}\" must be between {MIN_TIMEOUT_MS} and {MAX_TIMEOUT_MS} milliseconds",
                self.id
            ));
        }
        Ok(())
    }

    pub fn sanitized(self) -> Option<Self> {
        let spec = Self {
            id: self.id.trim().to_ascii_lowercase(),
            name: self.name.trim().chars().take(MAX_NAME_CHARS).collect(),
            transport: self.transport,
            command: self.command.trim().to_owned(),
            url: self.url.trim().to_owned(),
            args: self
                .args
                .into_iter()
                .take(MAX_MCP_ARGS)
                .map(|argument| argument.chars().take(MAX_ARG_CHARS).collect())
                .collect(),
            env: self
                .env
                .into_iter()
                .filter(|var| is_env_name(&var.name) && !var.value.chars().any(char::is_control))
                .map(|var| McpVar {
                    value: var.value.chars().take(MAX_VAR_VALUE_CHARS).collect(),
                    ..var
                })
                .collect(),
            headers: self
                .headers
                .into_iter()
                .filter(|header| is_header_name(&header.name))
                .map(|header| McpVar {
                    value: header
                        .value
                        .chars()
                        .filter(|character| !character.is_control())
                        .take(MAX_VAR_VALUE_CHARS)
                        .collect(),
                    ..header
                })
                .collect(),
            enabled: self.enabled,
            timeout_ms: self.timeout_ms.clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS),
            oauth: self.oauth,
        };
        spec.validate().ok().map(|()| spec)
    }
}

pub fn sanitized_mcp_servers(
    specs: Vec<McpServerSpec>,
) -> (Vec<McpServerSpec>, Vec<(usize, String)>) {
    let mut kept: Vec<McpServerSpec> = Vec::new();
    let mut refused = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for (index, spec) in specs.into_iter().enumerate() {
        let Some(spec) = spec.sanitized() else {
            refused.push((index, "the server entry is not valid".to_owned()));
            continue;
        };
        if seen.contains(&spec.id) {
            refused.push((index, format!("the server id \"{}\" is repeated", spec.id)));
            continue;
        }
        if kept.len() == MAX_MCP_SERVERS {
            refused.push((
                index,
                format!("there are more than {MAX_MCP_SERVERS} servers"),
            ));
            continue;
        }
        seen.push(spec.id.clone());
        kept.push(spec);
    }
    (kept, refused)
}

fn enabled_by_default() -> bool {
    true
}

fn default_timeout() -> u64 {
    DEFAULT_TIMEOUT_MS
}

pub fn is_server_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= MAX_ID_LEN
        && bytes
            .first()
            .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
}

fn is_http_url(url: &str) -> bool {
    let Some(rest) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
    else {
        return false;
    };
    if rest.is_empty() || rest.chars().any(char::is_whitespace) {
        return false;
    }
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    !host.is_empty() && !host.starts_with(':')
}

fn is_env_name(name: &str) -> bool {
    if name.is_empty() || name.len() > MAX_VAR_NAME_CHARS {
        return false;
    }
    let mut characters = name.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && characters.all(|character| character.is_ascii_alphanumeric() || character == '_')
}

fn is_header_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_VAR_NAME_CHARS
        && name.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'!' | b'`')
        })
}

#[cfg(test)]
mod tests {
    use super::{McpServerSpec, McpTransport, McpVar, sanitized_mcp_servers};

    fn stdio(id: &str) -> McpServerSpec {
        McpServerSpec {
            id: id.to_owned(),
            name: String::new(),
            transport: McpTransport::Stdio,
            command: "npx".to_owned(),
            args: vec!["-y".to_owned(), "@example/server".to_owned()],
            env: Vec::new(),
            url: String::new(),
            headers: Vec::new(),
            enabled: true,
            timeout_ms: 30_000,
            oauth: false,
        }
    }

    fn http(id: &str) -> McpServerSpec {
        McpServerSpec {
            transport: McpTransport::Http,
            command: String::new(),
            args: Vec::new(),
            url: "https://example.test/mcp".to_owned(),
            ..stdio(id)
        }
    }

    #[test]
    fn a_stdio_server_needs_a_command() {
        let mut spec = stdio("docs");
        assert!(spec.validate().is_ok());
        spec.command.clear();
        assert!(spec.validate().is_err());
    }

    #[test]
    fn an_http_server_needs_an_http_url() {
        let mut spec = http("docs");
        assert!(spec.validate().is_ok());
        spec.url = "file:///tmp/mcp".to_owned();
        assert!(spec.validate().is_err());
        spec.url = "https://".to_owned();
        assert!(spec.validate().is_err());
    }

    #[test]
    fn a_header_with_a_newline_is_refused() {
        let mut spec = http("docs");
        spec.headers = vec![McpVar {
            name: "Authorization".to_owned(),
            value: "Bearer x\r\nHost: evil".to_owned(),
        }];
        assert!(spec.validate().is_err());
    }

    #[test]
    fn an_id_with_capitals_or_spaces_is_refused() {
        let long = "a".repeat(41);
        for id in ["Docs", "my server", "", "-leading", long.as_str()] {
            assert!(stdio(id).validate().is_err(), "{id} was accepted");
        }
        assert!(stdio("my-server-2").validate().is_ok());
    }

    #[test]
    fn the_timeout_is_clamped_by_sanitizing() {
        let mut spec = stdio("docs");
        spec.timeout_ms = 5;
        assert_eq!(spec.sanitized().unwrap().timeout_ms, 1_000);
        let mut spec = stdio("docs");
        spec.timeout_ms = 9_000_000;
        assert_eq!(spec.sanitized().unwrap().timeout_ms, 600_000);
    }

    #[test]
    fn a_repeated_id_keeps_the_first_server() {
        let (kept, refused) = sanitized_mcp_servers(vec![stdio("docs"), stdio("docs")]);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].id, "docs");
        assert_eq!(refused.len(), 1);
    }

    #[test]
    fn an_entry_beyond_the_limit_is_dropped() {
        let specs = (0..40).map(|index| stdio(&format!("s-{index}"))).collect();
        let (kept, refused) = sanitized_mcp_servers(specs);
        assert_eq!(kept.len(), super::MAX_MCP_SERVERS);
        assert_eq!(refused.len(), 40 - super::MAX_MCP_SERVERS);
    }

    #[test]
    fn a_server_round_trips_through_json() {
        let spec = http("docs");
        let text = serde_json::to_string(&spec).unwrap();
        let read: McpServerSpec = serde_json::from_str(&text).unwrap();
        assert_eq!(read, spec);
    }

    #[test]
    fn an_omitted_enabled_flag_means_on() {
        let spec: McpServerSpec =
            serde_json::from_str(r#"{"id":"docs","command":"node","url":""}"#).unwrap();
        assert!(spec.enabled);
        assert_eq!(spec.transport, McpTransport::Stdio);
        assert_eq!(spec.timeout_ms, super::DEFAULT_TIMEOUT_MS);
    }
}
