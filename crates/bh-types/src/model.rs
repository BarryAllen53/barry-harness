use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    Anthropic,
    #[serde(rename = "openai")]
    OpenAi,
    #[serde(rename = "gemini")]
    Gemini,
    Antigravity,
    Compatible,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ModelRef {
    pub provider: ProviderKind,
    pub model: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effort {
    None,
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

impl Effort {
    pub fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Xhigh => "xhigh",
            Self::Max => "max",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "none" => Some(Self::None),
            "minimal" => Some(Self::Minimal),
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            "xhigh" => Some(Self::Xhigh),
            "max" => Some(Self::Max),
            _ => None,
        }
    }

    #[must_use]
    pub fn clamp_to(self, supported: &[Self]) -> Self {
        if supported.contains(&self) {
            return self;
        }
        supported
            .iter()
            .copied()
            .filter(|level| *level != Self::None && *level <= self)
            .max()
            .or_else(|| supported.iter().copied().min())
            .unwrap_or(Self::None)
    }
}

#[cfg(test)]
mod effort_tests {
    use super::Effort::{self, High, Low, Max, Medium, Minimal, None, Xhigh};

    #[test]
    fn a_supported_level_is_kept() {
        assert_eq!(High.clamp_to(&[Low, High]), High);
        assert_eq!(None.clamp_to(&[None, Low]), None);
        assert_eq!(Max.clamp_to(&[Low, High, Max]), Max);
    }

    #[test]
    fn an_unsupported_level_drops_to_the_nearest_one_below() {
        assert_eq!(Xhigh.clamp_to(&[Low, Medium, High]), High);
        assert_eq!(Max.clamp_to(&[None, Low, Medium]), Medium);
        assert_eq!(Medium.clamp_to(&[None, Low, High]), Low);
    }

    #[test]
    fn a_request_below_everything_takes_the_lowest_supported_level() {
        assert_eq!(Minimal.clamp_to(&[Medium, High]), Medium);
        assert_eq!(Low.clamp_to(&[Max]), Max);
        assert_eq!(High.clamp_to(&[None]), None);
        assert_eq!(High.clamp_to(&[]), None);
    }

    #[test]
    fn names_round_trip() {
        for level in [None, Minimal, Low, Medium, High, Xhigh, Max] {
            assert_eq!(Effort::from_name(level.name()), Some(level));
        }
        assert_eq!(Effort::from_name("turbo"), Option::None);
    }
}
