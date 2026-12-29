use crate::{
    ToolContext, exec,
    guard::{ToolError, resolve},
    number_arg, string_arg,
};
use serde_json::Value;
use std::{path::Path, time::Duration};

fn invalid(message: impl Into<String>) -> ToolError {
    ToolError::new(bh_types::ErrorCode::ToolInvalidInput, message)
}

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|v| v.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn input(
    context: &ToolContext<'_>,
    args: &Value,
    key: &str,
    audio: bool,
) -> Result<String, ToolError> {
    let path = resolve(context.root, &string_arg(args, key)?)?;
    crate::ignore_file::refuse(context.root, &path)?;
    if !path.is_file() {
        return Err(invalid("expected a local media file"));
    }
    validate_format(&path, audio)?;
    Ok(path.to_string_lossy().into_owned())
}

fn validate_format(path: &Path, audio: bool) -> Result<(), ToolError> {
    match (audio, extension(path).as_str()) {
        (true, "wav" | "ogg" | "flac" | "mp3") | (false, "png" | "jpg" | "jpeg" | "webp") => Ok(()),
        _ => Err(invalid(
            "supported formats are WAV, OGG, FLAC and MP3 for audio or PNG, JPEG and WebP for images",
        )),
    }
}

fn dimension(args: &Value, key: &str) -> Result<u64, ToolError> {
    number_arg(args, key)?
        .filter(|v| (1..=8192).contains(v))
        .ok_or_else(|| invalid(format!("{key} must be between 1 and 8192")))
}

fn seconds(args: &Value, key: &str) -> Result<String, ToolError> {
    let value = args[key]
        .as_f64()
        .filter(|v| v.is_finite() && (0.0..=86400.0).contains(v))
        .ok_or_else(|| invalid(format!("invalid {key}")))?;
    if key == "duration" && value == 0.0 {
        return Err(invalid("duration must be positive"));
    }
    Ok(value.to_string())
}

