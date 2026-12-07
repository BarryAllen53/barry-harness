use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    AuthMissing,
    AuthInvalid,
    PermissionDenied,
    RateLimited,
    Overloaded,
    QuotaExceeded,
    InvalidRequest,
    ContextExceeded,
    ContentRefused,
    ModelUnavailable,
    NetworkUnreachable,
    Timeout,
    TruncatedStream,
    ProviderProtocol,
    ToolInvalidInput,
    ToolFailed,
    ToolTimeout,
    PolicyDenied,
    SandboxFailure,
    McpUnavailable,
    McpProtocol,
    StoreCorrupt,
    StoreBusy,
    MigrationFailed,
    KeyringUnavailable,
    ConfigInvalid,
    Cancelled,
    Internal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UserAction {
    AddApiKey,
    ReplaceApiKey,
    ReduceContext,
    ChangeModel,
    Retry,
    OpenSettings,
    ReviewPolicy,
}

impl ErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AuthMissing => "auth_missing",
            Self::AuthInvalid => "auth_invalid",
            Self::PermissionDenied => "permission_denied",
            Self::RateLimited => "rate_limited",
            Self::Overloaded => "overloaded",
            Self::QuotaExceeded => "quota_exceeded",
            Self::InvalidRequest => "invalid_request",
            Self::ContextExceeded => "context_exceeded",
            Self::ContentRefused => "content_refused",
            Self::ModelUnavailable => "model_unavailable",
            Self::NetworkUnreachable => "network_unreachable",
            Self::Timeout => "timeout",
            Self::TruncatedStream => "truncated_stream",
            Self::ProviderProtocol => "provider_protocol",
            Self::ToolInvalidInput => "tool_invalid_input",
            Self::ToolFailed => "tool_failed",
            Self::ToolTimeout => "tool_timeout",
            Self::PolicyDenied => "policy_denied",
            Self::SandboxFailure => "sandbox_failure",
            Self::McpUnavailable => "mcp_unavailable",
            Self::McpProtocol => "mcp_protocol",
            Self::StoreCorrupt => "store_corrupt",
            Self::StoreBusy => "store_busy",
            Self::MigrationFailed => "migration_failed",
            Self::KeyringUnavailable => "keyring_unavailable",
            Self::ConfigInvalid => "config_invalid",
            Self::Cancelled => "cancelled",
            Self::Internal => "internal",
        }
    }

    pub fn explanation(self) -> &'static str {
        match self {
            Self::AuthMissing => "No sign-in or API key is saved for this provider",
            Self::AuthInvalid => "The provider rejected the sign-in or API key",
            Self::PermissionDenied => {
                "The provider says this account may not use that model or feature"
            }
            Self::RateLimited => "The provider is limiting how fast requests can be sent",
            Self::Overloaded => "The provider's servers are overloaded right now",
            Self::QuotaExceeded => "The account has used up its quota or usage limit",
            Self::InvalidRequest => "The request was not valid",
            Self::ContextExceeded => "The conversation is longer than the model can read",
            Self::ContentRefused => "The model refused to answer this content",
            Self::ModelUnavailable => {
                "The chosen model does not exist or is not available to this account"
            }
            Self::NetworkUnreachable => "The provider could not be reached over the network",
            Self::Timeout => "The provider took too long to answer",
            Self::TruncatedStream => "The provider's answer was cut off before it finished",
            Self::ProviderProtocol => "The provider answered in a way Barry does not understand",
            Self::ToolInvalidInput => "A tool was called with arguments it cannot use",
            Self::ToolFailed => "A tool ran and failed",
            Self::ToolTimeout => "A tool ran for too long and was stopped",
            Self::PolicyDenied => {
                "A permission rule, hook or the project folder boundary refused the action"
            }
            Self::SandboxFailure => "The isolated environment for a tool could not be set up",
            Self::McpUnavailable => "An MCP server could not be started or reached",
            Self::McpProtocol => "An MCP server answered in a way Barry does not understand",
            Self::StoreCorrupt => "The saved conversation file is damaged",
            Self::StoreBusy => "The saved conversation file is in use by another Barry",
            Self::MigrationFailed => "Saved data could not be upgraded to this version",
            Self::KeyringUnavailable => "Windows Credential Manager could not be used",
            Self::ConfigInvalid => "A setting has a value Barry cannot use",
            Self::Cancelled => "The action was stopped before it finished",
            Self::Internal => "Barry hit an unexpected internal problem",
        }
    }

    pub fn fix(self) -> &'static str {
        match self {
            Self::AuthMissing => {
                "Open Settings, choose your provider's tab and sign in or add an API key"
            }
            Self::AuthInvalid => {
                "Replace the API key or sign in again in your provider's tab in Settings"
            }
            Self::PermissionDenied => "Check that the account has access, or pick another model",
            Self::RateLimited => {
                "Wait a little and send again, or add a fallback model in Settings"
            }
            Self::Overloaded => "Send again in a moment, or add a fallback model in Settings",
            Self::QuotaExceeded => "Wait for the limit to reset, add credit, or pick another model",
            Self::InvalidRequest => "Read the detail on this line; it names what was wrong",
            Self::ContextExceeded => "Run /compact or start a new conversation",
            Self::ContentRefused => "Rephrase the request, or try another model",
            Self::ModelUnavailable => "Pick another model from the model list",
            Self::NetworkUnreachable => {
                "Check the internet connection, proxy and firewall, then send again"
            }
            Self::Timeout => "Send again; if it repeats, try a smaller request or another model",
            Self::TruncatedStream => "Send again; if it repeats, the connection may be unstable",
            Self::ProviderProtocol | Self::Internal => {
                "Send again; if it repeats, report it with this log line"
            }
            Self::ToolInvalidInput => {
                "Nothing to do; the model usually retries with better arguments"
            }
            Self::ToolFailed => "Read the detail on this line; it holds the tool's own error",
            Self::ToolTimeout => "Run the command in smaller steps or raise its timeout",
            Self::PolicyDenied => "Review tool rules and hooks, or work inside the project folder",
            Self::SandboxFailure => "Restart Barry; if it repeats, report it with this log line",
            Self::McpUnavailable => {
                "Check the server command and its environment in Settings > Extensions"
            }
            Self::McpProtocol => "Update the MCP server, or remove it in Settings > Extensions",
            Self::StoreCorrupt => "Close Barry, then restore sessions.db.bak over sessions.db",
            Self::StoreBusy => "Close the other Barry window and start again",
            Self::MigrationFailed => "Keep a copy of %APPDATA%\\BarryHarness and report it",
            Self::KeyringUnavailable => "Unlock Windows Credential Manager, or use an API key",
            Self::ConfigInvalid => "Open Settings and correct the value named on this line",
            Self::Cancelled => "Nothing to do",
        }
    }

    pub fn user_action(self) -> Option<UserAction> {
        match self {
            Self::AuthMissing => Some(UserAction::AddApiKey),
            Self::AuthInvalid => Some(UserAction::ReplaceApiKey),
            Self::ContextExceeded => Some(UserAction::ReduceContext),
            Self::ModelUnavailable => Some(UserAction::ChangeModel),
            Self::RateLimited | Self::Overloaded | Self::Timeout | Self::NetworkUnreachable => {
                Some(UserAction::Retry)
            }
            Self::ConfigInvalid | Self::KeyringUnavailable => Some(UserAction::OpenSettings),
            Self::PolicyDenied => Some(UserAction::ReviewPolicy),
            _ => None,
        }
    }
}

