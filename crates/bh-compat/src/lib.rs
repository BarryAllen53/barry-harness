mod build;
pub mod models;
pub mod presets;
mod route;

use bh_auth::CompatCredential;
use bh_types::{AuthStyle, ProviderSpec};

pub use build::{build, build_for_model};
pub use models::{ListedModel, family_of, list_models, lists_no_models};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyState {
    NotNeeded,
    Usable(String),
    Missing,
    WrongOrigin,
}

pub fn canonical_origin(base_url: &str) -> Option<String> {
    let url = reqwest::Url::parse(base_url).ok()?;
    let origin = url.origin();
    origin.is_tuple().then(|| origin.ascii_serialization())
}

pub fn key_for(spec: &ProviderSpec, credential: Option<&CompatCredential>) -> KeyState {
    if spec.auth == AuthStyle::None {
        return KeyState::NotNeeded;
    }
    let Some(credential) = credential else {
        return KeyState::Missing;
    };
    let Some(expected) = canonical_origin(&spec.base_url) else {
        return KeyState::WrongOrigin;
    };
    if credential.origin.as_deref() == Some(expected.as_str()) {
        KeyState::Usable(credential.key.clone())
    } else {
        KeyState::WrongOrigin
    }
}

#[cfg(test)]
mod tests {
    use bh_auth::CompatCredential;
    use bh_types::{AuthStyle, Protocol, ProviderGroup, ProviderSpec};

    use super::{KeyState, canonical_origin, key_for};

    fn spec(base_url: &str) -> ProviderSpec {
        ProviderSpec {
            id: "example".to_owned(),
            name: "Example".to_owned(),
            group: ProviderGroup::Gateway,
            base_url: base_url.to_owned(),
            protocol: Protocol::OpenAiChat,
            auth: AuthStyle::Bearer,
            extra_headers: Vec::new(),
            models: bh_types::ModelSource::Static,
            static_models: Vec::new(),
            models_dev_key: None,
            reasoning: bh_types::ReasoningStyle::None,
            reasoning_delta_fields: Vec::new(),
            credential_key: "example".to_owned(),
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
    }

    fn credential(key: &str, origin: Option<&str>) -> CompatCredential {
        CompatCredential {
            key: key.to_owned(),
            origin: origin.map(str::to_owned),
        }
    }

    #[test]
    fn an_origin_is_scheme_host_and_port_only() {
        assert_eq!(
            canonical_origin("https://api.example.com/v1"),
            Some("https://api.example.com".to_owned())
        );
        assert_eq!(
            canonical_origin("https://API.Example.com:443/v1"),
            Some("https://api.example.com".to_owned())
        );
        assert_eq!(
            canonical_origin("http://127.0.0.1:11434/v1"),
            Some("http://127.0.0.1:11434".to_owned())
        );
        assert_eq!(canonical_origin("not a url"), None);
    }

    #[test]
    fn a_key_is_only_usable_for_the_host_it_was_saved_for() {
        let spec = spec("https://api.example.com/v1");
        assert_eq!(
            key_for(
                &spec,
                Some(&credential("sk-1", Some("https://api.example.com")))
            ),
            KeyState::Usable("sk-1".to_owned())
        );
        assert_eq!(
            key_for(
                &spec,
                Some(&credential("sk-1", Some("https://elsewhere.example")))
            ),
            KeyState::WrongOrigin
        );
        assert_eq!(
            key_for(&spec, Some(&credential("sk-1", None))),
            KeyState::WrongOrigin
        );
        assert_eq!(key_for(&spec, None), KeyState::Missing);
    }

    #[test]
    fn a_keyless_provider_needs_no_credential() {
        let mut spec = spec("http://127.0.0.1:11434/v1");
        spec.auth = AuthStyle::None;
        spec.group = ProviderGroup::Local;
        assert_eq!(key_for(&spec, None), KeyState::NotNeeded);
    }
}
