use std::{fs, io, path::Path};

use rand::RngExt;
use sha2::{Digest, Sha256};

use crate::{Credential, ProviderId};

const SALT_LEN: usize = 32;
const HEX: &[u8; 16] = b"0123456789abcdef";

pub struct FingerprintSalt([u8; SALT_LEN]);

impl FingerprintSalt {
    pub fn load_or_create(path: &Path) -> Self {
        match fs::read(path) {
            Ok(bytes) => {
                if let Ok(salt) = <[u8; SALT_LEN]>::try_from(bytes.as_slice()) {
                    return Self(salt);
                }
                tracing::warn!("the catalog salt is damaged, a new one is made");
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                tracing::warn!(%error, "the catalog salt could not be read, a new one is made");
            }
        }
        let mut salt = [0_u8; SALT_LEN];
        rand::rng().fill(salt.as_mut_slice());
        if let Err(error) = write(path, &salt) {
            tracing::warn!(%error, "the catalog salt could not be saved, it lasts for this session");
        }
        Self(salt)
    }
}

fn write(path: &Path, salt: &[u8; SALT_LEN]) -> io::Result<()> {
    if let Some(directory) = path.parent() {
        fs::create_dir_all(directory)?;
    }
    fs::write(path, salt)
}

pub fn account_fingerprint(
    salt: &FingerprintSalt,
    provider: ProviderId,
    credential: &Credential,
) -> Option<String> {
    let mut hasher = Sha256::new();
    hasher.update(salt.0);
    hasher.update(b"barry-catalog-account\0");
    hasher.update(provider.account_name().as_bytes());
    match credential {
        Credential::OAuth(tokens) => {
            let account = tokens
                .account_id
                .as_deref()
                .or(tokens.account_label.as_deref())
                .filter(|account| !account.is_empty())?;
            hasher.update(b"\0oauth\0");
            hasher.update(account.as_bytes());
        }
        Credential::ApiKey(key) => {
            hasher.update(b"\0api_key\0");
            hasher.update(key.as_bytes());
        }
    }
    Some(short_hex(hasher))
}

pub fn compatible_fingerprint(
    salt: &FingerprintSalt,
    provider: &str,
    base_url: &str,
    key: Option<&str>,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(salt.0);
    hasher.update(b"barry-catalog-compatible\0");
    hasher.update(provider.as_bytes());
    hasher.update(b"\0");
    hasher.update(base_url.as_bytes());
    match key {
        Some(key) => {
            hasher.update(b"\0api_key\0");
            hasher.update(key.as_bytes());
        }
        None => hasher.update(b"\0keyless"),
    }
    short_hex(hasher)
}