impl UserAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AddApiKey => "add_api_key",
            Self::ReplaceApiKey => "replace_api_key",
            Self::ReduceContext => "reduce_context",
            Self::ChangeModel => "change_model",
            Self::Retry => "retry",
            Self::OpenSettings => "open_settings",
            Self::ReviewPolicy => "review_policy",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ErrorCode;

    const ALL: [ErrorCode; 28] = [
        ErrorCode::AuthMissing,
        ErrorCode::AuthInvalid,
        ErrorCode::PermissionDenied,
        ErrorCode::RateLimited,
        ErrorCode::Overloaded,
        ErrorCode::QuotaExceeded,
        ErrorCode::InvalidRequest,
        ErrorCode::ContextExceeded,
        ErrorCode::ContentRefused,
        ErrorCode::ModelUnavailable,
        ErrorCode::NetworkUnreachable,
        ErrorCode::Timeout,
        ErrorCode::TruncatedStream,
        ErrorCode::ProviderProtocol,
        ErrorCode::ToolInvalidInput,
        ErrorCode::ToolFailed,
        ErrorCode::ToolTimeout,
        ErrorCode::PolicyDenied,
        ErrorCode::SandboxFailure,
        ErrorCode::McpUnavailable,
        ErrorCode::McpProtocol,
        ErrorCode::StoreCorrupt,
        ErrorCode::StoreBusy,
        ErrorCode::MigrationFailed,
        ErrorCode::KeyringUnavailable,
        ErrorCode::ConfigInvalid,
        ErrorCode::Cancelled,
        ErrorCode::Internal,
    ];

    #[test]
    fn every_error_code_has_a_plain_explanation_and_a_fix() {
        for code in ALL {
            assert!(code.explanation().len() > 10, "{}", code.as_str());
            assert!(code.fix().len() > 5, "{}", code.as_str());
            assert!(!code.explanation().ends_with('.'), "{}", code.as_str());
        }
        let mut names: Vec<&str> = ALL.iter().map(|code| code.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), ALL.len());
    }
}
