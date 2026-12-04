use std::{fs, path::Path};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use bh_types::{
    ContentBlock, ErrorCode, ImageBlock, TextBlock,
    ipc::{Attachment, ErrorEnvelope},
};

const MAX_IMAGE_BYTES: u64 = 5 * 1024 * 1024;
const MAX_TEXT_BYTES: u64 = 200 * 1024;
const MAX_ATTACHMENTS: usize = 10;

pub fn resolve(
    attachments: Vec<Attachment>,
    vision: bool,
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
            } => inline(&name, &media_type, &data, vision)?,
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
    if u64::try_from(data.len()).unwrap_or(u64::MAX) > MAX_TEXT_BYTES {
        return Err(invalid(format!("{name} is larger than 200 KB.")));
    }
    Ok(text_block(name, None, data))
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
        let error = resolve(vec![image()], false).unwrap_err();
        assert!(error.message.contains("does not accept images"));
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
        let blocks = resolve(vec![image()], true).unwrap();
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
        assert!(resolve(many, true).is_err());
    }
}
