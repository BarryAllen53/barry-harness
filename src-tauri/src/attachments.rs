use std::{
    fs,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use bh_types::{
    ContentBlock, ErrorCode, ImageBlock, TextBlock,
    ipc::{Attachment, ErrorEnvelope},
};

const MAX_IMAGE_BYTES: u64 = 5 * 1024 * 1024;
const MAX_TEXT_BYTES: u64 = 200 * 1024;
const MAX_BINARY_BYTES: u64 = 12 * 1024 * 1024;
const MAX_ATTACHMENTS: usize = 10;
const ATTACHMENT_DIR: &str = ".barry/attachments";

pub fn resolve(
    attachments: Vec<Attachment>,
    vision: bool,
    project: Option<&Path>,
) -> Result<Vec<ContentBlock>, ErrorEnvelope> {
    if attachments.len() > MAX_ATTACHMENTS {
        return Err(invalid("A message can carry up to 10 attachments."));
    }
    let mut blocks = Vec::with_capacity(attachments.len());
    for attachment in attachments {
        blocks.push(match attachment {
            Attachment::Inline {
                name,
                media_type,
                data,
            } => inline(&name, &media_type, &data, vision, project)?,
            Attachment::Path { path } => from_path(Path::new(&path), vision)?,
        });
    }
    Ok(blocks)
}

fn inline(
    name: &str,
    media_type: &str,
    data: &str,
    vision: bool,
    project: Option<&Path>,
) -> Result<ContentBlock, ErrorEnvelope> {
    if media_type.starts_with("image/") {
        require_vision(vision)?;
        require_image_type(name, media_type)?;
        let bytes = STANDARD
            .decode(data)
            .map_err(|_| invalid(format!("{name} could not be read as an image.")))?;
        if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_IMAGE_BYTES {
            return Err(invalid(format!("{name} is larger than 5 MB.")));
        }
        let (media_type, data) = bh_tools::image_fit::normalize(&bytes)
            .map_err(|reason| invalid(format!("{name} cannot be shown: {reason}.")))?;
        return Ok(ContentBlock::Image(ImageBlock { media_type, data }));
    }
    if is_textual(media_type) {
        if u64::try_from(data.len()).unwrap_or(u64::MAX) > MAX_TEXT_BYTES {
            return Err(invalid(format!("{name} is larger than 200 KB.")));
        }
        return Ok(text_block(name, None, data));
    }
    let bytes = STANDARD
        .decode(data)
        .map_err(|_| invalid(format!("{name} could not be read.")))?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_BINARY_BYTES {
        return Err(invalid(format!("{name} is larger than 12 MB.")));
    }
    let Some(root) = project else {
        return Err(invalid(format!(
            "{name} is a binary file and needs an open project folder so it can be saved and opened."
        )));
    };
    let saved = save_binary(root, name, &bytes)?;
    Ok(binary_block(name, media_type, &saved, bytes.len()))
}

fn from_path(path: &Path, vision: bool) -> Result<ContentBlock, ErrorEnvelope> {
    let name = path.file_name().map_or_else(
        || "attachment".to_owned(),
        |name| name.to_string_lossy().into_owned(),
    );
    let metadata = fs::metadata(path).map_err(|_| invalid(format!("{name} cannot be read.")))?;
    if !metadata.is_file() {
        return Err(invalid(format!("{name} is not a file.")));
    }
    if metadata.len() > MAX_IMAGE_BYTES && looks_like_image(path) {
        require_vision(vision)?;
        return Err(invalid(format!("{name} is larger than 5 MB.")));
    }
    let bytes = fs::read(path).map_err(|_| invalid(format!("{name} cannot be read.")))?;
    if bh_tools::image_fit::sniff(&bytes).is_some() {
        require_vision(vision)?;
        let (media_type, data) = bh_tools::image_fit::normalize(&bytes)
            .map_err(|reason| invalid(format!("{name} cannot be shown: {reason}.")))?;
        return Ok(ContentBlock::Image(ImageBlock { media_type, data }));
    }
    if looks_like_image(path) {
        return Err(invalid(format!(
            "{name} is not a readable PNG, JPEG, GIF or WebP image."
        )));
    }
    if let Some(kind) = binary_kind(path) {
        if metadata.len() > MAX_BINARY_BYTES {
            return Err(invalid(format!("{name} is larger than 12 MB.")));
        }
        return Ok(binary_block(
            &name,
            kind,
            &path.display().to_string(),
            usize::try_from(metadata.len()).unwrap_or(usize::MAX),
        ));
    }
    if metadata.len() > MAX_TEXT_BYTES {
        return Err(invalid(format!("{name} is larger than 200 KB.")));
    }
    let text =
        fs::read_to_string(path).map_err(|_| invalid(format!("{name} is not UTF-8 text.")))?;
    Ok(text_block(&name, Some(&path.display().to_string()), &text))
}

fn require_vision(vision: bool) -> Result<(), ErrorEnvelope> {
    if vision {
        Ok(())
    } else {
        Err(invalid("The selected model does not accept images."))
    }
}

fn is_textual(media_type: &str) -> bool {
    media_type.is_empty()
        || media_type.starts_with("text/")
        || matches!(
            media_type,
            "application/json"
                | "application/xml"
                | "application/javascript"
                | "application/x-javascript"
                | "application/x-yaml"
                | "application/yaml"
                | "application/toml"
                | "application/sql"
                | "application/x-sh"
        )
}

fn binary_kind(path: &Path) -> Option<&'static str> {
    match path
        .extension()
        .map(|extension| extension.to_string_lossy().to_lowercase())
        .as_deref()
    {
        Some("mp4" | "m4v") => Some("video/mp4"),
        Some("webm") => Some("video/webm"),
        Some("mov") => Some("video/quicktime"),
        Some("mp3") => Some("audio/mpeg"),
        Some("wav") => Some("audio/wav"),
        Some("ogg" | "opus") => Some("audio/ogg"),
        Some("m4a") => Some("audio/mp4"),
        Some("flac") => Some("audio/flac"),
        Some("aac") => Some("audio/aac"),
        Some("pdf") => Some("application/pdf"),
        _ => None,
    }
}

