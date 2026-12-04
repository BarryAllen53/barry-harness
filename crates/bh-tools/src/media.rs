use std::path::Path;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::Value;

use crate::{
    ToolContext, ToolMedia, ToolOutcome,
    guard::{ToolError, resolve},
    image_fit, relative, string_arg,
};

const MAX_IMAGE_BYTES: u64 = 5 * 1024 * 1024;
const MAX_VIDEO_BYTES: u64 = 12 * 1024 * 1024;

pub fn run(context: &ToolContext<'_>, args: &Value) -> Result<ToolOutcome, ToolError> {
    let path = resolve(context.root, &string_arg(args, "path")?)?;
    let name = relative(context.root, &path);
    let metadata = std::fs::metadata(&path).map_err(|error| {
        ToolError::new(
            bh_types::ErrorCode::InvalidRequest,
            format!("{name} cannot be read: {error}"),
        )
    })?;
    if !metadata.is_file() {
        return Err(ToolError::new(
            bh_types::ErrorCode::InvalidRequest,
            format!("{name} is not a file"),
        ));
    }
    let limit = match image_fit::sniff(&read_head(&path)?) {
        Some(_) => MAX_IMAGE_BYTES,
        None => MAX_VIDEO_BYTES,
    };
    if metadata.len() > limit {
        return Err(ToolError::new(
            bh_types::ErrorCode::InvalidRequest,
            format!(
                "{name} is too large to view ({} KB). The limit is {} MB.",
                metadata.len() / 1024,
                limit / (1024 * 1024)
            ),
        ));
    }
    let bytes = std::fs::read(&path).map_err(|error| {
        ToolError::new(
            bh_types::ErrorCode::InvalidRequest,
            format!("{name} cannot be read: {error}"),
        )
    })?;
    if image_fit::sniff(&bytes).is_some() {
        let (media_type, data) = image_fit::normalize(&bytes).map_err(|reason| {
            ToolError::new(
                bh_types::ErrorCode::ToolInvalidInput,
                format!("{name} cannot be shown: {reason}."),
            )
        })?;
        return Ok(ToolOutcome {
            content: show(name.as_str(), &media_type, &data),
            is_error: false,
            media: vec![ToolMedia { media_type, data }],
        });
    }
    let Some(media_type) = video_type(&bytes) else {
        return Err(ToolError::new(
            bh_types::ErrorCode::ToolInvalidInput,
            format!(
                "{name} is not an image or a video. Use read_file for text files. Supported images: PNG, JPEG, GIF, WebP. Supported video: MP4, WebM, MOV."
            ),
        ));
    };
    let data = STANDARD.encode(&bytes);
    Ok(ToolOutcome {
        content: show(name.as_str(), media_type, &data),
        is_error: false,
        media: vec![ToolMedia {
            media_type: media_type.to_owned(),
            data,
        }],
    })
}

fn show(name: &str, media_type: &str, data: &str) -> String {
    let sent_kb = data.len().saturating_mul(3) / 4 / 1024;
    format!(
        "Showing {name} ({media_type}, {sent_kb} KB). Describe what matters in it for the task."
    )
}

fn read_head(path: &Path) -> Result<Vec<u8>, ToolError> {
    use std::io::Read as _;
    let mut file = std::fs::File::open(path).map_err(|error| {
        ToolError::new(
            bh_types::ErrorCode::InvalidRequest,
            format!("{} cannot be read: {error}", path.display()),
        )
    })?;
    let mut head = vec![0_u8; 12];
    let read = file.read(&mut head).map_err(|error| {
        ToolError::new(
            bh_types::ErrorCode::InvalidRequest,
            format!("{} cannot be read: {error}", path.display()),
        )
    })?;
    head.truncate(read);
    Ok(head)
}

fn video_type(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0, 0, 0, _, b'f', b't', b'y', b'p', ..] => match &bytes[8..12] {
            b"qt  " => Some("video/quicktime"),
            b"isom" | b"mp41" | b"mp42" | b"avc1" | b"M4V " => Some("video/mp4"),
            _ => None,
        },
        [0x1A, 0x45, 0xDF, 0xA3, ..] => Some("video/webm"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::video_type;

    #[test]
    fn videos_are_recognised_from_their_bytes() {
        assert_eq!(
            video_type(&[0, 0, 0, 0, b'f', b't', b'y', b'p', b'i', b's', b'o', b'm']),
            Some("video/mp4")
        );
        assert_eq!(video_type(&[0x1A, 0x45, 0xDF, 0xA3, 0]), Some("video/webm"));
        assert_eq!(video_type(b"not really an mp4"), None);
    }
}