fn short_hex(hasher: Sha256) -> String {
    hasher
        .finalize()
        .iter()
        .take(12)
        .fold(String::with_capacity(24), |mut hex, byte| {
            hex.push(char::from(HEX[usize::from(byte >> 4)]));
            hex.push(char::from(HEX[usize::from(byte & 0x0f)]));
            hex
        })
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{FingerprintSalt, account_fingerprint, compatible_fingerprint};
    use crate::{Credential, ProviderId, Tokens};

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let directory =
                std::env::temp_dir().join(format!("barry-auth-salt-{}-{name}", std::process::id()));
            remove(&directory);
            Self(directory)
        }

        fn salt_path(&self) -> PathBuf {
            self.0.join("catalog-salt.bin")
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            remove(&self.0);
        }
    }

    fn remove(directory: &Path) {
        match std::fs::remove_dir_all(directory) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                panic!("the scratch directory could not be removed: {error}")
            }
            _ => {}
        }
    }

    fn signed_in(account_id: Option<&str>, account_label: Option<&str>) -> Credential {
        Credential::OAuth(Tokens {
            access: "access".to_owned(),
            refresh: None,
            expires_at: 0,
            account_label: account_label.map(str::to_owned),
            account_id: account_id.map(str::to_owned),
        })
    }

    #[test]
    fn a_fingerprint_follows_the_account_and_never_shows_it() {
        let scratch = Scratch::new("follows");
        let salt = FingerprintSalt::load_or_create(&scratch.salt_path());
        let print = |provider, credential: &Credential| {
            account_fingerprint(&salt, provider, credential).expect("an account is named")
        };
        let first = print(ProviderId::Anthropic, &signed_in(Some("acct-1"), None));
        let other = print(ProviderId::Anthropic, &signed_in(Some("acct-2"), None));
        let elsewhere = print(ProviderId::Gemini, &signed_in(Some("acct-1"), None));
        assert_eq!(
            first,
            print(
                ProviderId::Anthropic,
                &signed_in(Some("acct-1"), Some("person"))
            )
        );
        assert_ne!(first, other);
        assert_ne!(first, elsewhere);
        assert_eq!(first.len(), 24);
        assert!(!first.contains("acct"));
        let by_label = print(ProviderId::Gemini, &signed_in(None, Some("a@example.com")));
        assert_ne!(
            by_label,
            print(ProviderId::Gemini, &signed_in(None, Some("b@example.com")))
        );
        let key = print(
            ProviderId::Anthropic,
            &Credential::ApiKey("sk-ant-1".to_owned()),
        );
        assert!(!key.contains("sk-ant"));
        assert_ne!(
            key,
            print(
                ProviderId::Anthropic,
                &Credential::ApiKey("sk-ant-2".to_owned())
            )
        );
    }

    #[test]
    fn a_compatible_fingerprint_follows_the_provider_host_and_key_and_never_shows_them() {
        let scratch = Scratch::new("compatible");
        let salt = FingerprintSalt::load_or_create(&scratch.salt_path());
        let base = "https://api.example.com/v1";
        let first = compatible_fingerprint(&salt, "groq", base, Some("gsk_first"));
        assert_eq!(
            first,
            compatible_fingerprint(&salt, "groq", base, Some("gsk_first"))
        );
        assert_eq!(first.len(), 24);
        assert!(!first.contains("gsk"));
        assert_ne!(
            first,
            compatible_fingerprint(&salt, "groq", base, Some("gsk_second"))
        );
        assert_ne!(
            first,
            compatible_fingerprint(&salt, "mistral", base, Some("gsk_first"))
        );
        assert_ne!(
            first,
            compatible_fingerprint(
                &salt,
                "groq",
                "https://other.example.com/v1",
                Some("gsk_first")
            )
        );
        assert_ne!(first, compatible_fingerprint(&salt, "groq", base, None));
    }

    #[test]
    fn a_sign_in_without_an_account_has_no_fingerprint() {
        let scratch = Scratch::new("anonymous");
        let salt = FingerprintSalt::load_or_create(&scratch.salt_path());
        assert_eq!(
            account_fingerprint(&salt, ProviderId::Anthropic, &signed_in(None, None)),
            None
        );
        assert_eq!(
            account_fingerprint(&salt, ProviderId::Anthropic, &signed_in(Some(""), None)),
            None
        );
    }

    #[test]
    fn the_salt_is_kept_per_installation_and_replaced_when_damaged() {
        let scratch = Scratch::new("kept");
        let path = scratch.salt_path();
        let credential = signed_in(Some("acct-1"), None);
        let first = FingerprintSalt::load_or_create(&path);
        let again = FingerprintSalt::load_or_create(&path);
        let print = |salt: &FingerprintSalt| {
            account_fingerprint(salt, ProviderId::Anthropic, &credential).unwrap()
        };
        assert_eq!(std::fs::read(&path).unwrap().len(), 32);
        assert_eq!(print(&first), print(&again));
        let elsewhere = Scratch::new("elsewhere");
        let other_installation = FingerprintSalt::load_or_create(&elsewhere.salt_path());
        assert_ne!(print(&first), print(&other_installation));
        std::fs::write(&path, b"short").unwrap();
        let replaced = FingerprintSalt::load_or_create(&path);
        assert_ne!(print(&first), print(&replaced));
        assert_eq!(std::fs::read(&path).unwrap().len(), 32);
        assert_eq!(
            print(&replaced),
            print(&FingerprintSalt::load_or_create(&path))
        );
    }
}
