use std::path::{Path, PathBuf};

use bh_types::{
    ErrorCode,
    ipc::{MediaPlayback, ToolPreview},
};
use serde_json::Value;

use crate::{
    ToolOutcome,
    guard::{ToolError, external, resolve},
    media::{audio_type, read_head, video_type},
    relative,
};

/// URI scheme the app registers to stream an approved local media file to the webview.
pub const SCHEME: &str = "barrymedia";

const MAX_URL_CHARS: usize = 2048;
const MAX_TITLE_CHARS: usize = 80;

const AUDIO_EXTENSIONS: &[&str] = &[
    "mp3", "wav", "ogg", "oga", "opus", "m4a", "aac", "flac", "amr", "wma", "aiff", "aif", "mid",
    "midi",
];
const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "m4v", "webm", "mov", "mkv", "avi", "wmv", "flv", "3gp", "mpe", "mpeg", "mpg", "ogv",
];

const MEDIA_HELP: &str = "Supported audio: MP3, WAV, OGG, M4A, FLAC, AAC, Opus. Supported video: MP4, WebM, MOV, MKV, AVI.";

/// Audio or video resolved from the tool arguments and ready for the transcript player.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    /// Either `audio` or `video`.
    pub kind: &'static str,
    /// Short label shown above the player.
    pub title: String,
    /// Address the player element loads.
    pub src: String,
    /// The local file for an app file, `None` for a web address.
    pub path: Option<PathBuf>,
}

/// Reads the arguments of `play_media`.
///
/// `root` is the project folder, used for relative paths. A full path plays in every directory,
/// inside or outside the project. Without a project folder only full paths and web addresses are
/// accepted, because a relative path has nothing to resolve against.
pub fn source(arguments: &str, root: Option<&Path>) -> Result<Source, ToolError> {
    let args: Value = serde_json::from_str(arguments)
        .map_err(|_| invalid("the arguments were not valid JSON"))?;
    if !args.is_object() {
        return Err(invalid("the arguments must be a JSON object"));
    }
    let path = text(&args, "path")?;
    let url = text(&args, "url")?;
    let kind = text(&args, "kind")?;
    let start = seconds(&args, "start")?;
    let end = seconds(&args, "end")?;
    if let Some(end) = end
        && end <= start.unwrap_or(0.0)
    {
        return Err(invalid("end must be later than start, both in seconds"));
    }
    let mut found = match (path, url) {
        (Some(path), None) => local(&path, kind.as_deref(), root),
        (None, Some(url)) => remote(&url, kind.as_deref()),
        (Some(_), Some(_)) => Err(invalid("give either path or url, not both")),
        (None, None) => Err(invalid(
            "give a path to a local audio or video file, or an http or https url to play",
        )),
    }?;
    if start.is_some() || end.is_some() {
        found.src = timed(&found.src, start, end);
    }
    Ok(found)
}

/// Result text for the tool. The media itself stays in the transcript; the model only learns
/// that the player appeared.
pub fn outcome(arguments: &str, root: Option<&Path>) -> ToolOutcome {
    match source(arguments, root) {
        Ok(source) => ToolOutcome {
            content: format!(
                "A {} player for \"{}\" now appears in your reply at this point, above any text you write after this result.{} The user starts it with play. You cannot hear or see this media; use view_media or audio_transcribe if you need its content.",
                source.kind,
                source.title,
                positioned(&source.src)
            ),
            is_error: false,
            media: Vec::new(),
        },
        Err(error) => ToolOutcome::error(&error),
    }
}

/// Transcript preview for `play_media`. Invalid arguments give a preview with the reason in `note`.
pub fn preview(arguments: &str, root: Option<&Path>) -> ToolPreview {
    match source(arguments, root) {
        Ok(source) => ToolPreview {
            title: format!("Play {} in the {} player", source.title, source.kind),
            path: source.path.as_ref().map(|path| {
                root.map_or_else(|| path.display().to_string(), |root| relative(root, path))
            }),
            media: Some(MediaPlayback {
                kind: source.kind.to_owned(),
                title: source.title,
                src: source.src,
            }),
            ..ToolPreview::default()
        },
        Err(error) => ToolPreview {
            title: "Play media".to_owned(),
            note: Some(error.message),
            ..ToolPreview::default()
        },
    }
}

