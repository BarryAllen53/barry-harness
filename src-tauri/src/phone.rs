use std::time::Duration;

use bh_config::PhoneSettings;
use bh_types::ipc::ErrorEnvelope;
use serde_json::json;

use crate::errors;

const TIMEOUT: Duration = Duration::from_secs(10);

fn body(topic: &str, title: &str, text: &str) -> String {
    let text = if text.trim().is_empty() { title } else { text };
    json!({ "topic": topic, "title": title, "message": text }).to_string()
}

async fn send(server: &str, topic: &str, title: &str, text: &str) -> Result<(), String> {
    if topic.is_empty() {
        return Err("Create a topic first.".to_owned());
    }
    let text = bh_provider::redact_secrets(text);
    let response = reqwest::Client::builder()
        .timeout(TIMEOUT)
        .build()
        .map_err(|error| error.to_string())?
        .post(server)
        .header("content-type", "application/json")
        .body(body(topic, title, &text))
        .send()
        .await
        .map_err(|_| "The notification server could not be reached.".to_owned())?;
    if response.status().is_success() {
        Ok(())
    } else {
        Err(format!(
            "The notification server answered {}.",
            response.status()
        ))
    }
}

pub fn push(settings: &PhoneSettings, title: String, text: String) {
    if !settings.enabled || settings.topic.is_empty() {
        return;
    }
    let settings = settings.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(error) = send(&settings.server, &settings.topic, &title, &text).await {
            tracing::warn!(%error, "the phone notification was not sent");
        }
    });
}

#[tauri::command]
pub fn phone_topic() -> String {
    format!("barry-{:032x}", rand::random::<u128>())
}

#[tauri::command]
pub async fn phone_notify(
    state: tauri::State<'_, crate::commands::AppState>,
    title: String,
    body: String,
) -> Result<(), ErrorEnvelope> {
    push(&state.settings().phone, title, body);
    Ok(())
}

#[tauri::command]
pub async fn phone_test(server: String, topic: String) -> Result<(), ErrorEnvelope> {
    let cleaned = bh_config::Settings {
        phone: PhoneSettings {
            enabled: true,
            server,
            topic,
        },
        ..bh_config::Settings::default()
    }
    .sanitized()
    .phone;
    send(
        &cleaned.server,
        &cleaned.topic,
        "Barry",
        "Notifications from Barry reach this phone.",
    )
    .await
    .map_err(|error| errors::invalid_request(&error, "phone"))
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn a_message_is_posted_with_its_title_and_without_secrets() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let served = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut seen = Vec::new();
            let mut buffer = [0_u8; 4096];
            while !seen.ends_with(b"}") {
                let read = socket.read(&mut buffer).await.unwrap();
                assert!(read > 0);
                seen.extend_from_slice(&buffer[..read]);
            }
            socket
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n")
                .await
                .unwrap();
            String::from_utf8(seen).unwrap()
        });
        let secret = format!("ghp_{}", "abcdefghijklmnopqrstuvwxyz1234567890");
        super::send(&address, "mine", "Hazır", &format!("Bitti {secret}"))
            .await
            .unwrap();
        let request = served.await.unwrap();
        assert!(request.contains("\"topic\":\"mine\""), "{request}");
        assert!(request.contains("Hazır") && request.contains("Bitti"));
        assert!(!request.contains(&secret));
        assert!(super::send(&address, "", "a", "b").await.is_err());
    }

    #[test]
    fn topics_are_long_and_random() {
        let topic = super::phone_topic();
        assert_eq!(topic.len(), 38);
        assert_ne!(topic, super::phone_topic());
    }
}
