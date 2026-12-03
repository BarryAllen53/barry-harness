use std::io::Cursor;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{DynamicImage, ImageFormat, RgbaImage, imageops::FilterType};
use serde_json::Value;

use crate::{ToolMedia, ToolOutcome, guard::ToolError, number_arg, string_arg};

const MAX_EDGE: u32 = 1_568;
const MAX_BYTES: usize = 3_500_000;
const MAX_TITLES: usize = 8;

pub fn run(args: &Value) -> ToolOutcome {
    match capture(args) {
        Ok(outcome) => outcome,
        Err(error) => ToolOutcome::error(&error),
    }
}

#[allow(
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn capture(args: &Value) -> Result<ToolOutcome, ToolError> {
    let target = args
        .get("target")
        .and_then(Value::as_str)
        .unwrap_or("screen");
    let (image, label) = match target {
        "window" => window_capture(args)?,
        "screen" => screen_capture(args)?,
        other => {
            return Err(invalid(format!(
                "target must be screen or window, not {other}"
            )));
        }
    };
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return Err(invalid("the capture came back empty"));
    }
    let limit = number_arg(args, "max_width")
        .ok()
        .flatten()
        .and_then(|value| u32::try_from(value).ok())
        .unwrap_or(MAX_EDGE)
        .clamp(320, 2_048);
    let longest = width.max(height);
    let image = if longest > limit {
        let scale = f64::from(limit) / f64::from(longest);
        let next_width = (f64::from(width) * scale).round().max(1.0) as u32;
        let next_height = (f64::from(height) * scale).round().max(1.0) as u32;
        DynamicImage::ImageRgba8(image::imageops::resize(
            &image,
            next_width,
            next_height,
            FilterType::Triangle,
        ))
    } else {
        DynamicImage::ImageRgba8(image)
    };
    let (media_type, bytes) = encode(&image)?;
    let (sent_width, sent_height) = (image.width(), image.height());
    Ok(ToolOutcome {
        content: format!(
            "Captured {label} at {width}x{height} and sent it as {media_type} ({sent_width}x{sent_height}, {} KB). Look at the picture and answer from what it shows.",
            bytes.len() / 1024
        ),
        is_error: false,
        media: vec![ToolMedia {
            media_type,
            data: STANDARD.encode(bytes),
        }],
    })
}

fn screen_capture(args: &Value) -> Result<(RgbaImage, String), ToolError> {
    let monitors = xcap::Monitor::all().map_err(|error| {
        ToolError::new(
            bh_types::ErrorCode::ToolFailed,
            format!("the monitors could not be listed: {error}"),
        )
    })?;
    if monitors.is_empty() {
        return Err(invalid("no monitor was found"));
    }
    let display = number_arg(args, "display")
        .ok()
        .flatten()
        .and_then(|value| usize::try_from(value).ok());
    let monitor = match display {
        Some(index) => monitors.get(index).ok_or_else(|| {
            invalid(format!(
                "display {index} does not exist; {} monitor(s) are connected",
                monitors.len()
            ))
        })?,
        None => monitors
            .iter()
            .find(|monitor| monitor.is_primary().unwrap_or(false))
            .unwrap_or(&monitors[0]),
    };
    let label = format!(
        "{} monitor \"{}\"",
        if monitor.is_primary().unwrap_or(false) {
            "the primary"
        } else {
            "a"
        },
        monitor
            .friendly_name()
            .or_else(|_| monitor.name())
            .unwrap_or_else(|_| "unknown".to_owned())
    );
    if let Some(region) = args.get("region") {
        let x = coordinate(region, "x")?;
        let y = coordinate(region, "y")?;
        let width = positive(region, "width")?;
        let height = positive(region, "height")?;
        let image = monitor
            .capture_region(x, y, width, height)
            .map_err(|error| {
                ToolError::new(
                    bh_types::ErrorCode::ToolFailed,
                    format!("the screen region could not be captured: {error}"),
                )
            })?;
        return Ok((
            image,
            format!("{label}, region {width}x{height} at {x},{y}"),
        ));
    }
    let image = monitor.capture_image().map_err(|error| {
        ToolError::new(
            bh_types::ErrorCode::ToolFailed,
            format!("the screen could not be captured: {error}"),
        )
    })?;
    Ok((image, label))
}

