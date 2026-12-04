use std::{
    collections::HashSet,
    io::Cursor,
    sync::{Mutex, OnceLock, PoisonError},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{DynamicImage, GenericImageView, ImageFormat, RgbaImage, imageops::FilterType};
use sha2::{Digest, Sha256};

pub const MAX_EDGE: u32 = 2_000;
pub const MAX_BASE64_BYTES: usize = 5 * 1024 * 1024;

const JPEG_QUALITY: u8 = 85;
const SHRINK_STEPS: u8 = 8;

type Normalized = HashSet<[u8; 32]>;

fn normalized() -> &'static Mutex<Normalized> {
    static NORMALIZED: OnceLock<Mutex<Normalized>> = OnceLock::new();
    NORMALIZED.get_or_init(|| Mutex::new(HashSet::new()))
}

fn remember(data: &str) {
    let digest: [u8; 32] = Sha256::digest(data.as_bytes()).into();
    normalized()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(digest);
}

fn known(data: &str) -> bool {
    let digest: [u8; 32] = Sha256::digest(data.as_bytes()).into();
    normalized()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .contains(&digest)
}

pub fn sniff(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, ..] => Some("image/png"),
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
        _ => None,
    }
}

pub fn normalize(bytes: &[u8]) -> Result<(String, String), String> {
    let Some(declared) = sniff(bytes) else {
        return Err(
            "the file is not a PNG, JPEG, GIF or WebP image; its content does not match an image format"
                .to_owned(),
        );
    };
    let format = match declared {
        "image/png" => ImageFormat::Png,
        "image/jpeg" => ImageFormat::Jpeg,
        "image/gif" => ImageFormat::Gif,
        _ => ImageFormat::WebP,
    };
    let image = image::load_from_memory_with_format(bytes, format)
        .map_err(|error| format!("the image could not be decoded: {error}"))?;
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return Err("the image has no pixels".to_owned());
    }
    let fits = width.max(height) <= MAX_EDGE && STANDARD.encode(bytes).len() <= MAX_BASE64_BYTES;
    if fits && matches!(format, ImageFormat::Png | ImageFormat::Jpeg) {
        let data = STANDARD.encode(bytes);
        remember(&data);
        return Ok((declared.to_owned(), data));
    }
    let longest = width.max(height);
    let resized = if longest > MAX_EDGE {
        let target = (scaled_edge(width, longest), scaled_edge(height, longest));
        image.resize_exact(target.0, target.1, FilterType::Triangle)
    } else {
        image
    };
    let mut candidate = resized;
    for _ in 0..SHRINK_STEPS {
        if let Some((media_type, data)) = encode(&candidate)
            && data.len() <= MAX_BASE64_BYTES
        {
            remember(&data);
            return Ok((media_type, data));
        }
        let (next_width, next_height) = (
            (candidate.width() * 3 / 4).max(1),
            (candidate.height() * 3 / 4).max(1),
        );
        candidate = candidate.resize_exact(next_width, next_height, FilterType::Triangle);
    }
    Err("the image is still too large after shrinking it".to_owned())
}

pub fn normalize_base64(media_type: &str, data: &str) -> Result<(String, String), String> {
    if !matches!(
        media_type,
        "image/png" | "image/jpeg" | "image/gif" | "image/webp"
    ) {
        return Err(format!("{media_type} is not a supported image type"));
    }
    if known(data) {
        return Ok((media_type.to_owned(), data.to_owned()));
    }
    let bytes = STANDARD
        .decode(data)
        .map_err(|_| "the image data is not valid base64".to_owned())?;
    normalize(&bytes)
}

fn encode(image: &DynamicImage) -> Option<(String, String)> {
    let rgba = image.to_rgba8();
    let transparent = has_transparency(&rgba);
    let mut png = Cursor::new(Vec::new());
    image
        .write_to(&mut png, ImageFormat::Png)
        .expect("PNG encoding works");
    let mut jpeg = Cursor::new(Vec::new());
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, JPEG_QUALITY)
        .encode_image(&image.to_rgb8())
        .expect("JPEG encoding works");
    let png = png.into_inner();
    let jpeg = jpeg.into_inner();
    let candidates = if transparent {
        [("image/png", png), ("image/jpeg", jpeg)]
    } else {
        [("image/jpeg", jpeg), ("image/png", png)]
    };
    candidates
        .into_iter()
        .find(|(_, bytes)| !bytes.is_empty())
        .map(|(media_type, bytes)| (media_type.to_owned(), STANDARD.encode(bytes)))
}

