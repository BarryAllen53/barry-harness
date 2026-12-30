use std::{
    fs::File,
    io::BufWriter,
    path::PathBuf,
    time::{Duration, Instant},
};

use base64::Engine as _;
use image::{Delay, DynamicImage, Frame, codecs::gif::GifEncoder, imageops::FilterType};
use serde_json::{Value, json};

use super::{
    Entry, Outcome, Run, ToolContext, change, count, existing, extension, failed, invalid,
    launch::{capture, plain_name, words},
    size, tool,
};
use crate::{flag_arg, guard::ToolError, optional_string, string_arg};

const LONGEST_GIF: usize = 30;
const WIDEST_GIF: u32 = 960;

pub(super) const TOOLS: &[Entry] = &[
    tool!(Ask "computer_inspect" "record", "Record the screen for some seconds into a new GIF, or an MP4 when ffmpeg is installed.", "to* s New .gif or .mp4 file; seconds i Length, default 5, at most 30 for GIF and 600 for MP4; per_second i Pictures per second, default 5 for GIF and 15 for MP4; display i Monitor number, default the main one; region o Part of the monitor with x, y, width and height, GIF only", Run::Live),
    tool!(Read "image_transform" "text", "Read the text in a picture with the Windows text reader, in the languages Windows has installed.", "path* s Picture file; language s Language tag such as en or tr, default the languages of the user; places b Also give the pixel place of each line", Run::Live),
];

pub(super) async fn run(name: &str, context: &ToolContext<'_>, args: &Value) -> Outcome {
    if name == "image_transform_text" {
        return read_picture(context, args).await;
    }
    let to = PathBuf::from(string_arg(args, "to")?);
    match extension(&to).as_str() {
        "gif" => {
            let path = change::fresh(context, args, false)?;
            let cancel = context.cancel.clone();
            let wanted = args.clone();
            let place = path.clone();
            let done = tokio::task::spawn_blocking(move || record_gif(&place, &wanted, &cancel))
                .await
                .unwrap_or_else(|error| Err(failed(error.to_string())));
            finished(context, &path, done)
        }
        "mp4" => {
            if !cfg!(windows) || !crate::which("ffmpeg") {
                return Err(failed(
                    "MP4 needs ffmpeg in PATH on Windows; record a .gif instead",
                ));
            }
            if args["region"].is_object() || args["display"].is_u64() {
                return Err(invalid(
                    "an MP4 always shows the whole desktop; use a .gif for a part of it",
                ));
            }
            let path = change::fresh(context, args, false)?;
            let length = count(args, "seconds", 5)?.clamp(1, 600);
            let rate = count(args, "per_second", 15)?.clamp(1, 30).to_string();
            let place = crate::guard::plain(&path).display().to_string();
            let command = words(&[
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "gdigrab",
                "-framerate",
                &rate,
                "-t",
                &length.to_string(),
                "-i",
                "desktop",
                "-vf",
                "crop=trunc(iw/2)*2:trunc(ih/2)*2",
                "-pix_fmt",
                "yuv420p",
                "-n",
                &place,
            ]);
            let done = super::launch::text(context, "ffmpeg", &command, length as u64 + 60)
                .await
                .map(|_| format!("{length} seconds"));
            finished(context, &path, done)
        }
        _ => Err(invalid("to must end in .gif or .mp4")),
    }
}

fn finished(context: &ToolContext<'_>, path: &std::path::Path, done: Outcome) -> Outcome {
    match done {
        Ok(about) => Ok(format!(
            "Wrote {} with {about}, {}",
            super::name_of(context, path),
            size(path.metadata().map_or(0, |about| about.len()))
        )),
        Err(error) => {
            let _ = std::fs::remove_file(path);
            Err(error)
        }
    }
}

