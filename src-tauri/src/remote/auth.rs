use std::{
    collections::HashMap,
    net::IpAddr,
    num::NonZeroU32,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use base64::{Engine as _, engine::general_purpose::STANDARD_NO_PAD};
use rand::RngExt as _;
use ring::{
    digest, pbkdf2,
    rand::{SecureRandom as _, SystemRandom},
};
use serde::{Deserialize, Serialize};

pub const SESSION_COOKIE: &str = "bh_remote";
const PBKDF2_ITERATIONS: u32 = 600_000;
const SALT_LEN: usize = 16;
const HASH_LEN: usize = 32;
const SESSION_DEFAULT: Duration = Duration::from_hours(12);
const SESSION_REMEMBER: Duration = Duration::from_hours(24 * 30);
const PAIR_TTL: Duration = Duration::from_mins(5);
const LOGIN_WINDOW: Duration = Duration::from_mins(5);
const LOGIN_MAX_FAILURES: u32 = 5;
const PAIR_WINDOW: Duration = Duration::from_mins(1);
const PAIR_MAX_FAILURES: u32 = 10;

pub struct Auth {
    username: String,
    password_hash: String,
    sessions: Mutex<Sessions>,
    file: Option<PathBuf>,
    pairing: Mutex<HashMap<String, Instant>>,
    attempts: Mutex<HashMap<String, Attempts>>,
}

type Sessions = HashMap<String, u64>;

#[derive(Default, Deserialize, Serialize)]
struct Saved {
    owner: String,
    sessions: Sessions,
}

struct Attempts {
    count: u32,
    started: Instant,
}

impl Auth {
    #[must_use]
    pub fn new(username: String, password_hash: String) -> Self {
        Self {
            username,
            password_hash,
            sessions: Mutex::default(),
            file: None,
            pairing: Mutex::default(),
            attempts: Mutex::default(),
        }
    }

    #[must_use]
    pub fn with_file(mut self, file: PathBuf) -> Self {
        let mut saved = std::fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Saved>(&bytes).ok())
            .filter(|saved| self.password_set() && saved.owner == self.owner())
            .unwrap_or_default();
        let latest = unix_now() + SESSION_REMEMBER.as_secs();
        saved.sessions.retain(|_, expires| *expires <= latest);
        purge_expired(&mut saved.sessions);
        self.sessions = Mutex::new(saved.sessions);
        self.file = Some(file);
        self
    }

    fn owner(&self) -> String {
        hash_token(&format!("{}\n{}", self.username, self.password_hash))
    }

    fn sessions(&self) -> MutexGuard<'_, Sessions> {
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        purge_expired(&mut sessions);
        sessions
    }

    fn save(&self, sessions: &Sessions) -> std::io::Result<()> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        let saved = Saved {
            owner: self.owner(),
            sessions: sessions.clone(),
        };
        write(file, &saved)
            .inspect_err(|error| tracing::warn!(%error, "Remote sessions could not be saved"))
    }

    #[must_use]
    pub fn username(&self) -> &str {
        &self.username
    }

    #[must_use]
    pub fn password_set(&self) -> bool {
        !self.password_hash.is_empty()
    }

    #[must_use]
    pub fn password_hash(&self) -> &str {
        &self.password_hash
    }

    #[must_use]
    pub fn session_duration(remember: bool) -> Duration {
        if remember {
            SESSION_REMEMBER
        } else {
            SESSION_DEFAULT
        }
    }

    pub fn verify(&self, username: &str, password: &str) -> bool {
        let user_ok = constant_time_eq(self.username.as_bytes(), username.as_bytes());
        let password_ok = verify_password(&self.password_hash, password);
        user_ok && password_ok
    }

    #[must_use]
    pub fn create_session(&self, remember: bool) -> Option<(String, Duration)> {
        let token = random_token()?;
        let duration = Self::session_duration(remember);
        let expires = unix_now() + duration.as_secs();
        let mut current = self.sessions();
        let mut sessions = current.clone();
        if sessions.len() >= 64
            && let Some(oldest) = sessions
                .iter()
                .min_by_key(|(_, expires)| **expires)
                .map(|(key, _)| key.clone())
        {
            sessions.remove(&oldest);
        }
        sessions.insert(hash_token(&token), expires);
        self.save(&sessions).ok()?;
        *current = sessions;
        Some((token, duration))
    }

    #[must_use]
    pub fn session_valid(&self, token: &str) -> bool {
        if token.is_empty() {
            return false;
        }
        let key = hash_token(token);
        self.sessions().contains_key(&key)
    }

    #[must_use]
    pub fn session_count(&self) -> usize {
        self.sessions().len()
    }

    pub fn revoke_session(&self, token: &str) -> std::io::Result<()> {
        let mut sessions = self.sessions();
        sessions.remove(&hash_token(token));
        self.save(&sessions)
    }

    pub fn revoke_sessions(&self) -> std::io::Result<()> {
        self.clear_pairing();
        let mut sessions = self.sessions();
        sessions.clear();
        self.save(&sessions)
    }

    pub fn pairing_id(&self) -> Option<String> {
        let mut pairing = self.pairing.lock().unwrap_or_else(PoisonError::into_inner);
        pairing.retain(|_, expires| *expires > Instant::now());
        pairing.keys().next().cloned()
    }

    pub fn clear_pairing(&self) {
        self.pairing
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    #[must_use]
    pub fn create_pairing(&self) -> Option<String> {
        let token = random_token()?;
        let expires = Instant::now() + PAIR_TTL;
        let mut pairing = self.pairing.lock().unwrap_or_else(PoisonError::into_inner);
        pairing.clear();
        pairing.insert(hash_token(&token), expires);
        Some(token)
    }

    #[must_use]
    pub fn consume_pairing(&self, token: &str) -> bool {
        if token.is_empty() {
            return false;
        }
        let key = hash_token(token);
        let mut pairing = self.pairing.lock().unwrap_or_else(PoisonError::into_inner);
        pairing
            .remove(&key)
            .is_some_and(|expires| expires > Instant::now())
    }

    #[must_use]
    pub fn pairing_ttl_secs() -> u64 {
        PAIR_TTL.as_secs()
    }

    pub fn begin_login(&self, ip: IpAddr) -> Result<(), u64> {
        self.begin_attempt(&format!("login:{ip}"), LOGIN_MAX_FAILURES, LOGIN_WINDOW)
    }

    pub fn begin_pair(&self, ip: IpAddr) -> Result<(), u64> {
        self.begin_attempt(&format!("pair:{ip}"), PAIR_MAX_FAILURES, PAIR_WINDOW)
    }

    pub fn clear_login(&self, ip: IpAddr) {
        self.clear_attempts(&format!("login:{ip}"));
    }

    pub fn clear_pair(&self, ip: IpAddr) {
        self.clear_attempts(&format!("pair:{ip}"));
    }

    fn clear_attempts(&self, key: &str) {
        self.attempts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(key);
    }

    fn begin_attempt(&self, key: &str, max: u32, window: Duration) -> Result<(), u64> {
        let now = Instant::now();
        let mut attempts = self.attempts.lock().unwrap_or_else(PoisonError::into_inner);
        if attempts.len() > 1024 {
            attempts.retain(|_, entry| now.duration_since(entry.started) < LOGIN_WINDOW);
        }
        let entry = attempts.entry(key.to_owned()).or_insert(Attempts {
            count: 0,
            started: now,
        });
        if now.duration_since(entry.started) >= window {
            entry.count = 0;
            entry.started = now;
        }
        if entry.count >= max {
            let remaining = window.saturating_sub(now.duration_since(entry.started));
            return Err(remaining.as_secs().max(1));
        }
        entry.count += 1;
        Ok(())
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

fn purge_expired(sessions: &mut Sessions) {
    let now = unix_now();
    sessions.retain(|_, expires| *expires > now);
}

fn write(file: &Path, saved: &Saved) -> std::io::Result<()> {
    let folder = file
        .parent()
        .ok_or_else(|| std::io::Error::other("the file has no folder"))?;
    std::fs::create_dir_all(folder)?;
    let mut staged = tempfile::NamedTempFile::new_in(folder)?;
    serde_json::to_writer(&mut staged, saved)?;
    staged.persist(file)?;
    Ok(())
}

fn random_token() -> Option<String> {
    let mut bytes = [0_u8; 32];
    SystemRandom::new().fill(&mut bytes).ok()?;
    Some(STANDARD_NO_PAD.encode(bytes))
}

pub(super) fn hash_token(token: &str) -> String {
    let digest = digest::digest(&digest::SHA256, token.as_bytes());
    STANDARD_NO_PAD.encode(digest.as_ref())
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    let left = digest::digest(&digest::SHA256, left);
    let right = digest::digest(&digest::SHA256, right);
    let left = left.as_ref();
    let right = right.as_ref();
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .fold(0_u8, |acc, (a, b)| acc | (a ^ b))
            == 0
}

pub fn validate_username(username: &str) -> Result<String, String> {
    let trimmed = username.trim();
    if trimmed.is_empty() {
        return Err("Enter a user name.".to_owned());
    }
    if trimmed.len() > 64 {
        return Err("The user name must be 64 characters or fewer.".to_owned());
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Err(
            "The user name may only contain letters, numbers, dots, dashes and underscores."
                .to_owned(),
        );
    }
    Ok(trimmed.to_owned())
}

pub fn validate_password(password: &str, username: &str) -> Result<(), String> {
    if password.chars().count() < 12 {
        return Err("The password must be at least 12 characters long.".to_owned());
    }
    if password.len() > 256 {
        return Err("The password must be 256 characters or fewer.".to_owned());
    }
    if password.chars().any(char::is_control) {
        return Err("The password may not contain control characters.".to_owned());
    }
    let lower = password.chars().any(char::is_lowercase);
    let upper = password.chars().any(char::is_uppercase);
    let digit = password.chars().any(|c| c.is_ascii_digit());
    let symbol = password
        .chars()
        .any(|c| !c.is_ascii_alphanumeric() && !c.is_whitespace());
    let classes =
        usize::from(lower) + usize::from(upper) + usize::from(digit) + usize::from(symbol);
    if classes < 3 {
        return Err(
            "Use at least three kinds of characters: lowercase, uppercase, numbers and symbols."
                .to_owned(),
        );
    }
    if password.eq_ignore_ascii_case(username) {
        return Err("The password must not be the same as the user name.".to_owned());
    }
    Ok(())
}

pub fn hash_password(password: &str) -> Result<String, String> {
    let mut salt = [0_u8; SALT_LEN];
    SystemRandom::new()
        .fill(&mut salt)
        .map_err(|_| "A secure random source is unavailable.".to_owned())?;
    let mut output = [0_u8; HASH_LEN];
    let iterations = NonZeroU32::new(PBKDF2_ITERATIONS)
        .ok_or_else(|| "Invalid password settings.".to_owned())?;
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        iterations,
        &salt,
        password.as_bytes(),
        &mut output,
    );
    Ok(format!(
        "pbkdf2-sha256${PBKDF2_ITERATIONS}${}${}",
        STANDARD_NO_PAD.encode(salt),
        STANDARD_NO_PAD.encode(output)
    ))
}

pub fn verify_password(stored: &str, password: &str) -> bool {
    let mut parts = stored.split('$');
    let (Some("pbkdf2-sha256"), Some(iterations), Some(salt), Some(expected), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return false;
    };
    let Ok(iterations) = iterations.parse::<u32>() else {
        return false;
    };
    let Some(iterations) = NonZeroU32::new(iterations) else {
        return false;
    };
    let (Ok(salt), Ok(expected)) = (
        STANDARD_NO_PAD.decode(salt),
        STANDARD_NO_PAD.decode(expected),
    ) else {
        return false;
    };
    pbkdf2::verify(
        pbkdf2::PBKDF2_HMAC_SHA256,
        iterations,
        &salt,
        password.as_bytes(),
        &expected,
    )
    .is_ok()
}

#[must_use]
pub fn generate_password() -> String {
    const UPPER: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ";
    const LOWER: &[u8] = b"abcdefghijkmnopqrstuvwxyz";
    const DIGITS: &[u8] = b"23456789";
    const SYMBOLS: &[u8] = b"!@#$%^&*-_=+";
    let mut rng = rand::rng();
    let mut password: Vec<u8> = Vec::with_capacity(20);
    for group in [UPPER, LOWER, DIGITS, SYMBOLS] {
        password.push(group[rng.random_range(0..group.len())]);
    }
    let all: Vec<u8> = [UPPER, LOWER, DIGITS, SYMBOLS].concat();
    while password.len() < 20 {
        password.push(all[rng.random_range(0..all.len())]);
    }
    for index in (1..password.len()).rev() {
        let swap = rng.random_range(0..=index);
        password.swap(index, swap);
    }
    String::from_utf8(password).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_are_salted_and_verify_only_the_right_password() {
        let first = hash_password("Correct-Horse-42!").unwrap();
        let second = hash_password("Correct-Horse-42!").unwrap();
        assert_ne!(first, second);
        assert!(verify_password(&first, "Correct-Horse-42!"));
        assert!(!verify_password(&first, "wrong-password-42!"));
        assert!(first.starts_with("pbkdf2-sha256$600000$"));
    }

    #[test]
    fn password_policy_requires_length_and_mixed_classes() {
        assert!(validate_password("short1!A", "barry").is_err());
        assert!(validate_password("alllowercaseletters", "barry").is_err());
        assert!(validate_password("Long-Enough-42!", "barry").is_ok());
        let generated = generate_password();
        assert_eq!(generated.len(), 20);
        assert!(validate_password(&generated, "barry").is_ok());
    }

    #[test]
    fn sessions_and_pairing_tokens_are_not_kept_in_plain_text() {
        let auth = Auth::new(
            "barry".to_owned(),
            hash_password("Long-Enough-42!").unwrap(),
        );
        let (token, _) = auth.create_session(false).unwrap();
        assert!(auth.session_valid(&token));
        assert!(!auth.sessions.lock().unwrap().contains_key(&token));
        assert_eq!(auth.session_count(), 1);
        auth.revoke_sessions().unwrap();
        assert!(!auth.session_valid(&token));

        let previous = auth.create_pairing().unwrap();
        let pair = auth.create_pairing().unwrap();
        assert!(!auth.consume_pairing(&previous));
        assert!(auth.pairing_id().is_some());
        assert!(auth.consume_pairing(&pair));
        assert!(!auth.consume_pairing(&pair));
        assert!(auth.pairing_id().is_none());
    }

    #[test]
    fn sign_ins_survive_a_restart_until_they_are_revoked_or_the_password_changes() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("remote-sessions.json");
        let hash = hash_password("Long-Enough-42!").unwrap();
        let open = |name: &str, hash: &str| {
            Auth::new(name.to_owned(), hash.to_owned()).with_file(file.clone())
        };
        let (kept, _) = open("barry", &hash).create_session(true).unwrap();
        let auth = open("barry", &hash);
        assert!(auth.session_valid(&kept));
        assert!(!std::fs::read_to_string(&file).unwrap().contains(&kept));
        assert!(!open("other", &hash).session_valid(&kept));
        assert!(!open("barry", "changed").session_valid(&kept));
        let (left, _) = auth.create_session(false).unwrap();
        auth.revoke_session(&kept).unwrap();
        let auth = open("barry", &hash);
        assert!(!auth.session_valid(&kept));
        assert!(auth.session_valid(&left));
        auth.revoke_sessions().unwrap();
        assert_eq!(open("barry", &hash).session_count(), 0);
        std::fs::write(&file, "broken").unwrap();
        assert_eq!(open("barry", &hash).session_count(), 0);
    }

    #[test]
    fn session_storage_errors_are_reported_and_revoke_in_memory() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("sessions.json");
        let auth = Auth::new("barry".to_owned(), "stored".to_owned()).with_file(file.clone());
        let (token, _) = auth.create_session(false).unwrap();
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        assert!(auth.revoke_session(&token).is_err());
        assert!(!auth.session_valid(&token));
        assert!(auth.revoke_sessions().is_err());
        assert!(auth.create_session(true).is_none());
        assert_eq!(auth.session_count(), 0);
    }

    #[test]
    fn sign_in_attempts_are_counted_before_the_password_is_checked() {
        let auth = Auth::new(
            "barry".to_owned(),
            hash_password("Long-Enough-42!").unwrap(),
        );
        let ip = "127.0.0.1".parse().unwrap();
        for _ in 0..LOGIN_MAX_FAILURES {
            assert!(auth.begin_login(ip).is_ok());
        }
        assert!(auth.begin_login(ip).is_err());
        auth.clear_login(ip);
        assert!(auth.begin_login(ip).is_ok());
        assert!(auth.begin_login("10.0.0.2".parse().unwrap()).is_ok());
    }
}
