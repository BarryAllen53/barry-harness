use crate::{ToolContext, exec, guard::ToolError};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use bh_types::ipc::DictationSettings;
pub fn microphones() -> Result<Vec<(String, String)>, ToolError> {
    use cpal::traits::{DeviceTrait, HostTrait};
    Ok(cpal::default_host()
        .input_devices()
        .map_err(fail)?
        .filter_map(|device| {
            Some((
                device.id().ok()?.to_string(),
                device.description().ok()?.name().to_owned(),
            ))
        })
        .collect())
}

struct Asset {
    file: &'static str,
    url: &'static str,
    bytes: u64,
    hash: [u8; 32],
}
const ENGINE: Asset = Asset {
    file: "engine-b5907.zip",
    url: "https://github.com/ggml-org/whisper.cpp/releases/download/b5907/whisper-bin-x64.zip",
    bytes: 9_168_428,
    hash: [
        0xec, 0xca, 0x07, 0xb2, 0x77, 0xd9, 0x43, 0xe9, 0xb9, 0xf4, 0x71, 0x28, 0x56, 0xa1, 0x44,
        0xb8, 0x57, 0x27, 0x1a, 0x6b, 0x33, 0x31, 0x04, 0xe5, 0x11, 0xe1, 0x98, 0x8e, 0x80, 0xdb,
        0x58, 0x2b,
    ],
};
const MODEL: Asset = Asset {
    file: "ggml-large-v3-turbo-q5_0.bin",
    url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin",
    bytes: 574_041_195,
    hash: [
        0x39, 0x42, 0x21, 0x70, 0x9c, 0xd5, 0xad, 0x1f, 0x40, 0xc4, 0x6e, 0x60,
        0x31, 0xca, 0x61, 0xbc, 0xe8, 0x89, 0x31, 0xe6, 0xe0, 0x88, 0xc1, 0x88,
        0x29, 0x4c, 0x6d, 0x5a, 0x55, 0xff, 0xa7, 0xe2,
    ],
};
fn fail(e: impl std::fmt::Display) -> ToolError {
    ToolError::new(bh_types::ErrorCode::ToolFailed, format!("Dictation: {e}"))
}
fn directory() -> Result<PathBuf, ToolError> {
    std::env::var_os("LOCALAPPDATA")
        .map(|base| PathBuf::from(base).join("BarryHarness").join("speech"))
        .ok_or_else(|| fail("Local application storage is unavailable."))
}
fn verified(path: &Path, asset: &Asset) -> bool {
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
            Ok(0) => return <[u8; 32]>::from(hash.finalize()) == asset.hash,
            Ok(n) => hash.update(&block[..n]),
            Err(_) => return false,
        }
    }
}
async fn fetch(root: &Path, asset: &'static Asset) -> Result<(), ToolError> {
    let path = root.join(asset.file);
    let mut response = reqwest::Client::builder()
        .https_only(true)
        .timeout(Duration::from_mins(15))
        .build()
        .map_err(fail)?
        .get(asset.url)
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
        if size > asset.bytes {
            return Err(fail("Download exceeded its expected size."));
        }
        hash.update(&chunk);
        file.write_all(&chunk).map_err(fail)?;
    }
    if size != asset.bytes || <[u8; 32]>::from(hash.finalize()) != asset.hash {
        return Err(fail("Download verification failed. Retry setup."));
    }
    file.persist(path).map_err(fail)?;
    Ok(())
}
pub async fn speech_ready(install: bool) -> Result<bool, ToolError> {
    if !cfg!(target_arch = "x86_64") {
        return Err(fail("Local dictation requires a Windows x64 build."));
    }
    let root = directory()?;
    if install {
        std::fs::create_dir_all(&root).map_err(fail)?;
    }
    for asset in [&ENGINE, &MODEL] {
        let path = root.join(asset.file);
        if !tokio::task::spawn_blocking(move || verified(&path, asset))
            .await
            .map_err(fail)?
        {
            if !install {
                return Ok(false);
            }
            fetch(&root, asset).await?;
        }
    }
    Ok(true)
}
fn extract(root: &Path, temp: &Path) -> Result<PathBuf, ToolError> {
    let archive = std::fs::read(root.join(ENGINE.file)).map_err(fail)?;
    if <[u8; 32]>::from(Sha256::digest(&archive)) != ENGINE.hash {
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

fn filler(word: &str) -> bool {
    let token = word
        .trim_matches(|c: char| {
            matches!(
                c,
                ',' | '.' | '!' | '?' | '…' | ':' | ';' | '،' | '。' | '！' | '？'
            )
        })
        .to_lowercase();
    if matches!(
        token.as_str(),
        "uh" | "uhm" | "umm" | "ummm" | "ıı" | "ııh" | "eeh" | "えーと" | "えっと"
    ) {
        return true;
    }
    let mut chars = token.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    matches!(
        first,
        'a' | 'e' | 'ı' | 'ö' | 'ü' | 'u' | 'h' | 'm' | 'а' | 'э' | '嗯'
    ) && chars.clone().count() >= 2
        && chars.all(|c| c == first)
}
fn clean(text: &str, settings: &DictationSettings) -> String {
    let mut output = String::new();
    for word in text.split_whitespace() {
        if settings.remove_fillers && filler(word) {
            continue;
        }
        let word = if settings.punctuation {
            word
        } else {
            word.trim_end_matches([
                ',', '.', ':', ';', '?', '!', '。', '！', '？', '،', '؟', '।',
            ])
        };
        if word.is_empty() {
            continue;
        }
        if !output.is_empty()
            && !word.starts_with([',', '.', ':', ';', '?', '!', '。', '！', '？', '،'])
        {
            output.push(' ');
        }
        output.push_str(word);
    }
    if settings.punctuation
        && let Some(end) = output
            .chars()
            .last()
            .filter(|c| c.is_alphanumeric() && !c.is_numeric())
    {
        let mark = match end {
            '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}' => '。',
            '\u{0900}'..='\u{09ff}' => '।',
            _ => '.',
        };
        output.push(mark);
    }
    output
}
pub async fn transcribe(
    context: &ToolContext<'_>,
    settings: &DictationSettings,
) -> Result<String, ToolError> {
    let root = directory()?;
    let temp = context.root.to_owned();
    let model = root.join(MODEL.file);
    let program = tokio::task::spawn_blocking(move || extract(&root, &temp))
        .await
        .map_err(fail)??;
    let threads = std::thread::available_parallelism().map_or(2, |n| {
        n.get().min(if settings.threads == 0 {
            4
        } else {
            usize::from(settings.threads)
        })
    });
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
    let result = exec::run(
        context,
        program
            .to_str()
            .ok_or_else(|| fail("Invalid engine path."))?,
        &args,
        &[],
        Duration::from_mins(10),
    )
    .await
    .map_err(|error| match error {
        exec::Failure::Stopped => fail("Cancelled."),
        exec::Failure::TimedOut => fail("Transcription timed out."),
        exec::Failure::Start(reason) => fail(reason),
    })?;
    if result.code != Some(0) {
        return Err(fail("The local engine could not process the recording."));
    }
    let text = std::fs::read_to_string(context.root.join("dictation.wav.txt")).map_err(fail)?;
    Ok(clean(&text, settings))
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    #[ignore = "requires the local speech model and a reference WAV recording"]
    async fn transcribes_reference_recording_offline() {
        assert!(super::speech_ready(false).await.unwrap());
        let sample = std::env::var("BARRY_TEST_WAV").unwrap();
        let expected = std::env::var("BARRY_TEST_TRANSCRIPT").unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::fs::copy(sample, dir.path().join("dictation.wav")).unwrap();
        let ctx = crate::ToolContext {
            session: "voice-test",
            scope: "voice-test",
            root: dir.path(),
            shell: crate::Shell::Auto,
            cancel: tokio_util::sync::CancellationToken::new(),
            output: None,
        };
        let actual = super::transcribe(&ctx, &super::DictationSettings::default())
            .await
            .unwrap();
        assert_eq!(actual, expected);
    }
    #[test]
    fn settings_preserve_filler_words_when_disabled() {
        let settings = super::DictationSettings {
            remove_fillers: false,
            punctuation: false,
            ..super::DictationSettings::default()
        };
        assert_eq!(
            super::clean("Eeee, how are you?", &settings),
            "Eeee how are you"
        );
    }
    fn clean(text: &str) -> String {
        super::clean(text, &super::DictationSettings::default())
    }
    #[test]
    fn removes_isolated_fillers_without_damaging_words() {
        assert_eq!(
            clean("Eeee, merhaba aaaa bugün nasılsın?"),
            "merhaba bugün nasılsın?"
        );
        assert_eq!(clean("ııı... Eeee aaa"), "");
        assert_eq!(
            clean("Well, umm, check the README"),
            "Well, check the README."
        );
        assert_eq!(
            clean("Please keep aaa.txt and teammate."),
            "Please keep aaa.txt and teammate."
        );
        assert_eq!(clean("こんにちは世界"), "こんにちは世界。");
        assert_eq!(clean("كيف حالك؟"), "كيف حالك؟");
        assert_eq!(clean("La réunion est à 10:30"), "La réunion est à 10:30");
    }
}
