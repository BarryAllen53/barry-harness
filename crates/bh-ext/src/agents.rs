use std::{fs, path::Path};

use bh_types::{Stability, SystemSegment};

use crate::InstructionFile;

pub const MAX_FILES: usize = 32;
pub const MAX_FILE_CHARS: usize = 32 * 1024;
pub const MAX_TOTAL_CHARS: usize = 96 * 1024;
const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_DEPTH: usize = 6;
const SKIPPED: [&str; 6] = [".git", "node_modules", "target", "dist", "build", ".barry"];
pub const NAMES: [&str; 3] = ["AGENTS.md", "CLAUDE.md", "GEMINI.md"];

impl InstructionFile {
    pub fn segment(&self) -> SystemSegment {
        let cut = if self.truncated {
            "\n\nThe file was longer than the limit and was cut."
        } else {
            ""
        };
        SystemSegment {
            text: format!("Instructions from {}:\n\n{}{cut}", self.label, self.text),
            stability: Stability::Project,
        }
    }
}

pub fn discover(global: &Path, project: Option<&Path>) -> Vec<InstructionFile> {
    let mut files = Vec::new();
    let mut budget = MAX_TOTAL_CHARS;
    let Some(project) = project else {
        read_folder(global, "the global config folder", &mut files, &mut budget);
        return files;
    };
    read_folder(project, "the project root", &mut files, &mut budget);
    walk(project, project, 0, &mut files, &mut budget);
    read_folder(global, "the global config folder", &mut files, &mut budget);
    files
}

fn read_folder(folder: &Path, place: &str, files: &mut Vec<InstructionFile>, budget: &mut usize) {
    for name in NAMES {
        read_into(
            &folder.join(name),
            &format!("{name} in {place}"),
            files,
            budget,
        );
    }
}

pub fn read_instruction(path: &Path, label: &str) -> Option<InstructionFile> {
    let mut files = Vec::new();
    let mut budget = MAX_TOTAL_CHARS;
    read_into(path, label, &mut files, &mut budget);
    files.pop()
}