fn local(raw: &str, kind: Option<&str>, root: Option<&Path>) -> Result<Source, ToolError> {
    let path = if Path::new(raw).is_absolute() {
        external(raw)?
    } else if let Some(root) = root {
        resolve(root, raw)?
    } else {
        return Err(invalid(
            "open a project folder to play a file by its project path, or give the full path of the file",
        ));
    };
    let name = path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    let metadata = std::fs::metadata(&path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            return ToolError::new(ErrorCode::InvalidRequest, format!("{name} was not found"));
        }
        ToolError::new(
            ErrorCode::InvalidRequest,
            format!("{name} cannot be read: {error}"),
        )
    })?;
    if !metadata.is_file() {
        return Err(ToolError::new(
            ErrorCode::InvalidRequest,
            format!("{name} is not a file"),
        ));
    }
    let head = read_head(&path)?;
    let kind = if video_type(&head).is_some() {
        "video"
    } else if audio_type(&head).is_some() {
        "audio"
    } else {
        extension_kind(&path)
            .or_else(|| explicit_kind(kind))
            .ok_or_else(|| {
                ToolError::new(
                    ErrorCode::ToolInvalidInput,
                    format!("{name} does not look like an audio or video file. {MEDIA_HELP}"),
                )
            })?
    };
    Ok(Source {
        kind,
        title: clip(&name),
        src: local_src(&path),
        path: Some(path),
    })
}

fn remote(url: &str, kind: Option<&str>) -> Result<Source, ToolError> {
    validate_url(url)?;
    let kind = extension_kind(Path::new(url_path(url)))
        .or_else(|| explicit_kind(kind))
        .unwrap_or("video");
    Ok(Source {
        kind,
        title: url_title(url),
        src: url.to_owned(),
        path: None,
    })
}

fn validate_url(url: &str) -> Result<(), ToolError> {
    if url.chars().count() > MAX_URL_CHARS {
        return Err(invalid(format!(
            "the url is longer than {MAX_URL_CHARS} characters"
        )));
    }
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(invalid("the url contains spaces or control characters"));
    }
    let lower = url.to_ascii_lowercase();
    let rest = if let Some(rest) = lower.strip_prefix("https://") {
        rest
    } else if let Some(rest) = lower.strip_prefix("http://") {
        rest
    } else {
        return Err(invalid(
            "only http and https addresses can be played, for example https://example.com/clip.mp4",
        ));
    };
    if rest.contains('\\') {
        return Err(invalid("the url contains a backslash"));
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() {
        return Err(invalid("the url has no host"));
    }
    if authority.contains('@') {
        return Err(invalid("the url must not carry a user name or password"));
    }
    Ok(())
}

/// The part of the url between the host and any query or fragment, used to find an extension.
fn url_path(url: &str) -> &str {
    let after_scheme = url.find("://").map_or(url, |at| &url[at + 3..]);
    let no_suffix = after_scheme.split(['#', '?']).next().unwrap_or_default();
    no_suffix.split_once('/').map_or("", |(_, path)| path)
}

fn url_title(url: &str) -> String {
    let segment = url_path(url)
        .rsplit('/')
        .find(|segment| !segment.is_empty())
        .unwrap_or_default();
    let decoded = urlencoding::decode(segment)
        .map_or_else(|_| segment.to_owned(), std::borrow::Cow::into_owned);
    if decoded.is_empty() {
        let after_scheme = url.find("://").map_or(url, |at| &url[at + 3..]);
        return clip(after_scheme.split(['/', '?', '#']).next().unwrap_or(url));
    }
    clip(&decoded)
}

fn extension_kind(path: &Path) -> Option<&'static str> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    if AUDIO_EXTENSIONS.contains(&extension.as_str()) {
        Some("audio")
    } else if VIDEO_EXTENSIONS.contains(&extension.as_str()) {
        Some("video")
    } else {
        None
    }
}

fn explicit_kind(kind: Option<&str>) -> Option<&'static str> {
    match kind?.to_ascii_lowercase().as_str() {
        "audio" => Some("audio"),
        "video" => Some("video"),
        _ => None,
    }
}

/// Address the webview loads for a local file. Windows `WebView2` reaches custom schemes at
/// `http://<scheme>.localhost`, the other platforms use `<scheme>://localhost`.
fn local_src(path: &Path) -> String {
    let lossy = path.to_string_lossy();
    let encoded = urlencoding::encode(&lossy);
    if cfg!(windows) {
        format!("http://{SCHEME}.localhost/media?path={encoded}")
    } else {
        format!("{SCHEME}://localhost/media?path={encoded}")
    }
}

fn clip(text: &str) -> String {
    if text.chars().count() <= MAX_TITLE_CHARS {
        return text.to_owned();
    }
    let mut short: String = text.chars().take(MAX_TITLE_CHARS - 1).collect();
    short.push('…');
    short
}

