#[cfg(not(test))]
use std::sync::{OnceLock, PoisonError, RwLock};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EgressPolicy {
    pub block_private: bool,
    pub allow_hosts: Vec<String>,
}

impl Default for EgressPolicy {
    fn default() -> Self {
        Self {
            block_private: true,
            allow_hosts: Vec::new(),
        }
    }
}

#[cfg(not(test))]
static POLICY: OnceLock<RwLock<EgressPolicy>> = OnceLock::new();

#[cfg(test)]
thread_local! {
    static TEST_POLICY: std::cell::RefCell<EgressPolicy> =
        std::cell::RefCell::new(EgressPolicy::default());
}

fn current() -> EgressPolicy {
    #[cfg(test)]
    {
        TEST_POLICY.with(|policy| policy.borrow().clone())
    }
    #[cfg(not(test))]
    {
        POLICY
            .get_or_init(|| RwLock::new(EgressPolicy::default()))
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

pub fn configure(block_private: bool, allow_hosts: &[String]) {
    let allow_hosts = allow_hosts
        .iter()
        .map(|host| host.trim().to_ascii_lowercase())
        .filter(|host| !host.is_empty())
        .collect();
    let next = EgressPolicy {
        block_private,
        allow_hosts,
    };
    #[cfg(test)]
    {
        TEST_POLICY.with(|policy| *policy.borrow_mut() = next);
    }
    #[cfg(not(test))]
    {
        *POLICY
            .get_or_init(|| RwLock::new(EgressPolicy::default()))
            .write()
            .unwrap_or_else(PoisonError::into_inner) = next;
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    Allowed { private_ok: bool },
    Denied(String),
}

pub(crate) fn check(host: &str) -> Verdict {
    let host = host
        .trim()
        .trim_matches(['[', ']'])
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let policy = current();
    if policy.allow_hosts.is_empty() {
        return Verdict::Allowed {
            private_ok: !policy.block_private,
        };
    }
    if policy
        .allow_hosts
        .iter()
        .any(|pattern| host_matches(&host, pattern))
    {
        return Verdict::Allowed { private_ok: true };
    }
    Verdict::Denied(format!(
        "{host} is not on the outbound allow list, so it is not fetched"
    ))
}

pub(crate) fn host_matches(host: &str, pattern: &str) -> bool {
    let pattern = pattern.trim().trim_end_matches('.').to_ascii_lowercase();
    let host = strip_port(host.trim().trim_end_matches('.'));
    let pattern = strip_port(&pattern);
    if pattern == "*" {
        return true;
    }
    let suffix = pattern
        .strip_prefix("*.")
        .or_else(|| pattern.strip_prefix('.'));
    if let Some(suffix) = suffix {
        return host == suffix || host.ends_with(&format!(".{suffix}"));
    }
    host == pattern
}

pub(crate) fn strip_port(value: &str) -> &str {
    match value.rsplit_once(':') {
        Some((name, port))
            if !name.is_empty()
                && !name.contains(':')
                && !port.is_empty()
                && port.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            name
        }
        _ => value,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::{Verdict, check, configure, host_matches};

    static SERIAL: Mutex<()> = Mutex::new(());

    fn reset() {
        configure(true, &[]);
    }

    #[test]
    fn wildcards_match_only_whole_name_parts() {
        assert!(host_matches("api.example.org", "*.example.org"));
        assert!(host_matches("example.org", "*.example.org"));
        assert!(!host_matches("badexample.org", "*.example.org"));
        assert!(host_matches("api.example.org", ".example.org"));
        assert!(host_matches("anything.example.org", "*"));
        assert!(host_matches("api.example.org:8443", "api.example.org"));
        assert!(host_matches("api.example.org", "api.example.org:8443"));
        assert!(!host_matches("other.example.org", "api.example.org"));
        assert!(host_matches("internal.corp", "*.corp"));
    }

    #[test]
    fn an_empty_list_keeps_public_hosts_allowed() {
        let _serial = SERIAL.lock().unwrap();
        reset();
        assert_eq!(check("example.org"), Verdict::Allowed { private_ok: false });
        configure(false, &[]);
        assert_eq!(check("example.org"), Verdict::Allowed { private_ok: true });
        reset();
    }

    #[test]
    fn a_listed_host_is_allowed_and_the_rest_are_denied() {
        let _serial = SERIAL.lock().unwrap();
        configure(
            true,
            &["*.corp".to_owned(), " docs.example.org ".to_owned()],
        );
        assert_eq!(check("build.corp"), Verdict::Allowed { private_ok: true });
        assert_eq!(
            check("DOCS.example.org."),
            Verdict::Allowed { private_ok: true }
        );
        assert!(matches!(check("example.org"), Verdict::Denied(_)));
        let message = match check("example.org") {
            Verdict::Denied(message) => message,
            Verdict::Allowed { .. } => String::new(),
        };
        assert!(message.contains("example.org"));
        reset();
        assert_eq!(check("example.org"), Verdict::Allowed { private_ok: false });
    }
}
