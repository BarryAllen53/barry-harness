use std::path::{Path, PathBuf};

pub struct Scratch(PathBuf);

impl Scratch {
    pub fn new(name: &str) -> Self {
        let directory =
            std::env::temp_dir().join(format!("barry-catalog-{}-{name}", std::process::id()));
        remove(&directory);
        Self(directory)
    }

    pub fn cache_file(&self) -> PathBuf {
        self.0.join("catalog-cache.json")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        remove(&self.0);
    }
}

fn remove(directory: &Path) {
    match std::fs::remove_dir_all(directory) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            panic!("the scratch directory could not be removed: {error}")
        }
        _ => {}
    }
}