fn scaled_edge(value: u32, longest: u32) -> u32 {
    u32::try_from(u64::from(value) * u64::from(MAX_EDGE) / u64::from(longest))
        .unwrap_or(1)
        .max(1)
}

fn has_transparency(pixels: &RgbaImage) -> bool {
    let (width, height) = pixels.dimensions();
    let columns = width.clamp(1, 64);
    let rows = height.clamp(1, 64);
    let mut transparent = 0_u32;
    for row in 0..rows {
        let y = u32::try_from(u64::from(row) * u64::from(height) / u64::from(rows)).unwrap_or(0);
        for column in 0..columns {
            let x = u32::try_from(u64::from(column) * u64::from(width) / u64::from(columns))
                .unwrap_or(0);
            if pixels.get_pixel(x, y)[3] < 250 {
                transparent += 1;
            }
        }
    }
    f64::from(transparent) / f64::from(columns * rows) > 0.05
}

#[cfg(test)]
mod tests {
    use base64::Engine as _;
    use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};

    use super::{MAX_EDGE, normalize, sniff};

    fn encoded(image: &DynamicImage, format: ImageFormat) -> Vec<u8> {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image.write_to(&mut bytes, format).unwrap();
        bytes.into_inner()
    }

    #[test]
    fn text_with_an_image_extension_is_refused() {
        let error = normalize(b"\xff\xfeP\0N\0G\0\r\0\n\0").unwrap_err();
        assert!(error.contains("not a PNG"), "{error}");
    }

    #[test]
    fn a_small_png_is_kept_as_it_is() {
        let bytes = encoded(
            &DynamicImage::ImageRgba8(RgbaImage::new(8, 8)),
            ImageFormat::Png,
        );
        let (media_type, data) = normalize(&bytes).unwrap();
        assert_eq!(media_type, "image/png");
        assert_eq!(data, super::STANDARD.encode(bytes));
    }

    #[test]
    fn a_large_png_is_shrunk_to_the_provider_limit() {
        let mut pixels = RgbaImage::new(4_000, 2_000);
        for pixel in pixels.pixels_mut() {
            *pixel = Rgba([200, 40, 10, 255]);
        }
        let bytes = encoded(&DynamicImage::ImageRgba8(pixels), ImageFormat::Png);
        let (media_type, data) = normalize(&bytes).unwrap();
        assert!(matches!(media_type.as_str(), "image/png" | "image/jpeg"));
        let decoded = image::load_from_memory(&super::STANDARD.decode(data).unwrap()).unwrap();
        assert!(decoded.width().max(decoded.height()) <= MAX_EDGE);
    }

    #[test]
    fn a_gif_is_turned_into_a_provider_friendly_picture() {
        let mut pixels = RgbaImage::new(20, 10);
        for pixel in pixels.pixels_mut() {
            *pixel = Rgba([0, 128, 0, 255]);
        }
        let bytes = encoded(&DynamicImage::ImageRgba8(pixels), ImageFormat::Gif);
        let (media_type, data) = normalize(&bytes).unwrap();
        assert!(matches!(media_type.as_str(), "image/png" | "image/jpeg"));
        assert!(sniff(&super::STANDARD.decode(data).unwrap()).is_some());
    }

    #[test]
    fn every_accepted_signature_is_recognised() {
        assert_eq!(sniff(b"\x89PNG\r\n\x1a\nrest"), Some("image/png"));
        assert_eq!(sniff(b"\xff\xd8\xffrest"), Some("image/jpeg"));
        assert_eq!(sniff(b"GIF89arest"), Some("image/gif"));
        assert_eq!(sniff(b"RIFF\0\0\0\0WEBPrest"), Some("image/webp"));
        assert_eq!(sniff(b"plain text"), None);
    }
}