fn text(args: &Value, key: &str) -> Result<Option<String>, ToolError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => {
            let value = value.trim();
            Ok((!value.is_empty()).then(|| value.to_owned()))
        }
        Some(_) => Err(invalid(format!("{key} must be text"))),
    }
}

/// Reads an optional position given in seconds. A number, or text holding one, is accepted.
fn seconds(args: &Value, key: &str) -> Result<Option<f64>, ToolError> {
    let value = match args.get(key) {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Number(number)) => number
            .as_f64()
            .ok_or_else(|| invalid(format!("{key} must be a number of seconds")))?,
        Some(Value::String(text)) => text
            .trim()
            .parse::<f64>()
            .map_err(|_| invalid(format!("{key} must be a number of seconds")))?,
        Some(_) => return Err(invalid(format!("{key} must be a number of seconds"))),
    };
    if !value.is_finite() || value < 0.0 {
        return Err(invalid(format!("{key} must be zero or more seconds")));
    }
    Ok(Some(value))
}

/// Adds the media fragment that opens the player at `start` and stops it at `end`.
fn timed(src: &str, start: Option<f64>, end: Option<f64>) -> String {
    let base = src.split('#').next().unwrap_or(src);
    let from = whole(start.unwrap_or(0.0));
    match end {
        Some(end) => format!("{base}#t={from},{}", whole(end)),
        None => format!("{base}#t={from}"),
    }
}

fn whole(seconds: f64) -> String {
    if seconds.fract().abs() < f64::EPSILON {
        format!("{seconds:.0}")
    } else {
        format!("{seconds:.3}")
    }
}

/// Sentence fragment for the tool result when the player opens at a chosen position.
fn positioned(src: &str) -> String {
    let Some((_, span)) = src.rsplit_once("#t=") else {
        return String::new();
    };
    let Some((start, rest)) = span.split_once(',') else {
        return format!(" It opens at {span} seconds.");
    };
    format!(" It opens at {start} seconds and stops at {rest} seconds.")
}

fn invalid(message: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::ToolInvalidInput, message)
}

/// One local file the protocol handler may stream to the player.
pub struct Stream {
    pub path: PathBuf,
    pub media_type: &'static str,
    pub len: u64,
}

/// Resolves the query of a `barrymedia` request (`?path=<encoded absolute path>`) to the file
/// to stream. Only absolute paths that point at an existing regular file are accepted.
pub fn resolve_query(query: Option<&str>) -> Result<Stream, ToolError> {
    let raw = query
        .unwrap_or_default()
        .split('&')
        .find_map(|pair| pair.strip_prefix("path="))
        .ok_or_else(|| invalid("no media file was requested"))?;
    let decoded =
        urlencoding::decode(raw).map_err(|_| invalid("the requested media path is malformed"))?;
    if !Path::new(decoded.as_ref()).is_absolute() {
        return Err(invalid("only an absolute file path can be played"));
    }
    let path = external(&decoded)?;
    let metadata = std::fs::metadata(&path).map_err(|error| {
        ToolError::new(
            ErrorCode::InvalidRequest,
            format!("the requested media file cannot be read: {error}"),
        )
    })?;
    if !metadata.is_file() {
        return Err(ToolError::new(
            ErrorCode::InvalidRequest,
            "the requested media path is not a file",
        ));
    }
    Ok(Stream {
        media_type: stream_type(&path),
        len: metadata.len(),
        path,
    })
}

fn stream_type(path: &Path) -> &'static str {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    match extension.as_deref() {
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("ogg" | "oga" | "opus") => "audio/ogg",
        Some("m4a" | "aac") => "audio/mp4",
        Some("flac") => "audio/flac",
        Some("amr") => "audio/amr",
        Some("wma") => "audio/x-ms-wma",
        Some("aiff" | "aif") => "audio/aiff",
        Some("mid" | "midi") => "audio/midi",
        Some("mp4" | "m4v") => "video/mp4",
        Some("webm") => "video/webm",
        Some("mov") => "video/quicktime",
        Some("mkv") => "video/x-matroska",
        Some("avi") => "video/x-msvideo",
        Some("wmv") => "video/x-ms-wmv",
        Some("flv") => "video/x-flv",
        Some("3gp") => "video/3gpp",
        Some("mpeg" | "mpg" | "mpe") => "video/mpeg",
        Some("ogv") => "video/ogg",
        _ => "application/octet-stream",
    }
}

