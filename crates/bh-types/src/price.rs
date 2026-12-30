use serde::{Deserialize, Serialize};

use crate::Usage;

const LONG_CONTEXT: u64 = 200_000;
const PER: u128 = 1_000_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rates {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Price {
    pub base: Rates,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub long: Option<Rates>,
}

impl Price {
    pub fn cost(&self, usage: Usage) -> u64 {
        let rates = self
            .long
            .filter(|_| usage.total_input() > LONG_CONTEXT)
            .unwrap_or(self.base);
        let hour_write = rates.cache_write.saturating_mul(8) / 5;
        let sum: u128 = [
            (usage.input_tokens, rates.input),
            (usage.output_tokens, rates.output),
            (usage.cache_read_tokens, rates.cache_read),
            (usage.cache_write_5m_tokens, rates.cache_write),
            (usage.cache_write_1h_tokens, hour_write),
        ]
        .into_iter()
        .map(|(tokens, rate)| u128::from(tokens) * u128::from(rate))
        .sum();
        u64::try_from(sum.div_ceil(PER)).unwrap_or(u64::MAX)
    }
}

pub fn dollars(micros: u64) -> String {
    let cents = micros.div_ceil(10_000);
    if micros > 0 && micros < 10_000 {
        "under $0.01".to_owned()
    } else {
        format!("${}.{:02}", cents / 100, cents % 100)
    }
}

#[cfg(test)]
mod tests {
    use super::{Price, Rates, dollars};
    use crate::Usage;

    fn price() -> Price {
        let base = Rates {
            input: 4_000_000,
            output: 20_000_000,
            cache_read: 200_000,
            cache_write: 5_000_000,
        };
        Price {
            base,
            long: Some(Rates {
                input: 8_000_000,
                ..base
            }),
        }
    }

    #[test]
    fn every_kind_of_token_has_its_own_rate() {
        let usage = Usage {
            input_tokens: 1_000,
            output_tokens: 1_000,
            cache_read_tokens: 10_000,
            cache_write_5m_tokens: 1_000,
            cache_write_1h_tokens: 1_000,
            reasoning_tokens: 900,
        };
        assert_eq!(price().cost(usage), 4_000 + 20_000 + 2_000 + 5_000 + 8_000);
        assert_eq!(price().cost(Usage::default()), 0);
    }

    #[test]
    fn a_long_request_uses_the_long_rate() {
        let usage = |input_tokens| Usage {
            input_tokens,
            ..Usage::default()
        };
        assert_eq!(price().cost(usage(200_000)), 800_000);
        assert_eq!(price().cost(usage(300_000)), 2_400_000);
        assert!(price().cost(usage(u64::MAX)) > 0);
    }

    #[test]
    fn money_is_rounded_up_to_cents() {
        for (micros, text) in [
            (0, "$0.00"),
            (1, "under $0.01"),
            (10_000, "$0.01"),
            (10_001, "$0.02"),
            (12_340_000, "$12.34"),
        ] {
            assert_eq!(dollars(micros), text);
        }
    }
}
