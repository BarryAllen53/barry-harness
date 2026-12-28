mod assets;
mod tinyasr;
mod whisper;

use crate::{ToolContext, exec, guard::ToolError};
use assets::{Asset, fetch, verified};
use bh_types::ipc::{DICTATION_LANGUAGES, DictationSettings};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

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

#[derive(Debug, PartialEq, Eq)]
enum Engine {
    TinyAsr(Vec<&'static str>),
    Whisper,
}

pub struct SpeechStatus {
    pub ready: bool,
    pub installable: bool,
    pub message: String,
}

fn fail(e: impl std::fmt::Display) -> ToolError {
    ToolError::new(bh_types::ErrorCode::ToolFailed, format!("Dictation: {e}"))
}

fn directory() -> Result<PathBuf, ToolError> {
    std::env::var_os("LOCALAPPDATA")
        .map(|base| PathBuf::from(base).join("BarryHarness").join("speech"))
        .ok_or_else(|| fail("Local application storage is unavailable."))
}

fn select(
    language: &str,
    packs: &[&'static str],
    whisper: impl FnOnce() -> bool,
) -> Option<Engine> {
    let usable: Vec<&'static str> = if language == "auto" {
        packs.to_vec()
    } else {
        let wanted = tinyasr::pack(language);
        packs
            .iter()
            .copied()
            .filter(|pack| Some(*pack) == wanted)
            .collect()
    };
    if usable.is_empty() {
        whisper().then_some(Engine::Whisper)
    } else {
        Some(Engine::TinyAsr(usable))
    }
}

fn installed_packs(root: &Path) -> Vec<&'static str> {
    if tinyasr::program().is_some() {
        tinyasr::installed(root)
    } else {
        Vec::new()
    }
}

fn wanted_assets(root: &Path, language: &str) -> (PathBuf, Vec<Asset>) {
    match tinyasr::pack(language).filter(|_| tinyasr::program().is_some()) {
        Some(pack) => (tinyasr::folder(root), tinyasr::assets(pack)),
        None => (root.to_owned(), vec![whisper::ENGINE, whisper::MODEL]),
    }
}

fn labels(packs: &[&str]) -> String {
    DICTATION_LANGUAGES
        .iter()
        .filter(|(code, _)| tinyasr::pack(code).is_some_and(|pack| packs.contains(&pack)))
        .map(|(_, label)| *label)
        .collect::<Vec<_>>()
        .join(", ")
}

fn status(root: &Path, language: &str) -> SpeechStatus {
    let packs = installed_packs(root);
    let engine = select(language, &packs, || whisper::installed(root));
    let ready = engine.is_some();
    if language == "auto" {
        let message = match engine {
            Some(Engine::TinyAsr(packs)) => format!(
                "Ready for offline dictation. Automatic detection chooses among: {}.",
                labels(&packs)
            ),
            Some(Engine::Whisper) => {
                "Ready for offline dictation with Whisper. Choose your language to install the faster TinyASR engine.".into()
            }
            None => "Choose your spoken language to install its speech files. Automatic detection then works among the installed languages.".into(),
        };
        return SpeechStatus {
            ready,
            installable: false,
            message,
        };
    }
    let label = DICTATION_LANGUAGES
        .iter()
        .find(|(code, _)| *code == language)
        .map_or(language, |(_, label)| *label);
    if let Some(Engine::TinyAsr(_)) = engine {
        return SpeechStatus {
            ready,
            installable: false,
            message: format!("Ready for offline dictation in {label} with TinyASR."),
        };
    }
    let (folder, assets) = wanted_assets(root, language);
    let bytes: u64 = assets
        .iter()
        .filter(|asset| !verified(&folder.join(asset.file.as_ref()), asset))
        .map(|asset| asset.bytes)
        .sum();
    let megabytes = bytes.div_ceil(1_000_000);
    let message = match (ready, bytes) {
        (true, 0) => format!("Ready for offline dictation in {label} with Whisper."),
        (true, _) => format!(
            "Ready for offline dictation in {label} with Whisper. Install TinyASR ({megabytes} MB) for faster results."
        ),
        (false, _) => {
            format!("Install the {label} speech files ({megabytes} MB) to enable dictation.")
        }
    };
    SpeechStatus {
        ready,
        installable: bytes > 0,
        message,
    }
}

pub async fn speech_status(language: &str) -> Result<SpeechStatus, ToolError> {
    if !cfg!(target_arch = "x86_64") {
        return Err(fail("Local dictation requires a Windows x64 build."));
    }
    let root = directory()?;
    let language = language.to_owned();
    tokio::task::spawn_blocking(move || status(&root, &language))
        .await
        .map_err(fail)
}

pub async fn speech_install(language: &str) -> Result<SpeechStatus, ToolError> {
    if language != "auto" && cfg!(target_arch = "x86_64") {
        let (folder, assets) = wanted_assets(&directory()?, language);
        std::fs::create_dir_all(&folder).map_err(fail)?;
        for asset in assets {
            let path = folder.join(asset.file.as_ref());
            let expected = asset.clone();
            if !tokio::task::spawn_blocking(move || verified(&path, &expected))
                .await
                .map_err(fail)?
            {
                fetch(&folder, &asset).await?;
            }
        }
    }
    speech_status(language).await
}

