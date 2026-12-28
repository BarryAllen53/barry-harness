use std::{fs, path::Path, process::Command};

fn words(text: &str) -> Vec<String> {
    text.replace('İ', "i")
        .to_lowercase()
        .replace(['\'', '’'], "")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

fn distance(expected: &[String], actual: &[String]) -> usize {
    let mut row: Vec<usize> = (0..=actual.len()).collect();
    for (i, left) in expected.iter().enumerate() {
        let mut next = vec![i + 1];
        for (j, right) in actual.iter().enumerate() {
            next.push(
                (row[j + 1] + 1)
                    .min(next[j] + 1)
                    .min(row[j] + usize::from(left != right)),
            );
        }
        row = next;
    }
    row[actual.len()]
}

#[test]
#[ignore = "requires the downloaded tr-az pack"]
fn a_recording_in_a_language_without_a_pack_is_reported() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let output = std::env::temp_dir().join(format!("barry-speech-any-{}.txt", std::process::id()));
    let status = Command::new(env!("CARGO_BIN_EXE_barry-speech"))
        .args(["--packs", "tr-az", "--language", "any", "--models"])
        .arg(root.join("models"))
        .arg("--input")
        .arg(root.join("tests/clips/en/01.wav"))
        .arg("--output")
        .arg(&output)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(3));
    assert!(!output.exists());
}

#[test]
#[ignore = "requires the downloaded tr-az and en-ru-uk packs"]
fn reference_recordings_stay_accurate_with_automatic_language() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let output = std::env::temp_dir().join(format!("barry-speech-{}.txt", std::process::id()));
    for language in ["tr", "en"] {
        let (mut errors, mut total) = (0, 0);
        for entry in fs::read_dir(root.join("tests/clips").join(language)).unwrap() {
            let clip = entry.unwrap().path();
            if clip.extension().is_none_or(|e| e != "wav") {
                continue;
            }
            let status = Command::new(env!("CARGO_BIN_EXE_barry-speech"))
                .args(["--packs", "tr-az,en-ru-uk", "--models"])
                .arg(root.join("models"))
                .arg("--input")
                .arg(&clip)
                .arg("--output")
                .arg(&output)
                .status()
                .unwrap();
            assert!(status.success(), "{}", clip.display());
            let expected = words(&fs::read_to_string(clip.with_extension("txt")).unwrap());
            errors += distance(&expected, &words(&fs::read_to_string(&output).unwrap()));
            total += expected.len();
        }
        println!("{language}: {errors} errors in {total} words");
        assert!(total > 0);
        assert!(errors * 100 <= total * 12, "{language}: {errors}/{total}");
    }
    fs::remove_file(output).unwrap();
}
