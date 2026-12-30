use crate::{
    ToolContext,
    guard::{ToolError, resolve},
    optional_string, string_arg,
};
use bh_types::ErrorCode;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{BufReader, Read},
    path::PathBuf,
    time::UNIX_EPOCH,
};

const LIMIT: u64 = 8 * 1024 * 1024;

fn failed(error: impl std::fmt::Display) -> ToolError {
    ToolError::new(
        ErrorCode::ToolFailed,
        format!("cannot inspect file: {error}"),
    )
}

fn invalid(message: &str) -> ToolError {
    ToolError::new(ErrorCode::ToolInvalidInput, message)
}

pub fn run(name: &str, context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    let checked = |key| -> Result<PathBuf, ToolError> {
        let path = resolve(context.root, &string_arg(args, key)?)?;
        crate::ignore_file::refuse(context.root, &path)?;
        if !(path.is_file() || name == "file_info" && path.is_dir()) {
            return Err(invalid("expected a regular project file"));
        }
        Ok(path)
    };
    let path = checked("path")?;
    if name == "file_info" {
        let info = path.metadata().map_err(failed)?;
        return Ok(serde_json::json!({
            "type": if info.is_dir() {"directory"} else {"file"},
            "bytes": info.is_file().then_some(info.len()),
            "readonly": info.permissions().readonly(),
            "modified_unix_seconds":info.modified().ok().and_then(|time|time.duration_since(UNIX_EPOCH).ok()).map(|duration|duration.as_secs())
        }).to_string());
    }
    let file = File::open(path).map_err(failed)?;
    if name == "json_read" {
        let mut bytes = Vec::new();
        file.take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(failed)?;
        if bytes.len() as u64 > LIMIT {
            return Err(invalid("JSON exceeds 8 MiB"));
        }
        let value: Value =
            serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))
                .map_err(|error| invalid(&format!("invalid JSON: {error}")))?;
        let pointer = optional_string(args, "pointer")?.unwrap_or_default();
        let selected = value
            .pointer(&pointer)
            .ok_or_else(|| invalid("JSON pointer not found"))?;
        return Ok(selected.to_string());
    }
    let mut other = if name == "file_compare" {
        Some(File::open(checked("other")?).map_err(failed)?)
    } else {
        None
    };
    let mut reader = BufReader::new(file);
    let mut hash = Sha256::new();
    let mut offset = 0_u64;
    let mut buf = [0; 8192];
    let mut right = [0; 8192];
    loop {
        if context.cancel.is_cancelled() {
            return Err(ToolError::new(
                ErrorCode::Cancelled,
                "file inspection cancelled",
            ));
        }
        let n = reader.read(&mut buf).map_err(failed)?;
        if let Some(second) = other.as_mut() {
            let mut count = 0;
            while count < n.max(1) {
                let got = second.read(&mut right[count..n.max(1)]).map_err(failed)?;
                if got == 0 {
                    break;
                }
                count += got;
            }
            if buf[..n] != right[..count] {
                let mismatch = buf[..n]
                    .iter()
                    .zip(&right[..count])
                    .take_while(|(a, b)| a == b)
                    .count();
                return Ok(format!(
                    "different at byte offset {}",
                    offset + mismatch as u64
                ));
            }
            if n == 0 {
                return Ok(format!("identical ({offset} bytes)"));
            }
            offset += n as u64;
        } else {
            if n == 0 {
                use std::fmt::Write;
                let mut digest = String::with_capacity(64);
                for byte in hash.finalize() {
                    let _ = write!(digest, "{byte:02x}");
                }
                return Ok(digest);
            }
            hash.update(&buf[..n]);
        }
    }
}
