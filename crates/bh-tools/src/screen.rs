use std::{
    collections::HashMap,
    io::Cursor,
    path::PathBuf,
    sync::{Mutex, OnceLock, PoisonError},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{DynamicImage, ImageFormat, RgbaImage, imageops::FilterType};
use serde_json::Value;

use crate::{ToolMedia, ToolOutcome, guard::ToolError, number_arg, string_arg};

const MAX_EDGE: u32 = 1_568;
const MAX_BYTES: usize = 3_500_000;
const MAX_TITLES: usize = 8;
const KEEP_TEMP: Duration = Duration::from_hours(1);

#[derive(Clone, Copy, Debug)]
pub struct Frame {
    pub screen_x: i32,
    pub screen_y: i32,
    pub screen_width: u32,
    pub screen_height: u32,
    pub image_width: u32,
    pub image_height: u32,
}

type ScreenOrigin = (i32, i32, u32, u32);

impl Frame {
    #[allow(clippy::cast_possible_truncation)]
    pub fn to_screen(self, x: f64, y: f64) -> (i32, i32) {
        let scale_x = f64::from(self.screen_width) / f64::from(self.image_width.max(1));
        let scale_y = f64::from(self.screen_height) / f64::from(self.image_height.max(1));
        (
            self.screen_x + (x * scale_x).round() as i32,
            self.screen_y + (y * scale_y).round() as i32,
        )
    }

    pub fn covers(self, x: f64, y: f64) -> bool {
        x >= 0.0 && y >= 0.0 && x < f64::from(self.image_width) && y < f64::from(self.image_height)
    }
}

fn frames() -> &'static Mutex<HashMap<String, Frame>> {
    static FRAMES: OnceLock<Mutex<HashMap<String, Frame>>> = OnceLock::new();
    FRAMES.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn last_capture(scope: &str) -> Option<Frame> {
    frames()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(scope)
        .copied()
}

fn forget_frame(scope: &str) {
    frames()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(scope);
}

type Shots = Mutex<HashMap<String, Vec<PathBuf>>>;

fn shots() -> &'static Shots {
    static SHOTS: OnceLock<Shots> = OnceLock::new();
    SHOTS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn remember(scope: &str, path: PathBuf) {
    shots()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(scope.to_owned())
        .or_default()
        .push(path);
}

pub fn cleanup_screenshots(scope: &str) {
    forget_frame(scope);
    let paths = shots()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(scope)
        .unwrap_or_default();
    for path in paths {
        let _ = std::fs::remove_file(path);
    }
}

fn save_temp(bytes: &[u8], media_type: &str) -> std::io::Result<PathBuf> {
    let directory = std::env::temp_dir()
        .join("BarryHarness")
        .join("screenshots");
    std::fs::create_dir_all(&directory)?;
    prune(&directory);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    let extension = if media_type == "image/jpeg" {
        "jpg"
    } else {
        "png"
    };
    let path = directory.join(format!("{stamp}.{extension}"));
    std::fs::write(&path, bytes)?;
    Ok(path)
}

fn prune(directory: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age > KEEP_TEMP);
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

pub fn run(scope: &str, args: &Value) -> ToolOutcome {
    forget_frame(scope);
    match capture(scope, args).map(|(outcome, saved)| {
        if let Some(saved) = saved {
            remember(scope, saved);
        }
        outcome
    }) {
        Ok(outcome) => outcome,
        Err(error) => ToolOutcome::error(&error),
    }
}

#[allow(
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn capture(scope: &str, args: &Value) -> Result<(ToolOutcome, Option<PathBuf>), ToolError> {
    let target = args
        .get("target")
        .and_then(Value::as_str)
        .unwrap_or("screen");
    let (image, label, origin) = match target {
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
    let mut mapping = String::new();
    if origin.is_none() {
        mapping.push_str(" A window screenshot is captured without screen origin, so its pixels are not mapped to computer_click; read the window with computer_read and click named controls, or take a screen screenshot for coordinate clicks.");
    }
    if let Some((x, y, screen_width, screen_height)) = origin {
        let frame = Frame {
            screen_x: x,
            screen_y: y,
            screen_width,
            screen_height,
            image_width: sent_width,
            image_height: sent_height,
        };
        frames()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(scope.to_owned(), frame);
        let scale_x = f64::from(screen_width) / f64::from(sent_width.max(1));
        let scale_y = f64::from(screen_height) / f64::from(sent_height.max(1));
        mapping = format!(
            " computer_click treats x and y as pixels in this sent image and scales them by {scale_x:.4} horizontally and {scale_y:.4} vertically to the screen at {x},{y} ({screen_width}x{screen_height}). Coordinates in the image are never screen pixels; if you already have screen pixels, pass coordinates \"screen\"."
        );
    }
    let saved = save_temp(&bytes, &media_type).ok();
    Ok((
        ToolOutcome {
            content: format!(
                "Captured {label} at {width}x{height} and sent it as {media_type} ({sent_width}x{sent_height}, {} KB).{mapping} Look at the picture and answer from what it shows.",
                bytes.len() / 1024
            ),
            is_error: false,
            media: vec![ToolMedia {
                media_type,
                data: STANDARD.encode(bytes),
            }],
        },
        saved,
    ))
}

pub(crate) fn screen_capture(
    args: &Value,
) -> Result<(RgbaImage, String, Option<ScreenOrigin>), ToolError> {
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
        let origin_x = monitor.x().unwrap_or(0) + i32::try_from(x).unwrap_or(0);
        let origin_y = monitor.y().unwrap_or(0) + i32::try_from(y).unwrap_or(0);
        return Ok((
            image,
            format!("{label}, region {width}x{height} at {x},{y}"),
            Some((origin_x, origin_y, width, height)),
        ));
    }
    let image = monitor.capture_image().map_err(|error| {
        ToolError::new(
            bh_types::ErrorCode::ToolFailed,
            format!("the screen could not be captured: {error}"),
        )
    })?;
    let (image_width, image_height) = image.dimensions();
    let origin = (
        monitor.x().unwrap_or(0),
        monitor.y().unwrap_or(0),
        monitor.width().unwrap_or(image_width),
        monitor.height().unwrap_or(image_height),
    );
    Ok((image, label, Some(origin)))
}

fn window_capture(args: &Value) -> Result<(RgbaImage, String, Option<ScreenOrigin>), ToolError> {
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
            return Ok((image, format!("window \"{title}\""), None));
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
        .and_then(crate::lenient_u64)
        .and_then(|number| u32::try_from(number).ok())
        .ok_or_else(|| invalid(format!("region.{key} must be a whole number")))
}

fn positive(value: &Value, key: &str) -> Result<u32, ToolError> {
    value
        .get(key)
        .and_then(crate::lenient_u64)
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
    fn screen_scaled_image_pixels_map_back_to_real_pixels() {
        let frame = super::Frame {
            screen_x: 0,
            screen_y: 0,
            screen_width: 1920,
            screen_height: 1080,
            image_width: 1568,
            image_height: 882,
        };
        super::frames()
            .lock()
            .unwrap()
            .insert("frame-a".to_owned(), frame);
        assert!(super::last_capture("frame-b").is_none());
        assert!(super::last_capture("frame-a").is_some());
        super::cleanup_screenshots("frame-a");
        assert!(super::last_capture("frame-a").is_none());
        assert_eq!(frame.to_screen(400.0, 300.0), (490, 367));
        assert_eq!(frame.to_screen(0.0, 0.0), (0, 0));
        assert!(frame.covers(1567.0, 881.0));
        assert!(!frame.covers(1568.0, 0.0));
    }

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
    fn a_saved_capture_is_removed_by_its_scope_cleanup() {
        let path = super::save_temp(b"image", "image/png").unwrap();
        assert!(path.is_file());
        assert!(
            path.starts_with(
                std::env::temp_dir()
                    .join("BarryHarness")
                    .join("screenshots")
            )
        );
        super::remember("cleanup-test", path.clone());
        super::cleanup_screenshots("cleanup-test");
        assert!(!path.exists());
    }

    #[test]
    #[ignore = "needs a desktop session"]
    fn the_screen_can_be_captured() {
        let outcome = super::run("test", &serde_json::json!({ "max_width": 800 }));
        assert!(!outcome.is_error, "{}", outcome.content);
        assert_eq!(outcome.media.len(), 1);
        assert!(outcome.media[0].data.len() > 1_000);
        assert!(matches!(
            outcome.media[0].media_type.as_str(),
            "image/png" | "image/jpeg"
        ));
    }
}