async fn run(
    context: &ToolContext<'_>,
    program: &Path,
    args: &[String],
) -> Result<Option<i32>, ToolError> {
    let program = program
        .to_str()
        .ok_or_else(|| fail("Invalid engine path."))?;
    exec::run(context, program, args, &[], Duration::from_mins(10))
        .await
        .map(|result| result.code)
        .map_err(|error| match error {
            exec::Failure::Stopped => fail("Cancelled."),
            exec::Failure::TimedOut => fail("Transcription timed out."),
            exec::Failure::Start(reason) => fail(reason),
        })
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
fn threads(settings: &DictationSettings) -> usize {
    std::thread::available_parallelism().map_or(2, |n| {
        n.get().min(if settings.threads == 0 {
            4
        } else {
            usize::from(settings.threads)
        })
    })
}

pub async fn transcribe(
    context: &ToolContext<'_>,
    settings: &DictationSettings,
) -> Result<String, ToolError> {
    let root = directory()?;
    let language = settings.language.clone();
    let folder = root.clone();
    let engine = tokio::task::spawn_blocking(move || {
        select(&language, &installed_packs(&folder), || {
            whisper::installed(&folder)
        })
    })
    .await
    .map_err(fail)?;
    let threads = threads(settings);
    let text = match (engine, tinyasr::program()) {
        (Some(Engine::TinyAsr(packs)), Some(program)) => {
            tinyasr::transcribe(context, settings, &root, &program, &packs, threads)
                .await?
                .ok_or_else(|| fail("The spoken language is not installed."))?
        }
        (Some(Engine::Whisper), _) => whisper::transcribe(context, settings, root, threads).await?,
        _ => {
            return Err(fail(
                "Install the speech files in Settings > Dictation first.",
            ));
        }
    };
    Ok(clean(&text, settings))
}

pub async fn transcribe_file(
    context: &ToolContext<'_>,
    path: &str,
) -> Result<Option<String>, ToolError> {
    let root = directory()?;
    let Some(program) = tinyasr::program() else {
        return Ok(None);
    };
    let folder = root.clone();
    let packs = tokio::task::spawn_blocking(move || tinyasr::installed(&folder))
        .await
        .map_err(fail)?;
    if packs.is_empty() {
        return Ok(None);
    }
    let temp = tempfile::tempdir().map_err(fail)?;
    let args = [
        "-v",
        "error",
        "-nostdin",
        "-protocol_whitelist",
        "file",
        "-i",
        path,
        "-vn",
        "-ar",
        "16000",
        "-ac",
        "1",
        "-c:a",
        "pcm_s16le",
        &temp.path().join("dictation.wav").to_string_lossy(),
    ]
    .map(str::to_owned);
    if run(context, Path::new("ffmpeg"), &args).await? != Some(0) {
        return Err(fail("FFmpeg could not read the recording."));
    }
    let inner = ToolContext {
        session: context.session,
        scope: context.scope,
        root: temp.path(),
        shell: context.shell,
        cancel: context.cancel.clone(),
        output: None,
    };
    let settings = DictationSettings {
        language: "any".into(),
        ..DictationSettings::default()
    };
    tinyasr::transcribe(
        &inner,
        &settings,
        &root,
        &program,
        &packs,
        threads(&settings),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::{Engine, select};

    #[test]
    fn tinyasr_is_preferred_and_whisper_covers_the_rest() {
        let tiny = |packs: &[&'static str]| Some(Engine::TinyAsr(packs.to_vec()));
        let both = ["en-ru-uk", "tr-az"];
        assert_eq!(select("tr", &both, || true), tiny(&["tr-az"]));
        assert_eq!(select("auto", &both, || true), tiny(&both));
        assert_eq!(select("ca", &both, || true), Some(Engine::Whisper));
        assert_eq!(select("ca", &both, || false), None);
        assert_eq!(select("tr", &[], || true), Some(Engine::Whisper));
        assert_eq!(select("auto", &[], || true), Some(Engine::Whisper));
        assert_eq!(select("de", &both, || false), None);
    }

    #[tokio::test]
    #[ignore = "downloads speech files and requires barry-speech, FFmpeg and a reference WAV recording"]
    async fn transcribes_reference_recording_offline() {
        let sample = std::env::var("BARRY_TEST_WAV").unwrap();
        let expected = std::env::var("BARRY_TEST_TRANSCRIPT").unwrap();
        let language = std::env::var("BARRY_TEST_LANGUAGE").unwrap();
        let status = super::speech_install(&language).await.unwrap();
        assert!(status.ready && !status.installable, "{}", status.message);
        let dir = tempfile::tempdir().unwrap();
        std::fs::copy(&sample, dir.path().join("dictation.wav")).unwrap();
        let ctx = crate::ToolContext {
            session: "voice-test",
            scope: "voice-test",
            root: dir.path(),
            shell: crate::Shell::Auto,
            cancel: tokio_util::sync::CancellationToken::new(),
            output: None,
        };
        for language in [language, "auto".into()] {
            let settings = super::DictationSettings {
                language,
                ..super::DictationSettings::default()
            };
            assert_eq!(super::transcribe(&ctx, &settings).await.unwrap(), expected);
        }
        let file = super::transcribe_file(&ctx, &sample).await.unwrap();
        assert_eq!(file.unwrap(), expected);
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