fn window_capture(args: &Value) -> Result<(RgbaImage, String), ToolError> {
    let wanted = string_arg(args, "window")?;
    let wanted = wanted.trim().to_lowercase();
    if wanted.is_empty() {
        return Err(invalid("window must name part of a window title"));
    }
    let windows = xcap::Window::all().map_err(|error| {
        ToolError::new(
            bh_types::ErrorCode::ToolFailed,
            format!("the windows could not be listed: {error}"),
        )
    })?;
    let mut titles = Vec::new();
    for window in windows {
        if window.is_minimized().unwrap_or(false) {
            continue;
        }
        let title = window.title().unwrap_or_default();
        if title.trim().is_empty() {
            continue;
        }
        if title.to_lowercase().contains(&wanted) {
            let image = window.capture_image().map_err(|error| {
                ToolError::new(
                    bh_types::ErrorCode::ToolFailed,
                    format!("the window \"{title}\" could not be captured: {error}"),
                )
            })?;
            return Ok((image, format!("window \"{title}\"")));
        }
        if titles.len() < MAX_TITLES {
            titles.push(title);
        }
    }
    let available = if titles.is_empty() {
        "no titled windows are open".to_owned()
    } else {
        format!("open windows: {}", titles.join(" | "))
    };
    Err(invalid(format!(
        "no window title contains \"{wanted}\"; {available}"
    )))
}

fn encode(image: &DynamicImage) -> Result<(String, Vec<u8>), ToolError> {
    let mut png = Vec::new();
    image
        .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
        .map_err(|error| {
            ToolError::new(
                bh_types::ErrorCode::ToolFailed,
                format!("the picture could not be encoded as PNG: {error}"),
            )
        })?;
    if png.len() <= MAX_BYTES {
        return Ok(("image/png".to_owned(), png));
    }
    let rgb = image.to_rgb8();
    let mut jpeg = Vec::new();
    let mut encoder =
        image::codecs::jpeg::JpegEncoder::new_with_quality(Cursor::new(&mut jpeg), 85);
    encoder.encode_image(&rgb).map_err(|error| {
        ToolError::new(
            bh_types::ErrorCode::ToolFailed,
            format!("the picture could not be encoded as JPEG: {error}"),
        )
    })?;
    Ok(("image/jpeg".to_owned(), jpeg))
}

fn coordinate(value: &Value, key: &str) -> Result<u32, ToolError> {
    value
        .get(key)
        .and_then(Value::as_u64)
        .and_then(|number| u32::try_from(number).ok())
        .ok_or_else(|| invalid(format!("region.{key} must be a whole number")))
}

fn positive(value: &Value, key: &str) -> Result<u32, ToolError> {
    value
        .get(key)
        .and_then(Value::as_u64)
        .and_then(|number| u32::try_from(number).ok())
        .filter(|number| *number > 0)
        .ok_or_else(|| invalid(format!("region.{key} must be a positive whole number")))
}

fn invalid(message: impl Into<String>) -> ToolError {
    ToolError::new(bh_types::ErrorCode::InvalidRequest, message)
}

#[cfg(test)]
mod tests {
    use image::{DynamicImage, RgbaImage};

    use super::{MAX_BYTES, encode};

    #[test]
    fn a_small_picture_stays_png() {
        let image = DynamicImage::ImageRgba8(RgbaImage::new(32, 32));
        let (media_type, bytes) = encode(&image).unwrap();
        assert_eq!(media_type, "image/png");
        assert!(bytes.starts_with(&[0x89, b'P', b'N', b'G']));
    }

    #[test]
    #[allow(clippy::cast_possible_truncation)]
    fn a_noisy_picture_becomes_jpeg_when_png_is_large() {
        let mut image = RgbaImage::new(1_400, 1_400);
        let mut seed = 0x9E37_79B9_u32;
        for pixel in image.pixels_mut() {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            *pixel = image::Rgba([seed as u8, (seed >> 8) as u8, (seed >> 16) as u8, 255]);
        }
        let (media_type, bytes) = encode(&DynamicImage::ImageRgba8(image)).unwrap();
        assert_eq!(media_type, "image/jpeg");
        assert!(bytes.len() < MAX_BYTES);
        assert!(bytes.starts_with(&[0xFF, 0xD8]));
    }

    #[test]
    #[ignore = "needs a desktop session"]
    fn the_screen_can_be_captured() {
        let outcome = super::run(&serde_json::json!({ "max_width": 800 }));
        assert!(!outcome.is_error, "{}", outcome.content);
        assert_eq!(outcome.media.len(), 1);
        assert!(outcome.media[0].data.len() > 1_000);
        assert!(matches!(
            outcome.media[0].media_type.as_str(),
            "image/png" | "image/jpeg"
        ));
    }
}