/// Interprets a single `Range: bytes=...` header for a file of `len` bytes.
///
/// Returns `None` when the header is missing, malformed, asks for more than one range, or starts
/// past the end of the file; the caller then serves the whole file.
pub fn byte_range(len: u64, value: &str) -> Option<(u64, u64)> {
    if len == 0 {
        return None;
    }
    let spec = value.trim().strip_prefix("bytes=")?;
    if spec.contains(',') {
        return None;
    }
    let (start, end) = spec.split_once('-')?;
    let (start, end) = (start.trim(), end.trim());
    let last = len - 1;
    if start.is_empty() {
        // bytes=-N: the final N bytes.
        let suffix: u64 = end.parse().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = len.saturating_sub(suffix);
        return Some((start, last));
    }
    let start: u64 = start.parse().ok()?;
    if start > last {
        return None;
    }
    let end = if end.is_empty() {
        last
    } else {
        end.parse::<u64>().ok()?.min(last)
    };
    (end >= start).then_some((start, end))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{SCHEME, byte_range, local_src, positioned, preview, resolve_query, source};

    fn file(dir: &Path, name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn a_local_audio_file_gets_a_player_url() {
        let dir = tempfile::tempdir().unwrap();
        file(dir.path(), "voice.mp3", b"ID3\x04\x00\x00\x00\x00\x00\x00");
        let found = source(r#"{"path":"voice.mp3"}"#, Some(dir.path())).unwrap();
        assert_eq!(found.kind, "audio");
        assert_eq!(found.title, "voice.mp3");
        assert!(
            found
                .src
                .starts_with(&format!("http://{SCHEME}.localhost/media?path="))
                || found
                    .src
                    .starts_with(&format!("{SCHEME}://localhost/media?path="))
        );
        assert_eq!(found.path.unwrap(), dir.path().join("voice.mp3"));
    }

    #[test]
    fn bytes_decide_the_kind_and_the_extension_decides_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        file(dir.path(), "clip.txt", b"\x1A\x45\xDF\xA3rest");
        assert_eq!(
            source(r#"{"path":"clip.txt"}"#, Some(dir.path()))
                .unwrap()
                .kind,
            "video"
        );
        file(dir.path(), "sample.flac", b"plain text");
        assert_eq!(
            source(r#"{"path":"sample.flac"}"#, Some(dir.path()))
                .unwrap()
                .kind,
            "audio"
        );
        file(dir.path(), "notes.txt", b"plain text");
        assert!(source(r#"{"path":"notes.txt"}"#, Some(dir.path())).is_err());
        assert_eq!(
            source(r#"{"path":"notes.txt","kind":"audio"}"#, Some(dir.path()))
                .unwrap()
                .kind,
            "audio"
        );
    }

    #[test]
    fn a_relative_path_stays_in_the_project_but_a_full_path_plays_from_anywhere() {
        let dir = tempfile::tempdir().unwrap();
        assert!(source(r#"{"path":"../outside.mp3"}"#, Some(dir.path())).is_err());
        assert!(source(r#"{"path":"missing.mp3"}"#, Some(dir.path())).is_err());
        assert!(source(r#"{"path":"voice.mp3"}"#, None).is_err());

        let elsewhere = tempfile::tempdir().unwrap();
        let path = file(
            elsewhere.path(),
            "talk.mp3",
            b"ID3\x04\x00\x00\x00\x00\x00\x00",
        );
        let args = serde_json::json!({ "path": path.display().to_string() }).to_string();
        let found = source(&args, Some(dir.path())).unwrap();
        assert_eq!(found.kind, "audio");
        assert_eq!(found.path.unwrap(), path.clone());
        assert_eq!(found.src, local_src(&path));
    }

    #[test]
    fn a_start_and_end_position_becomes_a_media_fragment() {
        let found = source(r#"{"url":"https://example.com/show.mp4","start":90}"#, None).unwrap();
        assert_eq!(found.src, "https://example.com/show.mp4#t=90");

        let span = source(
            r#"{"url":"https://example.com/show.mp4#x=1","start":90.5,"end":120}"#,
            None,
        )
        .unwrap();
        assert_eq!(span.src, "https://example.com/show.mp4#t=90.500,120");

        let dir = tempfile::tempdir().unwrap();
        let path = file(dir.path(), "voice.mp3", b"ID3\x04\x00\x00\x00\x00\x00\x00");
        let args = serde_json::json!({
            "path": path.display().to_string(),
            "start": 0.0,
            "end": 5
        })
        .to_string();
        let local = source(&args, None).unwrap();
        assert_eq!(local.src, format!("{}#t=0,5", local_src(&path)));
        assert!(positioned(&local.src).contains("stops at 5"));
    }

    #[test]
    fn a_position_must_be_seconds_and_end_must_follow_start() {
        for bad in [
            r#"{"url":"https://example.com/a.mp3","start":-1}"#,
            r#"{"url":"https://example.com/a.mp3","start":"soon"}"#,
            r#"{"url":"https://example.com/a.mp3","start":true}"#,
            r#"{"url":"https://example.com/a.mp3","start":30,"end":30}"#,
        ] {
            assert!(source(bad, None).is_err(), "{bad}");
        }
        assert!(
            source(
                r#"{"url":"https://example.com/a.mp3","start":"12.5"}"#,
                None
            )
            .is_ok()
        );
        assert!(source(r#"{"url":"https://example.com/a.mp3","end":10}"#, None).is_ok());
    }

    #[test]
    fn without_a_project_an_absolute_path_still_plays() {
        let dir = tempfile::tempdir().unwrap();
        let path = file(dir.path(), "song.ogg", b"OggS....");
        let args = serde_json::json!({ "path": path.display().to_string() }).to_string();
        let found = source(&args, None).unwrap();
        assert_eq!(found.kind, "audio");
        assert_eq!(found.src, local_src(&path));
    }

    #[test]
    fn web_addresses_play_and_remember_their_kind() {
        let found = source(
            r#"{"url":"https://example.com/audio/Track%201.mp3?x=1"}"#,
            None,
        )
        .unwrap();
        assert_eq!(found.kind, "audio");
        assert_eq!(found.title, "Track 1.mp3");
        assert_eq!(found.src, "https://example.com/audio/Track%201.mp3?x=1");
        assert!(found.path.is_none());

        let plain = source(r#"{"url":"https://example.com/stream"}"#, None).unwrap();
        assert_eq!(plain.kind, "video");
        assert_eq!(plain.title, "stream");
        assert_eq!(
            source(
                r#"{"url":"https://example.com/stream","kind":"audio"}"#,
                None
            )
            .unwrap()
            .kind,
            "audio"
        );
    }

    #[test]
    fn unsafe_or_malformed_addresses_are_refused() {
        for bad in [
            r#"{"url":"file:///C:/clip.mp3"}"#,
            r#"{"url":"javascript:alert(1)"}"#,
            r#"{"url":"data:audio/mp3;base64,AAAA"}"#,
            r#"{"url":"ftp://example.com/clip.mp4"}"#,
            r#"{"url":"https://user:secret@example.com/clip.mp4"}"#,
            r#"{"url":"https:///clip.mp4"}"#,
            r#"{"url":"https://example.com/a b.mp4"}"#,
            r#"{"url":"https:\\example.com\clip.mp4"}"#,
            r#"{"path":"a.mp3","url":"https://example.com/a.mp3"}"#,
            r"{}",
            r"[]",
            "not json",
        ] {
            assert!(source(bad, None).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_bad_request_shows_the_reason_in_the_preview() {
        let shown = preview(r#"{"url":"ftp://example.com/a.mp3"}"#, None);
        assert!(shown.media.is_none());
        assert!(shown.note.unwrap().contains("http"));
    }

    #[test]
    fn the_stream_query_only_accepts_absolute_paths() {
        let dir = tempfile::tempdir().unwrap();
        let path = file(dir.path(), "film.mp4", b"\x00\x00\x00\x18ftypmp42");
        let encoded = urlencoding::encode(&path.to_string_lossy()).into_owned();
        let stream = resolve_query(Some(&format!("path={encoded}"))).unwrap();
        assert_eq!(stream.path, path);
        assert_eq!(stream.media_type, "video/mp4");
        assert_eq!(stream.len, 12);

        assert!(resolve_query(None).is_err());
        assert!(resolve_query(Some("path=relative.mp4")).is_err());
        assert!(resolve_query(Some("path=%E0%A4%A")).is_err());
        assert!(resolve_query(Some("path=Z%3A%5Cnowhere%5Cgone.mp3")).is_err());
    }

    #[test]
    fn byte_ranges_follow_the_http_rules() {
        assert_eq!(byte_range(100, "bytes=0-"), Some((0, 99)));
        assert_eq!(byte_range(100, "bytes=10-20"), Some((10, 20)));
        assert_eq!(byte_range(100, "bytes=90-500"), Some((90, 99)));
        assert_eq!(byte_range(100, "bytes=-10"), Some((90, 99)));
        assert_eq!(byte_range(100, "bytes=-500"), Some((0, 99)));
        assert_eq!(byte_range(100, "bytes=100-"), None);
        assert_eq!(byte_range(100, "bytes=20-10"), None);
        assert_eq!(byte_range(100, "bytes=0-1,5-6"), None);
        assert_eq!(byte_range(100, "items=0-1"), None);
        assert_eq!(byte_range(0, "bytes=0-"), None);
    }
}