fn save_binary(root: &Path, name: &str, bytes: &[u8]) -> Result<String, ErrorEnvelope> {
    let directory = bh_tools::resolve_project_path(root, ATTACHMENT_DIR)
        .map_err(|_| invalid("The attachment folder must be inside the project."))?;
    fs::create_dir_all(&directory)
        .map_err(|_| invalid("The attachment folder could not be created in the project."))?;
    let safe = sanitize(name);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    let saved = directory.join(format!("{stamp}-{safe}"));
    fs::File::create_new(&saved)
        .and_then(|mut file| std::io::Write::write_all(&mut file, bytes))
        .map_err(|_| invalid(format!("{name} could not be saved in the project.")))?;
    Ok(format!(
        "{ATTACHMENT_DIR}/{}",
        saved.file_name().map_or_else(
            || "attachment".to_owned(),
            |name| name.to_string_lossy().into_owned()
        )
    ))
}

fn sanitize(name: &str) -> String {
    let base = Path::new(name)
        .file_name()
        .map_or("attachment", |name| name.to_str().unwrap_or("attachment"))
        .to_owned();
    let mut clean = String::with_capacity(base.len());
    for character in base.chars() {
        if matches!(
            character,
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'
        ) || character.is_control()
        {
            clean.push('_');
        } else {
            clean.push(character);
        }
    }
    if clean.trim_matches(['.', ' ']).is_empty() {
        "attachment".to_owned()
    } else {
        clean
    }
}

fn binary_block(name: &str, media_type: &str, path: &str, bytes: usize) -> ContentBlock {
    let name = name.replace('"', "'");
    let open = if media_type.starts_with("video/") || media_type.starts_with("audio/") {
        format!("Open it with view_media using path \"{path}\".")
    } else {
        format!("It is saved at \"{path}\" but cannot be shown directly.")
    };
    let note = format!(
        "Attachment \"{name}\" is a {media_type} file ({kb} KB). {open}",
        kb = bytes / 1024
    );
    ContentBlock::Text(TextBlock {
        text: format!("<attachment name=\"{name}\" path=\"{path}\">\n{note}\n</attachment>"),
    })
}

