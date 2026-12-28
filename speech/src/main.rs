mod audio;
mod options;

use flate2::read::GzDecoder;
use options::Options;
use std::{fs::File, io::Read, path::Path, process::ExitCode};
use tinyasr::{Files, Models, Transcription, lid};

fn unpack(path: &Path) -> Result<Vec<u8>, String> {
    let file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut bytes = Vec::new();
    GzDecoder::new(std::io::BufReader::new(file))
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(bytes)
}

const MISSING_PACK: u8 = 3;

enum Failure {
    MissingPack(String),
    Other(String),
}

impl<T: Into<String>> From<T> for Failure {
    fn from(reason: T) -> Self {
        Self::Other(reason.into())
    }
}

fn detect(options: &Options, vad: &[u8], audio: &[f32]) -> Result<Option<String>, String> {
    let bytes = unpack(&options.models.join("tinylid.bin.gz"))?;
    let mut detector = lid::Model::from_bytes(&bytes)?;
    detector.set_vad(vad)?;
    detector.set_threads(options.threads);
    let candidates = if options.language == "any" {
        detector.languages().iter().map(String::as_str).collect()
    } else {
        options.languages()
    };
    Ok(detector
        .detect(audio, &candidates)
        .map(|(language, _)| language))
}

fn transcribe(options: &Options) -> Result<String, Failure> {
    let audio = audio::read(&options.input)?;
    let vad = unpack(&options.models.join("silero_vad.onnx.gz"))?;
    let language = if matches!(options.language.as_str(), "auto" | "any") {
        match detect(options, &vad, &audio)? {
            Some(language) => language,
            None => return Ok(String::new()),
        }
    } else {
        options.language.clone()
    };
    let pack = options
        .pack(&language)
        .ok_or_else(|| Failure::MissingPack(language.clone()))?;
    let asr = unpack(&options.models.join(format!("{pack}.tzf.gz")))?;
    let mut models = Models::load(Files {
        asr: &asr,
        vad: &vad,
    })?;
    drop(asr);
    models.set_threads(options.threads);
    let mut job = Transcription::new(&models, &language, options.beam)?;
    let hints: Vec<&str> = options.hints.iter().map(String::as_str).collect();
    job.set_context_phrases(&hints, 0.0);
    job.push(&audio);
    job.finish();
    let mut text = String::new();
    for word in job.flatten() {
        if !word.join && !text.is_empty() {
            text.push(' ');
        }
        text.push_str(&word.text);
    }
    Ok(text)
}

fn run() -> Result<(), Failure> {
    let options = Options::parse(std::env::args().skip(1))?;
    let text = transcribe(&options)?;
    std::fs::write(&options.output, text)
        .map_err(|e| format!("{}: {e}", options.output.display()))?;
    Ok(())
}

fn main() -> ExitCode {
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("{}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure::MissingPack(language)) => {
            eprintln!("barry-speech: no language pack given for {language}");
            ExitCode::from(MISSING_PACK)
        }
        Err(Failure::Other(reason)) => {
            eprintln!("barry-speech: {reason}");
            ExitCode::FAILURE
        }
    }
}
