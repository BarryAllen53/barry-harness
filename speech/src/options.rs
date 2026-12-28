use std::path::PathBuf;

#[derive(Debug)]
pub struct Options {
    pub models: PathBuf,
    pub packs: Vec<String>,
    pub language: String,
    pub input: PathBuf,
    pub output: PathBuf,
    pub threads: usize,
    pub beam: usize,
    pub hints: Vec<String>,
}

impl Options {
    pub fn parse(mut args: impl Iterator<Item = String>) -> Result<Self, String> {
        let (mut models, mut packs, mut input, mut output) = (None, Vec::new(), None, None);
        let (mut language, mut threads, mut beam) =
            (String::from("auto"), 4, tinyasr::DEFAULT_BEAM);
        let mut hints = Vec::new();
        while let Some(name) = args.next() {
            let value = args.next().ok_or_else(|| format!("{name} needs a value"))?;
            match name.as_str() {
                "--models" => models = Some(PathBuf::from(value)),
                "--packs" => packs = list(&value),
                "--language" => language = value,
                "--input" => input = Some(PathBuf::from(value)),
                "--output" => output = Some(PathBuf::from(value)),
                "--threads" => threads = number(&name, &value)?,
                "--beam" => beam = number(&name, &value)?,
                "--hints" => hints = list(&value),
                _ => return Err(format!("unknown option {name}")),
            }
        }
        if packs.is_empty() {
            return Err("--packs is required".into());
        }
        if packs
            .iter()
            .any(|p| !p.chars().all(|c| c.is_ascii_lowercase() || c == '-'))
        {
            return Err("invalid pack name".into());
        }
        Ok(Self {
            models: models.ok_or("--models is required")?,
            packs,
            language,
            input: input.ok_or("--input is required")?,
            output: output.ok_or("--output is required")?,
            threads,
            beam,
            hints,
        })
    }

    pub fn languages(&self) -> Vec<&str> {
        let mut languages: Vec<&str> = self.packs.iter().flat_map(|p| p.split('-')).collect();
        languages.sort_unstable();
        languages.dedup();
        languages
    }

    pub fn pack(&self, language: &str) -> Option<&str> {
        let base = language.split('-').next();
        self.packs
            .iter()
            .map(String::as_str)
            .find(|pack| pack.split('-').any(|code| Some(code) == base))
    }
}

fn list(value: &str) -> Vec<String> {
    value
        .split([',', '\n'])
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect()
}

fn number(name: &str, value: &str) -> Result<usize, String> {
    value
        .parse()
        .ok()
        .filter(|n| (1..=64).contains(n))
        .ok_or_else(|| format!("{name} must be between 1 and 64"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(line: &[&str]) -> Result<Options, String> {
        let base = ["--models", "m", "--input", "a.wav", "--output", "a.txt"];
        Options::parse(base.iter().chain(line).map(|s| (*s).to_owned()))
    }

    #[test]
    fn a_language_selects_the_pack_that_contains_it() {
        let options = parse(&[
            "--packs",
            "tr-az,en-ru-uk",
            "--hints",
            "commit, pull request",
        ]);
        let options = options.unwrap();
        assert_eq!(options.pack("uk"), Some("en-ru-uk"));
        assert_eq!(options.pack("tr"), Some("tr-az"));
        assert_eq!(options.pack("ca"), None);
        let nordic = parse(&["--packs", "nl-sv-no-da-is-af"]).unwrap();
        assert_eq!(nordic.pack("no-Nynorsk"), Some("nl-sv-no-da-is-af"));
        assert_eq!(options.languages(), ["az", "en", "ru", "tr", "uk"]);
        assert_eq!(options.hints, ["commit", "pull request"]);
        assert_eq!(options.language, "auto");
    }

    #[test]
    fn unsafe_or_incomplete_arguments_are_refused() {
        for line in [
            &["--packs", "../secret"][..],
            &["--packs", ""],
            &["--packs", "tr-az", "--threads", "0"],
            &["--packs", "tr-az", "--beam"],
            &["--packs", "tr-az", "--other", "1"],
        ] {
            assert!(parse(line).is_err(), "{line:?}");
        }
    }
}