fn require_image_type(name: &str, media_type: &str) -> Result<(), ErrorEnvelope> {
    if matches!(
        media_type,
        "image/png" | "image/jpeg" | "image/webp" | "image/gif"
    ) {
        Ok(())
    } else {
        Err(invalid(format!(
            "{name} is not a PNG, JPEG, WebP or GIF image."
        )))
    }
}

fn looks_like_image(path: &Path) -> bool {
    matches!(
        path.extension()
            .map(|extension| extension.to_string_lossy().to_lowercase())
            .as_deref(),
        Some("png" | "jpg" | "jpeg" | "webp" | "gif")
    )
}

fn text_block(name: &str, path: Option<&str>, text: &str) -> ContentBlock {
    let name = name.replace('"', "'");
    let header = match path {
        Some(path) => format!(
            "<attachment name=\"{name}\" path=\"{}\">",
            path.replace('"', "'")
        ),
        None => format!("<attachment name=\"{name}\">"),
    };
    ContentBlock::Text(TextBlock {
        text: format!("{header}\n{text}\n</attachment>"),
    })
}

fn invalid(message: impl Into<String>) -> ErrorEnvelope {
    ErrorEnvelope {
        code: ErrorCode::InvalidRequest,
        message: message.into(),
        retryable: false,
        user_action: None,
        request_id: None,
        correlation_id: "attachment".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use bh_types::ContentBlock;
    use bh_types::ipc::Attachment;

    use super::resolve;

    fn scratch() -> std::path::PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let name = format!(
            "bh-attach-test-{}-{}.txt",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        std::env::temp_dir().join(name)
    }

    fn image() -> Attachment {
        Attachment::Inline {
            name: "a.png".to_owned(),
            media_type: "image/png".to_owned(),
            data: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==".to_owned(),
        }
    }

    #[test]
    fn an_image_is_refused_when_the_model_has_no_vision() {
        let error = resolve(vec![image()], false, None).unwrap_err();
        assert!(error.message.contains("does not accept images"));
    }

    #[test]
    fn a_binary_file_is_saved_for_view_media() {
        let root = scratch();
        std::fs::create_dir_all(&root).unwrap();
        let blocks = resolve(
            vec![Attachment::Inline {
                name: "voice.mp3".to_owned(),
                media_type: "audio/mpeg".to_owned(),
                data: "SUQz".to_owned(),
            }],
            true,
            Some(&root),
        )
        .unwrap();
        let text = match &blocks[0] {
            ContentBlock::Text(text) => &text.text,
            other => panic!("expected text, got {other:?}"),
        };
        assert!(text.contains(".barry/attachments"), "{text}");
        assert!(text.contains("view_media"), "{text}");
        assert!(root.join(".barry").join("attachments").is_dir());
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn attachments_do_not_recreate_a_missing_project() {
        let root = scratch();
        assert!(super::save_binary(&root, "test.bin", b"data").is_err());
        assert!(!root.exists());
    }

    #[test]
    fn a_file_that_only_looks_like_an_image_is_refused() {
        let path = scratch().with_extension("png");
        std::fs::write(&path, b"\xff\xfeP\0N\0G\0\r\0\n\0not a picture").unwrap();
        let error = resolve(
            vec![Attachment::Path {
                path: path.display().to_string(),
            }],
            true,
            None,
        )
        .unwrap_err();
        assert!(
            error.message.contains("not a readable"),
            "{}",
            error.message
        );
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn an_image_becomes_an_image_block() {
        let blocks = resolve(vec![image()], true, None).unwrap();
        assert!(
            matches!(&blocks[0], ContentBlock::Image(image) if image.media_type == "image/png")
        );
    }

    #[test]
    fn a_text_file_becomes_an_attachment_block() {
        let path = scratch();
        std::fs::write(&path, "hello").unwrap();
        let blocks = resolve(
            vec![Attachment::Path {
                path: path.display().to_string(),
            }],
            true,
            None,
        )
        .unwrap();
        assert!(
            matches!(&blocks[0], ContentBlock::Text(text) if text.text.contains("<attachment") && text.text.contains("hello"))
        );
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn more_than_ten_attachments_are_refused() {
        let many = vec![
            Attachment::Inline {
                name: "a.txt".to_owned(),
                media_type: String::new(),
                data: "x".to_owned(),
            };
            11
        ];
        assert!(resolve(many, true, None).is_err());
    }
}