fn record_gif(
    path: &std::path::Path,
    args: &Value,
    cancel: &tokio_util::sync::CancellationToken,
) -> Outcome {
    let wrong = |error: image::ImageError| failed(error.to_string());
    let length = count(args, "seconds", 5)?.clamp(1, LONGEST_GIF);
    let rate = u32::try_from(count(args, "per_second", 5)?.clamp(1, 10)).unwrap_or(5);
    let pause = Duration::from_secs(1) / rate;
    let mut wanted = serde_json::Map::new();
    for key in ["display", "region"] {
        if !args[key].is_null() {
            wanted.insert(key.to_owned(), args[key].clone());
        }
    }
    let wanted = Value::Object(wanted);
    let file = File::create_new(path).map_err(|error| failed(error.to_string()))?;
    let mut encoder = GifEncoder::new_with_speed(BufWriter::new(file), 20);
    encoder
        .set_repeat(image::codecs::gif::Repeat::Infinite)
        .map_err(wrong)?;
    let started = Instant::now();
    let mut last: Option<(image::RgbaImage, Instant)> = None;
    let mut frames = 0;
    let mut write = |picture: image::RgbaImage, shown: Duration| {
        frames += 1;
        let delay = Delay::from_saturating_duration(shown);
        encoder
            .encode_frame(Frame::from_parts(picture, 0, 0, delay))
            .map_err(wrong)
    };
    while started.elapsed().as_secs() < length as u64 {
        if cancel.is_cancelled() {
            return Err(super::cancelled());
        }
        let at = Instant::now();
        let (picture, ..) = crate::screen::screen_capture(&wanted)?;
        let picture = DynamicImage::ImageRgba8(picture);
        let picture = if picture.width() > WIDEST_GIF {
            picture.resize(WIDEST_GIF, u32::MAX, FilterType::Triangle)
        } else {
            picture
        };
        if let Some((before, since)) = last.replace((picture.into_rgba8(), at)) {
            write(before, at - since)?;
        }
        std::thread::sleep(pause.saturating_sub(at.elapsed()));
    }
    if let Some((picture, _)) = last {
        write(picture, pause)?;
    }
    Ok(format!("{frames} pictures over {length} seconds"))
}

