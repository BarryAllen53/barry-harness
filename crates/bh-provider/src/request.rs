use bh_types::{Effort, Message, SystemPrompt, ToolSpec};

#[derive(Clone, Debug)]
pub struct ProviderRequest {
    pub model: String,
    pub system: SystemPrompt,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolSpec>,
    pub max_output_tokens: u32,
    pub reasoning: ReasoningConfig,
    pub cache: CachePlan,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReasoningConfig {
    pub effort: Effort,
    pub display: ReasoningDisplay,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReasoningDisplay {
    Summarized,
    Omitted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct CachePlan {
    pub extended_retention: bool,
    pub warm_prefix: bool,
    pub stored_continuation: bool,
    pub chain: Option<u64>,
    pub breakpoints: Vec<Breakpoint>,
    pub key: Option<String>,
    pub enabled: bool,
    pub long_ttl: bool,
}

impl Default for CachePlan {
    fn default() -> Self {
        Self {
            breakpoints: Vec::new(),
            key: None,
            enabled: true,
            long_ttl: true,
            extended_retention: false,
            warm_prefix: false,
            stored_continuation: false,
            chain: None,
        }
    }
}

#[must_use]
pub fn cache_key(scope: &str) -> String {
    const OFFSET_A: u64 = 0xcbf2_9ce4_8422_2325;
    const OFFSET_B: u64 = 0x8422_2325_cbf2_9ce4;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut first = OFFSET_A;
    let mut second = OFFSET_B;
    for byte in scope.as_bytes() {
        first ^= u64::from(*byte);
        first = first.wrapping_mul(PRIME);
        second ^= u64::from(*byte).wrapping_add(0x9e37);
        second = second.wrapping_mul(PRIME).rotate_left(7);
    }
    format!("bh:{first:016x}{second:016x}")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Breakpoint {
    pub at: BreakpointAt,
    pub ttl: CacheTtl,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum BreakpointAt {
    LastTool,
    SystemSegment(usize),
    MessageBlock { message: usize, block: usize },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CacheTtl {
    FiveMinutes,
    OneHour,
}

#[cfg(test)]
mod tests {
    use super::{CachePlan, cache_key};

    #[test]
    fn a_cache_key_is_stable_opaque_and_short() {
        let first = cache_key("session-123");
        assert_eq!(first, cache_key("session-123"));
        assert_ne!(first, cache_key("session-124"));
        assert!(first.starts_with("bh:"));
        assert_eq!(first.len(), 35);
        assert!(!first.contains("session"));
    }

    #[test]
    fn cache_is_enabled_with_long_retention_by_default() {
        let plan = CachePlan::default();
        assert!(plan.enabled);
        assert!(plan.long_ttl);
        assert!(plan.key.is_none());
        assert_eq!(plan.breakpoints.len(), 0);
    }
}
