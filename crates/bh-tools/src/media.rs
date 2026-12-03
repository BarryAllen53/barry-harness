use std::path::Path;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::Value;

use crate::{
    ToolContext, ToolMedia, ToolOutcome,
    guard::{ToolError, resolve},
    relative, string_arg,
};

const MAX_IMAGE_BYTES: u64 = 3 * 1024 * 1024;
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
    let bytes = std::fs::read(&path).map_err(|error| {
        ToolError::new(
            bh_types::ErrorCode::InvalidRequest,
            format!("{name} cannot be read: {error}"),
        )
    })?;
    let Some(media_type) = media_type(&bytes, &path) else {
        return Err(ToolError::new(
            bh_types::ErrorCode::ToolInvalidInput,
            format!(
                "{name} is not an image or a video. Use read_file for text files. Supported images: PNG, JPEG, GIF, WebP. Supported video: MP4, WebM, MOV."
            ),
        ));
    };
    let limit = if media_type.starts_with("image/") {
        MAX_IMAGE_BYTES
    } else {
        MAX_VIDEO_BYTES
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
    Ok(ToolOutcome {
        content: format!(
            "Showing {name} ({media_type}, {} KB). Describe what matters in it for the task.",
            metadata.len() / 1024
        ),
        is_error: false,
        media: vec![ToolMedia {
            media_type,
            data: STANDARD.encode(bytes),
        }],
    })
}

fn media_type(bytes: &[u8], path: &Path) -> Option<String> {
    let by_bytes = match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xFF, 0xD8, 0xFF, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some("image/webp"),
        [0, 0, 0, _, b'f', b't', b'y', b'p', ..] => match &bytes[8..12] {
            b"qt  " => Some("video/quicktime"),
            b"isom" | b"mp41" | b"mp42" | b"avc1" | b"M4V " => Some("video/mp4"),
            _ => None,
        },
        [0x1A, 0x45, 0xDF, 0xA3, ..] => Some("video/webm"),
        _ => None,
    };
    by_bytes
        .map(str::to_owned)
        .or_else(|| by_extension(path).map(str::to_owned))
}

fn by_extension(path: &Path) -> Option<&'static str> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    match extension.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "mp4" | "m4v" => Some("video/mp4"),
        "webm" => Some("video/webm"),
        "mov" => Some("video/quicktime"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::media_type;

    #[test]
    fn pictures_and_videos_are_recognised_from_their_bytes() {
        assert_eq!(
            media_type(&[0x89, b'P', b'N', b'G', 0], Path::new("a.bin")).as_deref(),
            Some("image/png")
        );
        assert_eq!(
            media_type(&[0xFF, 0xD8, 0xFF, 0], Path::new("a.bin")).as_deref(),
            Some("image/jpeg")
        );
        assert_eq!(
            media_type(
                &[0, 0, 0, 0, b'f', b't', b'y', b'p', b'i', b's', b'o', b'm'],
                Path::new("a.bin")
            )
            .as_deref(),
            Some("video/mp4")
        );
        assert_eq!(
            media_type(&[0x1A, 0x45, 0xDF, 0xA3, 0], Path::new("a.bin")).as_deref(),
            Some("video/webm")
        );
    }

    #[test]
    fn the_extension_is_used_when_the_bytes_are_plain() {
        assert_eq!(
            media_type(b"not really a png", Path::new("shot.PNG")).as_deref(),
            Some("image/png")
        );
        assert_eq!(media_type(b"text", Path::new("notes.md")), None);
    }
}
