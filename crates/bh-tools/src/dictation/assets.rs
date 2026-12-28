use super::fail;
use crate::guard::ToolError;
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    fmt::Write as _,
    fs::File,
    io::{Read, Write},
    path::Path,
};

#[derive(Clone)]
pub(super) struct Asset {
    pub file: Cow<'static, str>,
    pub url: Cow<'static, str>,
    pub bytes: u64,
    pub hash: Cow<'static, str>,
}

pub(super) fn hex(digest: &[u8]) -> String {
    digest.iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

pub(super) fn verified(path: &Path, asset: &Asset) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    if !file
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() == asset.bytes)
    {
        return false;
    }
    let mut hash = Sha256::new();
    let mut block = vec![0u8; 65536];
    loop {
        match file.read(&mut block) {
            Ok(0) => return hex(&hash.finalize()) == asset.hash,
            Ok(n) => hash.update(&block[..n]),
            Err(_) => return false,
        }
    }
}
pub(super) async fn fetch(root: &Path, asset: &Asset) -> Result<(), ToolError> {
    let path = root.join(asset.file.as_ref());
    let mut response = reqwest::Client::builder()
        .https_only(true)
        .build()
        .map_err(fail)?
        .get(asset.url.as_ref())
        .send()
        .await
        .map_err(fail)?
        .error_for_status()
        .map_err(fail)?;
    let mut file = tempfile::NamedTempFile::new_in(root).map_err(fail)?;
    let mut size = 0u64;
    let mut hash = Sha256::new();
    while let Some(chunk) = response.chunk().await.map_err(fail)? {
        size = size.saturating_add(chunk.len() as u64);
        hash.update(&chunk);
        file.write_all(&chunk).map_err(fail)?;
    }
    if size != asset.bytes || hex(&hash.finalize()) != asset.hash {
        return Err(fail("Download verification failed. Retry setup."));
    }
    file.persist(path).map_err(fail)?;
    Ok(())
}