#[allow(clippy::too_many_lines)]
pub async fn run(name: &str, context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    let audio = name.starts_with("audio_");
    let source = input(context, args, "path", audio)?;
    let mut program = "ffmpeg";
    let mut command = vec![
        "-hide_banner",
        "-nostdin",
        "-nostats",
        "-loglevel",
        "info",
        "-filter_threads",
        "2",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect::<Vec<_>>();
    let allowed = if audio {
        "wav,ogg,flac,mp3"
    } else {
        "png_pipe,jpeg_pipe,webp_pipe"
    };
    let add_input = |command: &mut Vec<String>, path: String| {
        command.extend(
            [
                "-protocol_whitelist",
                "file",
                "-format_whitelist",
                allowed,
                "-threads",
                "2",
                "-i",
            ]
            .map(str::to_owned),
        );
        command.push(path);
    };
    add_input(&mut command, source.clone());
    let mut destination = None;
    match name {
        "audio_metadata" => {
            program = "ffprobe";
            command=["-v","error","-protocol_whitelist","file","-format_whitelist",allowed,"-select_streams","a","-show_entries","stream=codec_name,sample_rate,channels,channel_layout,duration,bit_rate:format=duration,size","-of","json",&source].map(str::to_owned).to_vec();
        }
        "audio_analyze" | "audio_spatial_test" => {
            command.extend(
                [
                    "-map",
                    "0:a:0",
                    "-af",
                    "silencedetect=n=-50dB:d=0.5,astats=metadata=0:reset=0",
                    "-f",
                    "null",
                    "-",
                ]
                .map(str::to_owned),
            );
        }
        "audio_compare" | "image_compare" => {
            add_input(&mut command, input(context, args, "other", audio)?);
            let filter = if audio {
                "[0:a:0][1:a:0]amix=inputs=2:duration=longest:weights='1 -1':normalize=0,astats=metadata=0:reset=0"
            } else {
                "[0:v:0][1:v:0]ssim"
            };
            command.extend(["-filter_complex", filter, "-f", "null", "-"].map(str::to_owned));
        }
        _ => {
            let path = resolve(context.root, &string_arg(args, "output")?)?;
            crate::ignore_file::refuse(context.root, &path)?;
            validate_format(&path, audio)?;
            if path.try_exists().map_err(|e| invalid(e.to_string()))? {
                return Err(invalid("output must be a new file"));
            }
            let parent = path
                .parent()
                .ok_or_else(|| invalid("output needs a parent directory"))?;
            let temp = tempfile::Builder::new()
                .prefix(".barry-media-")
                .suffix(&format!(".{}", extension(&path)))
                .tempfile_in(parent)
                .map_err(|e| invalid(format!("cannot stage output: {e}")))?;
            command.extend(
                [
                    "-map",
                    if audio { "0:a:0" } else { "0:v:0" },
                    "-map_metadata",
                    "-1",
                ]
                .map(str::to_owned),
            );
            if !audio {
                command.extend(["-frames:v", "1"].map(str::to_owned));
            }
            match name {
                "audio_trim" => command.extend([
                    "-ss".to_owned(),
                    seconds(args, "start")?,
                    "-t".to_owned(),
                    seconds(args, "duration")?,
                ]),
                "audio_normalize" => {
                    command.extend(["-af", "loudnorm=I=-16:TP=-1.5:LRA=11"].map(str::to_owned));
                }
                "image_crop" | "image_resize" => {
                    let w = dimension(args, "width")?;
                    let h = dimension(args, "height")?;
                    let filter = if name == "image_crop" {
                        let x = number_arg(args, "x")?.unwrap_or_default();
                        let y = number_arg(args, "y")?.unwrap_or_default();
                        if x > 65535 || y > 65535 {
                            return Err(invalid("invalid crop origin"));
                        }
                        format!("crop={w}:{h}:{x}:{y}:exact=1")
                    } else {
                        format!("scale={w}:{h}:flags=lanczos")
                    };
                    command.extend(["-vf".to_owned(), filter]);
                }
                "image_convert" | "audio_convert" => {}
                _ => return Err(invalid("unsupported media operation")),
            }
            command.extend(["-y".to_owned(), temp.path().to_string_lossy().into_owned()]);
            destination = Some((temp, path));
        }
    }
    let captured = exec::run(context, program, &command, &[], Duration::from_secs(120))
        .await
        .map_err(|error| match error {
            exec::Failure::Stopped => {
                ToolError::new(bh_types::ErrorCode::Cancelled, "media operation cancelled")
            }
            exec::Failure::TimedOut => ToolError::new(
                bh_types::ErrorCode::ToolTimeout,
                "media operation timed out",
            ),
            exec::Failure::Start(reason) => ToolError::new(
                bh_types::ErrorCode::ToolFailed,
                format!("cannot start {program}: {reason}"),
            ),
        })?;
    if captured.code != Some(0) {
        return Err(ToolError::new(
            bh_types::ErrorCode::ToolFailed,
            captured.text,
        ));
    }
    if let Some((temp, path)) = destination {
        let bytes = temp
            .as_file()
            .metadata()
            .map_err(|e| invalid(e.to_string()))?
            .len();
        if bytes == 0 {
            return Err(invalid("no media was produced"));
        }
        temp.persist_noclobber(&path)
            .map_err(|e| invalid(format!("cannot save media: {e}")))?;
        return Ok(format!(
            "Saved {bytes} bytes to {}",
            crate::relative(context.root, &path)
        ));
    }
    Ok(captured.text)
}

pub async fn listen(
    context: &ToolContext<'_>,
    args: &Value,
    transcribe: bool,
) -> Result<String, ToolError> {
    let path = input(context, args, "path", true)?;
    #[cfg(windows)]
    if transcribe && let Some(text) = crate::dictation::transcribe_file(context, &path).await? {
        return Ok(text);
    }
    let mut transcript = None;
    let (program, command) = if transcribe {
        let home = std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .ok_or_else(|| invalid("home directory unavailable"))?;
        let model = std::path::PathBuf::from(home).join(".cache/whisper/base.pt");
        if !model.is_file() {
            return Err(invalid(
                "install the spoken language in Settings > Dictation, or the local Whisper base model, before transcribing",
            ));
        }
        let temp = tempfile::tempdir().map_err(|e| invalid(e.to_string()))?;
        let output = temp.path().to_string_lossy().into_owned();
        let mut filename = temp.path().join(
            Path::new(&path)
                .file_name()
                .ok_or_else(|| invalid("invalid file name"))?,
        );
        filename.set_extension("txt");
        transcript = Some((temp, filename));
        (
            "whisper",
            vec![
                path,
                "--model".into(),
                model.to_string_lossy().into_owned(),
                "--output_dir".into(),
                output,
                "--output_format".into(),
                "txt".into(),
                "--verbose".into(),
                "False".into(),
                "--fp16".into(),
                "False".into(),
            ],
        )
    } else {
        (
            "ffplay",
            vec![
                "-nodisp".into(),
                "-autoexit".into(),
                "-v".into(),
                "error".into(),
                "-protocol_whitelist".into(),
                "file".into(),
                "-format_whitelist".into(),
                "wav,mp3,ogg,flac".into(),
                "-i".into(),
                path,
            ],
        )
    };
    let result = exec::run(
        context,
        program,
        &command,
        &[("PYTHONUTF8", "1")],
        Duration::from_secs(600),
    )
    .await
    .map_err(|e| match e {
        exec::Failure::Stopped => {
            ToolError::new(bh_types::ErrorCode::Cancelled, "audio operation cancelled")
        }
        exec::Failure::TimedOut => ToolError::new(
            bh_types::ErrorCode::ToolTimeout,
            "audio operation timed out",
        ),
        exec::Failure::Start(reason) => invalid(reason),
    })?;
    if result.code != Some(0) {
        return Err(ToolError::new(bh_types::ErrorCode::ToolFailed, result.text));
    }
    if let Some((_dir, file)) = transcript {
        let text = std::fs::read_to_string(file)
            .map_err(|e| invalid(format!("cannot read transcript: {e}")))?;
        return Ok(text);
    }
    Ok("Playback completed.".into())
}

#[cfg(not(windows))]
pub async fn record(_context: &ToolContext<'_>, _args: &Value) -> Result<String, ToolError> {
    Err(invalid("system audio capture requires Windows"))
}

#[cfg(windows)]
pub async fn record(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    let seconds = number_arg(args, "seconds")?
        .filter(|s| (1..=60).contains(s))
        .ok_or_else(|| invalid("recording length must be 1 to 60 seconds"))?;
    let output = resolve(context.root, &string_arg(args, "output")?)?;
    crate::ignore_file::refuse(context.root, &output)?;
    if extension(&output) != "wav" || output.exists() {
        return Err(invalid("choose a new project WAV file"));
    }
    let cancel = context.cancel.child_token();
    let _guard = cancel.clone().drop_guard();
    tokio::task::spawn_blocking(move || capture(&output, seconds, &cancel, None, ""))
        .await
        .map_err(|e| invalid(e.to_string()))?
}

#[cfg(windows)]
pub async fn dictate(
    stop: tokio_util::sync::CancellationToken,
    settings: bh_types::ipc::DictationSettings,
) -> Result<String, ToolError> {
    let temp = tempfile::tempdir().map_err(|e| invalid(e.to_string()))?;
    let output = temp.path().join("dictation.wav");
    let cancel = tokio_util::sync::CancellationToken::new();
    let _guard = cancel.clone().drop_guard();
    let recording = cancel.clone();
    let device = settings.microphone.clone();
    tokio::task::spawn_blocking(move || {
        capture(&output, settings.seconds, &recording, Some(&stop), &device)
    })
    .await
    .map_err(|e| invalid(e.to_string()))??;
    transcribe_recording(&temp, &settings, cancel).await
}

#[cfg(windows)]
pub async fn dictate_pcm(
    samples: Vec<u8>,
    settings: bh_types::ipc::DictationSettings,
) -> Result<String, ToolError> {
    let limit = settings.seconds.clamp(5, 120) * 32_000;
    if samples.len() < 3200 || !samples.len().is_multiple_of(2) || samples.len() as u64 > limit {
        return Err(invalid(
            "Record between 0.1 seconds and the configured dictation limit.",
        ));
    }
    let temp = tokio::task::spawn_blocking(move || {
        let temp = tempfile::tempdir().map_err(|error| invalid(error.to_string()))?;
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(temp.path().join("dictation.wav"), spec)
            .map_err(|error| invalid(error.to_string()))?;
        for pair in samples.as_chunks::<2>().0 {
            writer
                .write_sample(i16::from_le_bytes(*pair))
                .map_err(|error| invalid(error.to_string()))?;
        }
        writer
            .finalize()
            .map_err(|error| invalid(error.to_string()))?;
        Ok::<_, ToolError>(temp)
    })
    .await
    .map_err(|error| invalid(error.to_string()))??;
    let cancel = tokio_util::sync::CancellationToken::new();
    let _guard = cancel.clone().drop_guard();
    transcribe_recording(&temp, &settings, cancel).await
}

#[cfg(windows)]
async fn transcribe_recording(
    temp: &tempfile::TempDir,
    settings: &bh_types::ipc::DictationSettings,
    cancel: tokio_util::sync::CancellationToken,
) -> Result<String, ToolError> {
    let context = ToolContext {
        session: "dictation",
        scope: "dictation",
        root: temp.path(),
        shell: crate::Shell::Auto,
        cancel,
        output: None,
    };
    crate::dictation::transcribe(&context, settings).await
}

#[cfg(windows)]
fn capture(
    output: &Path,
    seconds: u64,
    cancel: &tokio_util::sync::CancellationToken,
    stop: Option<&tokio_util::sync::CancellationToken>,
    microphone: &str,
) -> Result<String, ToolError> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use std::sync::{Arc, Mutex};
    let host = cpal::default_host();
    let (device, config) = if stop.is_some() {
        let device = if microphone.is_empty() {
            host.default_input_device()
        } else {
            microphone
                .parse()
                .ok()
                .and_then(|id| host.device_by_id(&id))
        }
        .ok_or_else(|| {
            invalid("Microphone unavailable. Select another device in Dictation settings.")
        })?;
        let config = device
            .default_input_config()
            .map_err(|e| invalid(e.to_string()))?;
        (device, config)
    } else {
        let device = host
            .default_output_device()
            .ok_or_else(|| invalid("no default playback device"))?;
        let config = device
            .default_output_config()
            .map_err(|e| invalid(e.to_string()))?;
        (device, config)
    };
    let capacity =
        usize::try_from(u64::from(config.channels()) * u64::from(config.sample_rate()) * seconds)
            .ok()
            .filter(|n| *n <= 32 * 1024 * 1024)
            .ok_or_else(|| invalid("recording exceeds the memory limit for this output device"))?;
    let samples = Arc::new(Mutex::new(Vec::<i16>::with_capacity(capacity)));
    let buffer = samples.clone();
    let (sender, receiver) = std::sync::mpsc::channel();
    let on_error = move |e: cpal::Error| {
        let _ = sender.send(e.to_string());
    };
    let stream_config = config.config();
    macro_rules! build {
        ($t:ty) => {
            device.build_input_stream(
                stream_config,
                move |data: &[$t], _: &_| {
                    let mut target = buffer
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let space = capacity.saturating_sub(target.len());
                    target.extend(
                        data.iter()
                            .take(space)
                            .copied()
                            .map(<i16 as cpal::FromSample<$t>>::from_sample_),
                    );
                },
                on_error,
                None,
            )
        };
    }
    let stream = match config.sample_format() {
        cpal::SampleFormat::F32 => build!(f32),
        cpal::SampleFormat::I16 => build!(i16),
        cpal::SampleFormat::I32 => build!(i32),
        other => {
            return Err(invalid(format!(
                "unsupported playback sample format: {other}"
            )));
        }
    }
    .map_err(|e| invalid(e.to_string()))?;
    stream.play().map_err(|e| invalid(e.to_string()))?;
    let deadline = std::time::Instant::now() + Duration::from_secs(seconds);
    while std::time::Instant::now() < deadline
        && !stop.is_some_and(tokio_util::sync::CancellationToken::is_cancelled)
    {
        if cancel.is_cancelled() {
            return Err(ToolError::new(
                bh_types::ErrorCode::Cancelled,
                "recording cancelled",
            ));
        }
        match receiver.recv_timeout(Duration::from_millis(30)) {
            Ok(reason) => return Err(invalid(reason)),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return Err(invalid("audio stream disconnected"));
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
    drop(stream);
    let samples = samples
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if samples.is_empty() {
        return Err(invalid("the playback device delivered no samples"));
    }
    save_recording(output, &samples, &config, cancel)
}

#[cfg(windows)]
fn save_recording(
    output: &Path,
    samples: &[i16],
    config: &cpal::SupportedStreamConfig,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<String, ToolError> {
    let mut file = tempfile::NamedTempFile::new_in(
        output
            .parent()
            .ok_or_else(|| invalid("invalid output directory"))?,
    )
    .map_err(|e| invalid(e.to_string()))?;
    let spec = hound::WavSpec {
        channels: config.channels(),
        sample_rate: config.sample_rate(),
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::new(std::io::BufWriter::new(file.as_file_mut()), spec)
        .map_err(|e| invalid(e.to_string()))?;
    for &sample in samples {
        writer
            .write_sample(sample)
            .map_err(|e| invalid(e.to_string()))?;
    }
    writer.finalize().map_err(|e| invalid(e.to_string()))?;
    if cancel.is_cancelled() {
        return Err(ToolError::new(
            bh_types::ErrorCode::Cancelled,
            "recording cancelled",
        ));
    }
    file.persist_noclobber(output)
        .map_err(|e| invalid(e.to_string()))?;
    Ok(format!(
        "Saved {} samples at {} Hz to {}",
        samples.len(),
        config.sample_rate(),
        output.display()
    ))
}

#[cfg(all(test, windows))]
mod browser_audio_tests {
    #[tokio::test]
    async fn incomplete_or_oversized_samples_are_rejected_before_transcription() {
        let settings = bh_types::ipc::DictationSettings {
            seconds: 5,
            ..Default::default()
        };
        for length in [0, 3198, 3201, 160_002] {
            let result = super::dictate_pcm(vec![0; length], settings.clone()).await;
            assert!(result.unwrap_err().message.contains("dictation limit"));
        }
    }
}
