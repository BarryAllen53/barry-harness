use bh_types::ipc::QuestionPrompt;
use serde_json::Value;

const SECRETS: &[&str] = &[
    "password",
    "passwords",
    "passwd",
    "pwd",
    "passphrase",
    "passcode",
    "secret",
    "secrets",
    "token",
    "apikey",
    "api key",
    "api keys",
    "api tokens",
    "access key",
    "access keys",
    "access tokens",
    "private key",
    "secret key",
    "license key",
    "encryption key",
    "credentials",
    "card number",
    "credit card",
    "debit card",
    "security code",
    "cvv",
    "cvc",
    "iban",
    "ssn",
    "social security",
    "pin code",
    "pin number",
    "your pin",
    "otp",
    "one time code",
    "verification code",
    "authentication code",
    "recovery code",
    "recovery codes",
    "recovery phrase",
    "seed phrase",
    "connection string",
    "parola",
    "api anahtarı",
    "api anahtarını",
    "api anahtarınız",
    "api anahtarınızı",
    "gizli anahtar",
    "gizli anahtarı",
    "kart numarası",
    "kart numaranız",
    "kart numaranızı",
    "doğrulama kodu",
    "doğrulama kodunu",
];
const REQUESTS: &[&str] = &[
    "enter",
    "type",
    "paste",
    "provide",
    "supply",
    "send me",
    "give me",
    "tell me",
    "share",
    "what is your",
    "what s your",
    "what are your",
    "gir",
    "girin",
    "giriniz",
    "girer",
    "yaz",
    "yazın",
    "yazınız",
    "yazar",
    "yapıştır",
    "yapıştırın",
    "yapıştırır",
    "paylaş",
    "paylaşın",
    "paylaşır",
    "söyle",
    "söyler",
    "nedir",
];
const ABOUT: &[&str] = &[
    "how", "should", "which", "where", "when", "why", "do", "does", "did", "is", "are", "hangi",
    "nasıl", "nerede",
];
const ELSEWHERE: &[&str] = &[
    "settings",
    "environment variable",
    "env",
    "yourself",
    "credential manager",
    "ayarlar",
    "ayarlardan",
    "kendin",
    "kendiniz",
];
const TOPICS: &[&str] = &[
    "length", "policy", "hash", "hashing", "field", "rules", "reset", "manager", "limit", "count",
    "budget", "strategy", "format", "type", "provider", "storage", "rotation", "expiry",
    "lifetime", "name",
];

fn words(text: &str) -> String {
    let characters: Vec<char> = text.chars().collect();
    let mut out = String::from(" ");
    for (index, character) in characters.iter().enumerate() {
        if !character.is_alphanumeric() {
            if !out.ends_with(' ') {
                out.push(' ');
            }
            continue;
        }
        let before = index.checked_sub(1).map(|at| characters[at]);
        let after = characters.get(index + 1);
        let starts = character.is_uppercase()
            && before.is_some_and(|before| {
                before.is_lowercase()
                    || (before.is_uppercase() && after.is_some_and(|after| after.is_lowercase()))
            });
        if starts {
            out.push(' ');
        }
        out.extend(character.to_lowercase());
    }
    out.push(' ');
    out
}

fn has(words: &str, phrases: &[&str]) -> bool {
    phrases
        .iter()
        .any(|phrase| words.contains(&format!(" {phrase} ")))
}

fn turkish_password(words: &str) -> bool {
    words.split(' ').any(|word| {
        (word.starts_with("şifre") && !word.starts_with("şifrele")) || word.starts_with("parola")
    })
}

fn names_secret(text: &str) -> bool {
    let words = words(text);
    has(&words, SECRETS) || turkish_password(&words)
}

fn requests_secret(text: &str) -> bool {
    text.split(['.', '?', '!', '\n'])
        .map(words)
        .any(|sentence| {
            let first = sentence.split_whitespace().next().unwrap_or_default();
            if ABOUT.contains(&first) || !has(&sentence, REQUESTS) || has(&sentence, ELSEWHERE) {
                return false;
            }
            let value = SECRETS.iter().any(|secret| {
                let wanted = format!(" {secret} ");
                sentence.match_indices(&wanted).any(|(at, _)| {
                    let next = sentence[at + wanted.len()..].split_whitespace().next();
                    !next.is_some_and(|next| TOPICS.contains(&next))
                })
            });
            value || turkish_password(&sentence)
        })
}

pub(super) fn question_wants_secret(question: &QuestionPrompt) -> bool {
    requests_secret(&question.question)
        || question
            .options
            .iter()
            .any(|option| requests_secret(&option.label) || requests_secret(&option.description))
}

pub(super) fn field_wants_secret(name: &str, title: &str, schema: &Value) -> bool {
    schema["format"] == "password"
        || schema["writeOnly"] == true
        || name.eq_ignore_ascii_case("pin")
        || [name, title].into_iter().any(names_secret)
        || schema["description"].as_str().is_some_and(names_secret)
}

pub(super) fn message_wants_secret(message: &str) -> bool {
    requests_secret(message)
}

#[cfg(test)]
mod tests {
    use bh_types::ipc::{QuestionOption, QuestionPrompt};
    use serde_json::json;

    use super::{field_wants_secret, question_wants_secret};

    fn asks(text: &str, option: &str) -> bool {
        question_wants_secret(&QuestionPrompt {
            question: text.to_owned(),
            header: "Question".to_owned(),
            options: vec![QuestionOption {
                label: "Go on".to_owned(),
                description: option.to_owned(),
            }],
            multiple: None,
        })
    }

    #[test]
    fn a_question_may_discuss_secrets_but_not_ask_for_one() {
        for text in [
            "Please paste your GitHub token here.",
            "What is your password?",
            "What's your OpenAI API key?",
            "The login failed. Enter the one-time code",
            "Could you give me your credit card details?",
            "API anahtarını yapıştırır mısın?",
            "Veritabanı şifreni yaz",
        ] {
            assert!(asks(text, "Continue"), "{text}");
        }
        assert!(asks("How do we go on?", "Type your password below"));
        for text in [
            "Should passwords be hashed with bcrypt or argon2?",
            "Which token should the parser accept?",
            "How should users enter their password?",
            "What is your preferred token limit?",
            "Enter the API key in Settings, then choose Done.",
            "Which card design do you like?",
            "Share the report with the team?",
            "Şifreler nasıl saklansın?",
        ] {
            assert!(!asks(text, "Continue"), "{text}");
        }
    }

    #[test]
    fn form_fields_that_hold_secrets_are_recognized() {
        for name in [
            "password",
            "githubToken",
            "OPENAI_API_KEY",
            "APIKey",
            "card-number",
            "pin",
            "clientSecret",
        ] {
            assert!(field_wants_secret(name, name, &json!({})), "{name}");
        }
        for name in [
            "user_name",
            "max_tokens",
            "keyboard",
            "pinned",
            "card_color",
        ] {
            assert!(!field_wants_secret(name, name, &json!({})), "{name}");
        }
        assert!(field_wants_secret(
            "value",
            "Value",
            &json!({"format": "password"})
        ));
        assert!(field_wants_secret(
            "value",
            "Value",
            &json!({"description": "Your access token"})
        ));
    }
}