const READER: &str = r"
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$null=[Windows.Storage.StorageFile,Windows.Storage,ContentType=WindowsRuntime]
$null=[Windows.Media.Ocr.OcrEngine,Windows.Foundation,ContentType=WindowsRuntime]
$null=[Windows.Graphics.Imaging.BitmapDecoder,Windows.Graphics,ContentType=WindowsRuntime]
$null=[Windows.Globalization.Language,Windows.Foundation,ContentType=WindowsRuntime]
$task=([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object {$_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1'})[0]
function Get-Answer($work,$kind){$t=$task.MakeGenericMethod($kind).Invoke($null,@($work)); $null=$t.Wait(-1); $t.Result}
$known=@([Windows.Media.Ocr.OcrEngine]::AvailableRecognizerLanguages | ForEach-Object {$_.LanguageTag})
if($language){$engine=[Windows.Media.Ocr.OcrEngine]::TryCreateFromLanguage([Windows.Globalization.Language]::new($language))}else{$engine=[Windows.Media.Ocr.OcrEngine]::TryCreateFromUserProfileLanguages()}
if(-not $engine){[pscustomobject]@{known=$known} | ConvertTo-Json -Compress; exit}
$file=Get-Answer ([Windows.Storage.StorageFile]::GetFileFromPathAsync($path)) ([Windows.Storage.StorageFile])
$stream=Get-Answer ($file.OpenAsync([Windows.Storage.FileAccessMode]::Read)) ([Windows.Storage.Streams.IRandomAccessStream])
$decoder=Get-Answer ([Windows.Graphics.Imaging.BitmapDecoder]::CreateAsync($stream)) ([Windows.Graphics.Imaging.BitmapDecoder])
$bitmap=Get-Answer ($decoder.GetSoftwareBitmapAsync()) ([Windows.Graphics.Imaging.SoftwareBitmap])
$result=Get-Answer ($engine.RecognizeAsync($bitmap)) ([Windows.Media.Ocr.OcrResult])
$lines=@($result.Lines | ForEach-Object {
    $boxes=@($_.Words | ForEach-Object {$_.BoundingRect})
    $x=($boxes | ForEach-Object {$_.X} | Measure-Object -Minimum).Minimum
    $y=($boxes | ForEach-Object {$_.Y} | Measure-Object -Minimum).Minimum
    $r=($boxes | ForEach-Object {$_.X+$_.Width} | Measure-Object -Maximum).Maximum
    $b=($boxes | ForEach-Object {$_.Y+$_.Height} | Measure-Object -Maximum).Maximum
    [pscustomobject]@{text=$_.Text;place=@([int]$x,[int]$y,[int]$r,[int]$b)}
})
[pscustomobject]@{language=$engine.RecognizerLanguage.LanguageTag;known=$known;lines=$lines} | ConvertTo-Json -Compress -Depth 5
";

async fn read_picture(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let system = std::env::var_os("SystemRoot").filter(|_| cfg!(windows));
    let system = system.ok_or_else(|| failed("reading text from pictures needs Windows"))?;
    let path = existing(context, args, "path")?;
    let holder = tempfile::tempdir().map_err(|error| failed(error.to_string()))?;
    let copy = holder.path().join("picture.png");
    let wrong = |error: image::ImageError| invalid(format!("the picture cannot be read: {error}"));
    let picture = image::ImageReader::open(&path)
        .and_then(image::ImageReader::with_guessed_format)
        .map_err(|error| failed(error.to_string()))?
        .decode()
        .map_err(wrong)?;
    let scale = if picture.width().max(picture.height()) < 1_000 {
        2
    } else {
        1
    };
    let picture = if scale == 2 {
        picture.resize(
            picture.width() * 2,
            picture.height() * 2,
            FilterType::CatmullRom,
        )
    } else {
        picture
    };
    if picture.width().max(picture.height()) > 10_000 {
        return Err(invalid(
            "the picture is larger than 10000 pixels; crop it first",
        ));
    }
    DynamicImage::ImageRgb8(picture.into_rgb8())
        .save(&copy)
        .map_err(wrong)?;
    let language = optional_string(args, "language")?
        .map(|language| plain_name(&language, "language"))
        .transpose()?
        .unwrap_or_default();
    let encode = |text: &str| base64::engine::general_purpose::STANDARD.encode(text);
    let decode = |text: &str| {
        format!(
            "[Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('{}'))",
            encode(text)
        )
    };
    let script = format!(
        "$ErrorActionPreference='Stop'; [Console]::OutputEncoding=[Text.UTF8Encoding]::new($false); $path={}; $language={}\n{READER}",
        decode(&copy.display().to_string()),
        decode(&language)
    );
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let program = PathBuf::from(system).join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let command = words(&[
        "-NoProfile",
        "-NonInteractive",
        "-EncodedCommand",
        &base64::engine::general_purpose::STANDARD.encode(bytes),
    ]);
    let quiet = ToolContext {
        session: context.session,
        scope: context.scope,
        root: context.root,
        shell: context.shell,
        cancel: context.cancel.clone(),
        output: None,
    };
    let found = capture(&quiet, &program.display().to_string(), &command, 120).await?;
    let answer: Value = found
        .text
        .lines()
        .find_map(|line| {
            serde_json::from_str(line.trim())
                .ok()
                .filter(Value::is_object)
        })
        .ok_or_else(|| {
            failed(format!(
                "Windows could not read the picture\n{}",
                super::clip(&found.text)
            ))
        })?;
    shown(&answer, scale, flag_arg(args, "places"))
}

fn shown(answer: &Value, scale: u64, places: bool) -> Result<String, ToolError> {
    if answer["language"].is_null() {
        let known: Vec<&str> = answer["known"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        return Err(invalid(format!(
            "Windows has no text reader for this language. Installed: {}. More can be added in Settings > Time & language",
            known.join(", ")
        )));
    }
    let single = json!([answer["lines"]]);
    let lines = answer["lines"]
        .as_array()
        .or_else(|| single.as_array().filter(|_| answer["lines"].is_object()));
    let rows: Vec<String> = lines
        .into_iter()
        .flatten()
        .map(|line| {
            let text = line["text"].as_str().unwrap_or_default().to_owned();
            if !places {
                return text;
            }
            let place: Vec<String> = line["place"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_u64)
                .map(|edge| (edge / scale).to_string())
                .collect();
            format!("[{}] {text}", place.join(","))
        })
        .collect();
    if rows.is_empty() {
        return Ok("No text was found in the picture.".to_owned());
    }
    Ok(format!(
        "Read as {}\n{}",
        answer["language"].as_str().unwrap_or("?"),
        rows.join("\n")
    ))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::shown;

    #[test]
    fn found_lines_go_back_to_the_size_of_the_picture() {
        let answer = json!({"language":"en-US","known":["en-US"],"lines":[{"text":"Hello","place":[20,40,60,80]}]});
        assert_eq!(
            shown(&answer, 2, true).unwrap(),
            "Read as en-US\n[10,20,30,40] Hello"
        );
        assert_eq!(shown(&answer, 1, false).unwrap(), "Read as en-US\nHello");
        let missing = shown(&json!({"known":["en-US","tr"]}), 1, false).unwrap_err();
        assert!(missing.message.contains("Installed: en-US, tr"));
    }
}
