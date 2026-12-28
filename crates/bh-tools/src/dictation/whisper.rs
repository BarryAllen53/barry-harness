use super::{
    assets::{Asset, hex, verified},
    fail, run,
};
use crate::{ToolContext, guard::ToolError};
use bh_types::ipc::DictationSettings;
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    fs::File,
    path::{Path, PathBuf},
};

pub(super) const ENGINE: Asset = Asset {
    file: Cow::Borrowed("engine-b5907.zip"),
    url: Cow::Borrowed(
        "https://github.com/ggml-org/whisper.cpp/releases/download/b5907/whisper-bin-x64.zip",
    ),
    bytes: 9_168_428,
    hash: Cow::Borrowed("ecca07b277d943e9b9f4712856a144b857271a6b333104e511e1988e80db582b"),
};
pub(super) const MODEL: Asset = Asset {
    file: Cow::Borrowed("ggml-large-v3-turbo-q5_0.bin"),
    url: Cow::Borrowed(
        "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin",
    ),
    bytes: 574_041_195,
    hash: Cow::Borrowed("394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2"),
};

pub(super) fn installed(root: &Path) -> bool {
    [&ENGINE, &MODEL]
        .iter()
        .all(|asset| verified(&root.join(asset.file.as_ref()), asset))
}

fn extract(root: &Path, temp: &Path) -> Result<PathBuf, ToolError> {
    let archive = std::fs::read(root.join(ENGINE.file.as_ref())).map_err(fail)?;
    if hex(&Sha256::digest(&archive)) != ENGINE.hash {
        return Err(fail("Engine verification failed."));
    }
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(archive)).map_err(fail)?;
    for index in 0..zip.len() {
        let mut entry = zip.by_index(index).map_err(fail)?;
        let filename = entry.name().map_err(fail)?;
        let Some(name) = filename.strip_prefix("Release/") else {
            continue;
        };
        if name.contains(['/', '\\'])
            || !(name == "whisper-cli.exe"
                || name == "whisper.dll"
                || name.starts_with("ggml")
                    && Path::new(name)
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("dll")))
        {
            continue;
        }
        let mut file = File::create_new(temp.join(name)).map_err(fail)?;
        std::io::copy(&mut entry, &mut file).map_err(fail)?;
    }
    Ok(temp.join("whisper-cli.exe"))
}

pub(super) async fn transcribe(
    context: &ToolContext<'_>,
    settings: &DictationSettings,
    root: PathBuf,
    threads: usize,
) -> Result<String, ToolError> {
    let temp = context.root.to_owned();
    let model = root.join(MODEL.file.as_ref());
    let program = tokio::task::spawn_blocking(move || extract(&root, &temp))
        .await
        .map_err(fail)??;
    let mut args = vec![
        "-ng".into(),
        "-t".into(),
        threads.to_string(),
        "-l".into(),
        settings.language.clone(),
        "-bs".into(),
        settings.beam.to_string(),
        "-m".into(),
        model.to_string_lossy().into_owned(),
        "-f".into(),
        "dictation.wav".into(),
        "-otxt".into(),
        "-nt".into(),
        "-sns".into(),
    ];
    if !settings.vocabulary.trim().is_empty() {
        args.extend(["--prompt".into(), settings.vocabulary.clone()]);
    }
    if run(context, &program, &args).await? != Some(0) {
        return Err(fail("The local engine could not process the recording."));
    }
    std::fs::read_to_string(context.root.join("dictation.wav.txt")).map_err(fail)
}
