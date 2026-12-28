use super::{
    assets::{Asset, verified},
    fail, run,
};
use crate::{ToolContext, guard::ToolError};
use bh_types::ipc::DictationSettings;
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    sync::LazyLock,
};

const SUPPORT: [&str; 2] = ["silero_vad.onnx.gz", "tinylid.bin.gz"];
const MISSING_PACK: i32 = 3;

static MODELS: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../../speech/models.json")).unwrap_or_default()
});

pub(super) fn program() -> Option<PathBuf> {
    let path = std::env::current_exe()
        .ok()?
        .with_file_name("barry-speech.exe");
    path.is_file().then_some(path)
}

pub(super) fn folder(root: &Path) -> PathBuf {
    root.join("tinyasr")
}

fn code(language: &str) -> &str {
    if language == "nn" {
        "no-Nynorsk"
    } else {
        language
    }
}

pub(super) fn pack(language: &str) -> Option<&'static str> {
    let base = if language == "nn" { "no" } else { language };
    MODELS["languages"][base].as_str()
}

pub(super) fn packs() -> Vec<&'static str> {
    let mut packs: Vec<&str> = MODELS["languages"]
        .as_object()
        .into_iter()
        .flat_map(|languages| languages.values().filter_map(Value::as_str))
        .collect();
    packs.sort_unstable();
    packs.dedup();
    packs
}

fn asset(file: String) -> Option<Asset> {
    let entry = &MODELS["files"][&file];
    Some(Asset {
        url: format!(
            "https://huggingface.co/{}/resolve/{}/models/{file}",
            MODELS["repository"].as_str()?,
            MODELS["revision"].as_str()?
        )
        .into(),
        bytes: entry["bytes"].as_u64()?,
        hash: entry["sha256"].as_str()?.to_owned().into(),
        file: file.into(),
    })
}

pub(super) fn assets(pack: &str) -> Vec<Asset> {
    SUPPORT
        .iter()
        .map(|file| (*file).to_owned())
        .chain([format!("{pack}.tzf.gz")])
        .filter_map(asset)
        .collect()
}

pub(super) fn installed(root: &Path) -> Vec<&'static str> {
    let folder = folder(root);
    let present = |file: String| {
        asset(file).is_some_and(|asset| verified(&folder.join(asset.file.as_ref()), &asset))
    };
    if !SUPPORT.iter().all(|file| present((*file).to_owned())) {
        return Vec::new();
    }
    packs()
        .into_iter()
        .filter(|pack| present(format!("{pack}.tzf.gz")))
        .collect()
}

pub(super) async fn transcribe(
    context: &ToolContext<'_>,
    settings: &DictationSettings,
    root: &Path,
    program: &Path,
    packs: &[&str],
    threads: usize,
) -> Result<Option<String>, ToolError> {
    let args = [
        "--models",
        &folder(root).to_string_lossy(),
        "--packs",
        &packs.join(","),
        "--language",
        code(&settings.language),
        "--input",
        "dictation.wav",
        "--output",
        "dictation.txt",
        "--threads",
        &threads.to_string(),
        "--beam",
        &settings.beam.to_string(),
        "--hints",
        &settings.vocabulary,
    ]
    .map(str::to_owned);
    match run(context, program, &args).await? {
        Some(0) => std::fs::read_to_string(context.root.join("dictation.txt"))
            .map(Some)
            .map_err(fail),
        Some(MISSING_PACK) => Ok(None),
        _ => Err(fail("The local engine could not process the recording.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_language_pack_can_be_downloaded_and_verified() {
        let packs = packs();
        assert!(packs.contains(&"tr-az"));
        for pack in packs {
            let assets = assets(pack);
            assert_eq!(assets.len(), 3, "{pack}");
            assert!(assets.iter().all(|a| a.hash.len() == 64 && a.bytes > 0));
        }
        assert_eq!(pack("en"), Some("en-ru-uk"));
        assert_eq!(pack("nn"), pack("no"));
        assert_eq!(pack("ca"), None);
    }

    #[test]
    fn damaged_or_partial_downloads_are_not_offered() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(folder(dir.path())).unwrap();
        for asset in assets("tr-az") {
            std::fs::write(folder(dir.path()).join(asset.file.as_ref()), b"damaged").unwrap();
        }
        assert_eq!(installed(dir.path()), [] as [&str; 0]);
    }
}
