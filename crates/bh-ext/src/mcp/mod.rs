pub mod http;
pub mod manager;
pub mod stdio;
pub mod wire;

pub use manager::{Manager, ResourceContent, ResourceInfo, ServerStatus, SyncReport, TOOL_PREFIX};

pub const SYNC_BUDGET: std::time::Duration = std::time::Duration::from_secs(10);
pub const COLD_SYNC_BUDGET: std::time::Duration = std::time::Duration::from_secs(30);
