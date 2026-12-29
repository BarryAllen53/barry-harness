use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownFile {
    pub path: String,
    pub digest: String,
    pub bytes: usize,
    pub written: bool,
}
