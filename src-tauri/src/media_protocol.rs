//! Streams an approved local audio or video file to the transcript player through the
//! `barrymedia` uri scheme.
//!
//! Only absolute paths that pass the tools' external path check can be read. Range requests are
//! answered so the browser player can seek.

use std::{
    io::{Read as _, Seek as _, SeekFrom},
    path::Path,
};

use tauri::http::{Method, Request, Response, StatusCode};

pub const SCHEME: &str = bh_tools::player::SCHEME;

/// Entry point registered with Tauri. Never panics on bad input: every failure becomes a short
/// text response the player reports as unplayable.
pub fn handle(request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    match serve(request) {
        Ok(response) => response,
        Err(message) => text(StatusCode::BAD_REQUEST, message),
    }
}

fn serve(request: &Request<Vec<u8>>) -> Result<Response<Vec<u8>>, String> {
    let method = request.method();
    if method != Method::GET && method != Method::HEAD {
        return Err("Only GET and HEAD are supported for media.".to_owned());
    }
    let stream =
        bh_tools::player::resolve_query(request.uri().query()).map_err(|error| error.message)?;
    let len = stream.len;
    let range = request
        .headers()
        .get("range")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| bh_tools::player::byte_range(len, value));
    // `byte_range` uses the inclusive HTTP end, the body is sliced with an exclusive end.
    let (status, start, end) = match range {
        Some((start, end)) => (StatusCode::PARTIAL_CONTENT, start, (end + 1).min(len)),
        None => (StatusCode::OK, 0, len),
    };
    let count = end.saturating_sub(start);
    let body = if method == Method::HEAD || count == 0 {
        Vec::new()
    } else {
        read_range(&stream.path, start, count)?
    };
    let mut builder = Response::builder()
        .status(status)
        .header("content-type", stream.media_type)
        .header("accept-ranges", "bytes")
        .header("cache-control", "no-store")
        .header("access-control-allow-origin", "*")
        .header("cross-origin-resource-policy", "cross-origin");
    if status == StatusCode::PARTIAL_CONTENT {
        builder = builder.header(
            "content-range",
            format!("bytes {start}-{}/{len}", start + count - 1),
        );
    }
    builder.body(body).map_err(|error| error.to_string())
}

fn read_range(path: &Path, start: u64, count: u64) -> Result<Vec<u8>, String> {
    let mut file = std::fs::File::open(path)
        .map_err(|error| format!("The media file cannot be read: {error}"))?;
    if start > 0 {
        file.seek(SeekFrom::Start(start))
            .map_err(|error| format!("The media file cannot be read: {error}"))?;
    }
    let mut body = Vec::new();
    file.take(count)
        .read_to_end(&mut body)
        .map_err(|error| format!("The media file cannot be read: {error}"))?;
    Ok(body)
}

fn text(status: StatusCode, message: String) -> Response<Vec<u8>> {
    Response::builder()
        .status(status)
        .header("content-type", "text/plain; charset=utf-8")
        .header("cache-control", "no-store")
        .body(message.into_bytes())
        .unwrap_or_else(|_| Response::new(Vec::new()))
}

#[cfg(test)]
mod tests {
    use super::{SCHEME, handle};
    use tauri::http::Request;

    fn request(uri: &str, range: Option<&str>) -> Request<Vec<u8>> {
        let mut builder = Request::builder().uri(uri);
        if let Some(range) = range {
            builder = builder.header("range", range);
        }
        builder.body(Vec::new()).unwrap()
    }

    #[test]
    fn a_local_file_is_served_whole_or_in_ranges() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tone.mp3");
        std::fs::write(&path, b"ID3test-audio-body").unwrap();
        let encoded = urlencoding::encode(&path.to_string_lossy()).into_owned();
        let uri = format!("http://{SCHEME}.localhost/media?path={encoded}");

        let whole = handle(&request(&uri, None));
        assert_eq!(whole.status(), 200);
        assert_eq!(whole.body(), b"ID3test-audio-body");
        assert_eq!(whole.headers()["content-type"], "audio/mpeg");
        assert_eq!(whole.headers()["accept-ranges"], "bytes");

        let part = handle(&request(&uri, Some("bytes=4-8")));
        assert_eq!(part.status(), 206);
        assert_eq!(part.body(), b"est-a");
        assert_eq!(part.headers()["content-range"], "bytes 4-8/18");
    }

    #[test]
    fn a_missing_or_relative_path_is_refused() {
        let missing = handle(&request(
            &format!("http://{SCHEME}.localhost/media?path=Z%3A%5Cgone%2Ftone.mp3"),
            None,
        ));
        assert_eq!(missing.status(), 400);
        let relative = handle(&request(
            &format!("http://{SCHEME}.localhost/media?path=tone.mp3"),
            None,
        ));
        assert_eq!(relative.status(), 400);
        let empty = handle(&request(&format!("http://{SCHEME}.localhost/media"), None));
        assert_eq!(empty.status(), 400);
    }
}