fn walk(
    root: &Path,
    directory: &Path,
    depth: usize,
    files: &mut Vec<InstructionFile>,
    budget: &mut usize,
) {
    if depth >= MAX_DEPTH || files.len() >= MAX_FILES || *budget == 0 {
        return;
    }
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    let mut children: Vec<_> = entries.filter_map(Result::ok).collect();
    children.sort_by_key(std::fs::DirEntry::file_name);
    for entry in children {
        if files.len() >= MAX_FILES || *budget == 0 {
            return;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if file_type.is_dir() {
            if SKIPPED.contains(&name.as_ref()) || name.starts_with('.') {
                continue;
            }
            walk(root, &entry.path(), depth + 1, files, budget);
        } else if file_type.is_file() && NAMES.contains(&name.as_ref()) && directory != root {
            read_into(
                &entry.path(),
                &format!("{name} under {}", relative(root, directory)),
                files,
                budget,
            );
        }
    }
}

fn read_into(path: &Path, label: &str, files: &mut Vec<InstructionFile>, budget: &mut usize) {
    if files.len() >= MAX_FILES || *budget == 0 {
        return;
    }
    let Ok(metadata) = fs::metadata(path) else {
        return;
    };
    if !metadata.is_file() {
        return;
    }
    if metadata.len() > MAX_FILE_BYTES {
        tracing::warn!(path = %path.display(), "an instructions file is too large and was skipped");
        return;
    }
    let Ok(text) = fs::read_to_string(path) else {
        tracing::warn!(path = %path.display(), "an instructions file is not utf-8 and was skipped");
        return;
    };
    let limit = MAX_FILE_CHARS.min(*budget);
    let (text, truncated) = clip(text, limit);
    *budget = (*budget).saturating_sub(text.chars().count());
    files.push(InstructionFile {
        label: label.to_owned(),
        text,
        truncated,
    });
}

fn clip(text: String, limit: usize) -> (String, bool) {
    if text.chars().count() <= limit {
        return (text, false);
    }
    let kept: String = text.chars().take(limit).collect();
    let cut = kept.rfind('\n').unwrap_or(kept.len());
    let mut kept = kept;
    kept.truncate(cut);
    (kept, true)
}

fn relative(root: &Path, directory: &Path) -> String {
    directory.strip_prefix(root).map_or_else(
        |_| directory.display().to_string(),
        |relative| {
            let text = relative.to_string_lossy().replace('\\', "/");
            if text.is_empty() {
                ".".to_owned()
            } else {
                text
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    fn scratch(name: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("bh-ext-agents-{}-{name}", std::process::id()));
        std::fs::remove_dir_all(&path).ok();
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn the_project_file_comes_before_the_global_one() {
        let root = scratch("order");
        let global = root.join("config");
        std::fs::create_dir_all(&global).unwrap();
        std::fs::write(global.join("AGENTS.md"), "global rules").unwrap();
        let project = root.join("project");
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::write(project.join("AGENTS.md"), "project rules").unwrap();
        std::fs::write(project.join("src/AGENTS.md"), "module rules").unwrap();
        let files = super::discover(&global, Some(&project));
        assert_eq!(files.len(), 3);
        assert_eq!(files[0].text, "project rules");
        assert_eq!(files[1].text, "module rules");
        assert_eq!(files[2].text, "global rules");
        assert!(files[1].label.contains("src"));
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn a_skipped_folder_is_not_scanned() {
        let root = scratch("skipped");
        let project = root.join("project");
        std::fs::create_dir_all(project.join("node_modules/thing")).unwrap();
        std::fs::write(project.join("node_modules/thing/AGENTS.md"), "hidden").unwrap();
        let files = super::discover(&root.join("config"), Some(&project));
        assert_eq!(files.len(), 0);
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn a_long_file_is_cut_at_a_line() {
        use std::fmt::Write as _;

        let root = scratch("cut");
        let project = root.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let mut text = String::new();
        for index in 0..4_000 {
            let _ = writeln!(text, "line {index}");
        }
        std::fs::write(project.join("AGENTS.md"), text).unwrap();
        let files = super::discover(&root.join("config"), Some(&project));
        assert_eq!(files.len(), 1);
        assert!(files[0].truncated);
        assert!(files[0].text.chars().count() <= super::MAX_FILE_CHARS);
        assert!(!files[0].text.ends_with("line 4000"));
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn the_file_cap_holds() {
        let root = scratch("cap");
        let project = root.join("project");
        for index in 0..40 {
            let directory = project.join(format!("d{index}"));
            std::fs::create_dir_all(&directory).unwrap();
            std::fs::write(directory.join("AGENTS.md"), format!("rules {index}")).unwrap();
        }
        let files = super::discover(&root.join("config"), Some(&project));
        assert_eq!(files.len(), super::MAX_FILES);
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn instruction_files_from_other_tools_are_read_too() {
        let root = scratch("compat");
        let global = root.join("config");
        std::fs::create_dir_all(&global).unwrap();
        std::fs::write(global.join("AGENTS.md"), "global agents").unwrap();
        std::fs::write(global.join("CLAUDE.md"), "global claude").unwrap();
        std::fs::write(global.join("GEMINI.md"), "global gemini").unwrap();
        let project = root.join("project");
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::write(project.join("AGENTS.md"), "root agents").unwrap();
        std::fs::write(project.join("CLAUDE.md"), "root claude").unwrap();
        std::fs::write(project.join("GEMINI.md"), "root gemini").unwrap();
        std::fs::write(project.join("src/CLAUDE.md"), "module claude").unwrap();
        std::fs::write(project.join("src/GEMINI.md"), "module gemini").unwrap();
        let files = super::discover(&global, Some(&project));
        let texts: Vec<&str> = files.iter().map(|file| file.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "root agents",
                "root claude",
                "root gemini",
                "module claude",
                "module gemini",
                "global agents",
                "global claude",
                "global gemini",
            ]
        );
        assert_eq!(files[1].label, "CLAUDE.md in the project root");
        assert_eq!(files[3].label, "CLAUDE.md under src");
        assert_eq!(files[7].label, "GEMINI.md in the global config folder");
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn without_a_project_the_global_files_of_every_name_are_read() {
        let root = scratch("global-only");
        let global = root.join("config");
        std::fs::create_dir_all(&global).unwrap();
        std::fs::write(global.join("CLAUDE.md"), "global claude").unwrap();
        std::fs::write(global.join("GEMINI.md"), "global gemini").unwrap();
        let files = super::discover(&global, None);
        let texts: Vec<&str> = files.iter().map(|file| file.text.as_str()).collect();
        assert_eq!(texts, ["global claude", "global gemini"]);
        std::fs::remove_dir_all(root).ok();
    }
}
