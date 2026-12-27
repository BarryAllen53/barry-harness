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
const MAX_AUDIO_BYTES: u64 = 12 * 1024 * 1024;

const MEDIA_HELP: &str = "Supported images: PNG, JPEG, GIF, WebP. Supported video: MP4, WebM, MOV. Supported audio: MP3, WAV, OGG, M4A, FLAC, AAC.";

pub fn run(context: &ToolContext<'_>, args: &Value) -> Result<ToolOutcome, ToolError> {
    let path = resolve(context.root, &string_arg(args, "path")?)?;
    let name = relative(context.root, &path);
    let metadata = std::fs::metadata(&path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            return ToolError::new(
                bh_types::ErrorCode::InvalidRequest,
                format!(
                    "{name} was not found in the project.{}{}",
                    suggestions(&path),
                    " If it was pasted into the chat, it is already attached as an image and does not need a path."
                ),
            );
        }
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
    let head = read_head(&path)?;
    let limit = if image_fit::sniff(&head).is_some() {
        MAX_IMAGE_BYTES
    } else if audio_type(&head).is_some() {
        MAX_AUDIO_BYTES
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
    let Some(media_type) = video_type(&bytes).or_else(|| audio_type(&bytes)) else {
        return Err(ToolError::new(
            bh_types::ErrorCode::ToolInvalidInput,
            format!(
                "{name} is not an image, a video or an audio file. Use read_file for text files. {MEDIA_HELP}"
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

fn suggestions(path: &Path) -> String {
    let Some(parent) = path.parent() else {
        return String::new();
    };
    let stem = path
        .file_stem()
        .map_or_default(|stem| stem.to_string_lossy().to_lowercase());
    let extension = path
        .extension()
        .map_or_default(|extension| extension.to_string_lossy().to_lowercase());
    let Ok(entries) = std::fs::read_dir(parent) else {
        return String::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|entry| entry.file_name().to_str().map(str::to_owned))
        .filter(|name| {
            let lower = name.to_lowercase();
            (!stem.is_empty() && lower.contains(&stem))
                || (!extension.is_empty() && lower.ends_with(&format!(".{extension}")))
        })
        .take(5)
        .collect();
    if names.is_empty() {
        return String::new();
    }
    names.sort();
    format!(" Files nearby: {}.", names.join(", "))
}

pub(crate) fn read_head(path: &Path) -> Result<Vec<u8>, ToolError> {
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

pub(crate) fn video_type(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0, 0, _, _, b'f', b't', b'y', b'p', ..] => match bytes.get(8..12)? {
            b"qt  " => Some("video/quicktime"),
            b"M4A " | b"M4A\0" | b"M4B " => Some("audio/mp4"),
            b"heic" | b"heix" | b"heim" | b"heis" | b"hevc" | b"hevx" | b"mif1" | b"msf1"
            | b"avif" | b"avis" => None,
            brand if brand.starts_with(b"3g") => Some("video/3gpp"),
            _ => Some("video/mp4"),
        },
        [0x1A, 0x45, 0xDF, 0xA3, ..] => Some("video/webm"),
        _ => None,
    }
}

pub(crate) fn audio_type(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0xFF, 0xF1 | 0xF9, ..] => Some("audio/aac"),
        [b'I', b'D', b'3', ..] | [0xFF, 0xFB | 0xFA | 0xF3 | 0xF2 | 0xE3, ..] => Some("audio/mpeg"),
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
            b'A',
            b'V',
            b'E',
            ..,
        ] => Some("audio/wav"),
        [b'O', b'g', b'g', b'S', ..] => Some("audio/ogg"),
        [b'f', b'L', b'a', b'C', ..] => Some("audio/flac"),
        [b'#', b'!', b'A', b'M', b'R', ..] => Some("audio/amr"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{audio_type, video_type};

    #[test]
    fn videos_are_recognised_from_their_bytes() {
        assert_eq!(
            video_type(&[0, 0, 0, 0, b'f', b't', b'y', b'p', b'i', b's', b'o', b'm']),
            Some("video/mp4")
        );
        assert_eq!(video_type(&[0x1A, 0x45, 0xDF, 0xA3, 0]), Some("video/webm"));
        assert_eq!(video_type(b"not really an mp4"), None);
    }

    #[test]
    fn common_mp4_brands_and_adts_audio_are_recognised() {
        let boxed = |brand: &[u8; 4]| {
            let mut bytes = vec![0, 0, 0, 0x20, b'f', b't', b'y', b'p'];
            bytes.extend_from_slice(brand);
            bytes
        };
        assert_eq!(video_type(&boxed(b"iso5")), Some("video/mp4"));
        assert_eq!(video_type(&boxed(b"dash")), Some("video/mp4"));
        assert_eq!(video_type(&boxed(b"3gp4")), Some("video/3gpp"));
        assert_eq!(video_type(&boxed(b"M4A ")), Some("audio/mp4"));
        assert_eq!(video_type(&boxed(b"heic")), None);
        assert_eq!(
            video_type(&[0, 0, 1, 0, b'f', b't', b'y', b'p', b'i']),
            None
        );
        assert_eq!(audio_type(&[0xFF, 0xF1, 0x50, 0x80]), Some("audio/aac"));
        assert_eq!(audio_type(&[0xFF, 0xFA, 0x90]), Some("audio/mpeg"));
    }

    #[test]
    fn audio_is_recognised_from_its_bytes() {
        assert_eq!(audio_type(b"ID3\x04\x00"), Some("audio/mpeg"));
        assert_eq!(audio_type(&[0xFF, 0xFB, 0x90]), Some("audio/mpeg"));
        assert_eq!(audio_type(b"RIFF\0\0\0\0WAVEfmt "), Some("audio/wav"));
        assert_eq!(audio_type(b"OggS\0\x02"), Some("audio/ogg"));
        assert_eq!(audio_type(b"fLaC\0\0"), Some("audio/flac"));
        assert_eq!(audio_type(b"plain text"), None);
    }
}
