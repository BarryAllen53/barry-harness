use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Usage;

const LONG_CONTEXT: u64 = 200_000;
const PER: u128 = 1_000_000;
const TIERS: usize = 3;
const PER_TOKEN_LIMIT: f64 = 0.000_5;
const DOLLARS_MAX: f64 = 10_000.0;
const DAY_SECS: u64 = 86_400;
const WEEK: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
const TICKS_PER_DOLLAR: f64 = 10_000_000_000.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rates {
    pub input: u32,
    pub output: u32,
    #[serde(default)]
    pub cache_read: Option<u32>,
    #[serde(default)]
    pub cache_write: Option<u32>,
    #[serde(default)]
    pub cache_write_1h: Option<u32>,
    #[serde(default)]
    pub reasoning: Option<u32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tier {
    pub above: u64,
    pub rates: Rates,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Price {
    pub base: Rates,
    #[serde(default)]
    pub tiers: [Option<Tier>; TIERS],
    #[serde(default)]
    pub peak: Option<Peak>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Peak {
    pub days: u8,
    pub hours: u32,
    pub percent: u32,
}

impl Peak {
    fn covers(self, now: u64) -> bool {
        let day = (now / DAY_SECS + 3) % 7;
        let hour = now % DAY_SECS / 3_600;
        self.days >> day & 1 == 1 && self.hours >> hour & 1 == 1
    }
}

impl Rates {
    fn cost(&self, usage: Usage) -> u64 {
        let short_write = self.cache_write.unwrap_or(self.input);
        let long_write = self
            .cache_write_1h
            .or_else(|| self.cache_write.map(|rate| rate / 5 * 8))
            .unwrap_or(self.input);
        let reasoning = usage.reasoning_tokens.min(usage.output_tokens);
        let sum: u128 = [
            (usage.input_tokens, self.input),
            (usage.output_tokens - reasoning, self.output),
            (reasoning, self.reasoning.unwrap_or(self.output)),
            (
                usage.cache_read_tokens,
                self.cache_read.unwrap_or(self.input),
            ),
            (usage.cache_write_5m_tokens, short_write),
            (usage.cache_write_1h_tokens, long_write),
        ]
        .into_iter()
        .map(|(tokens, rate)| u128::from(tokens) * u128::from(rate))
        .sum();
        u64::try_from(sum.div_ceil(PER)).unwrap_or(u64::MAX)
    }

    fn scaled(self, percent: u32) -> Self {
        let scale = |rate: u32| {
            u32::try_from(u64::from(rate) * u64::from(percent) / 100).unwrap_or(u32::MAX)
        };
        Self {
            input: scale(self.input),
            output: scale(self.output),
            cache_read: self.cache_read.map(scale),
            cache_write: self.cache_write.map(scale),
            cache_write_1h: self.cache_write_1h.map(scale),
            reasoning: self.reasoning.map(scale),
        }
    }

    fn fill(&mut self, other: &Self) {
        self.cache_read = self.cache_read.or(other.cache_read);
        self.cache_write = self.cache_write.or(other.cache_write);
        self.cache_write_1h = self.cache_write_1h.or(other.cache_write_1h);
        self.reasoning = self.reasoning.or(other.reasoning);
    }
}

impl Price {
    pub fn rates_for(&self, input_tokens: u64) -> Rates {
        self.tiers
            .iter()
            .flatten()
            .filter(|tier| input_tokens > tier.above)
            .max_by_key(|tier| tier.above)
            .map_or(self.base, |tier| tier.rates)
    }

    pub fn cost(&self, usage: Usage, now: u64) -> u64 {
        let cost = self.rates_for(usage.total_input()).cost(usage);
        self.peak
            .filter(|peak| peak.covers(now))
            .map_or(cost, |peak| {
                cost.saturating_mul(u64::from(peak.percent)) / 100
            })
    }

    #[must_use]
    pub fn filled_from(mut self, other: Option<Self>) -> Self {
        let Some(other) = other else {
            return self;
        };
        if (self.base.input, self.base.output) == (other.base.input, other.base.output) {
            self.base.fill(&other.base);
            if self.tiers == [None; TIERS] {
                self.tiers = other.tiers;
            }
        }
        self
    }

    pub fn is_free(&self) -> bool {
        self.base.input == 0 && self.base.output == 0
    }

    fn with_tiers(base: Rates, mut tiers: Vec<Tier>) -> Self {
        tiers.sort_by_key(|tier| tier.above);
        let mut found = [None; TIERS];
        for (slot, tier) in found.iter_mut().zip(tiers) {
            *slot = Some(tier);
        }
        Self {
            base,
            tiers: found,
            peak: None,
        }
    }

    pub fn from_public_list(cost: &Value) -> Option<Self> {
        let base = per_million(cost)?;
        let mut tiers: Vec<Tier> = cost
            .get("tiers")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|tier| tier["tier"]["type"] == "context")
            .filter_map(|tier| {
                Some(Tier {
                    above: tier["tier"]["size"].as_u64()?,
                    rates: per_million(tier)?,
                })
            })
            .collect();
        if tiers.is_empty()
            && let Some(rates) = cost.get("context_over_200k").and_then(per_million)
        {
            tiers.push(Tier {
                above: LONG_CONTEXT,
                rates,
            });
        }
        Some(Self::with_tiers(base, tiers))
    }

    pub fn from_model_entry(item: &Value, now: u64) -> Option<Self> {
        if let Some(text) = item.pointer("/cost/text") {
            let mut price = Self::with_tiers(
                rates_of(&serde_json::json!({
                    "input": text.pointer("/input/price"),
                    "output": text.pointer("/output/price"),
                    "cache_read": text.pointer("/input/cache/read"),
                    "cache_write": text.pointer("/input/cache/write"),
                }))?,
                Vec::new(),
            );
            price.apply_multipliers(&item["cost"]["multipliers"], now);
            return Some(price);
        }
        let listed = item
            .get("pricing")
            .or_else(|| item.pointer("/metadata/pricing"))
            .or_else(|| item.get("cost"))
            .filter(|listed| listed.is_object())
            .or_else(|| item.get("input_price").map(|_| item))?;
        let base = rates_of(listed)?;
        let mut tiers: Vec<Tier> = listed
            .get("overrides")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|entry| entry.get("utc_days").is_none() && entry.get("utc_start").is_none())
            .filter_map(|entry| {
                Some(Tier {
                    above: entry["min_prompt_tokens"].as_u64()?,
                    rates: rates_of(entry)?,
                })
            })
            .collect();
        tiers.extend(stepped(listed));
        Some(Self::with_tiers(base, tiers))
    }

    fn apply_multipliers(&mut self, multipliers: &Value, now: u64) {
        for entry in multipliers.as_array().into_iter().flatten() {
            let Some(when) = entry["when"].as_object() else {
                continue;
            };
            let Some(percent) = percent_of(&entry["factor"]) else {
                continue;
            };
            let known =
                |key: &String| matches!(key.as_str(), "date" | "utc_days" | "any" | "utc_hours");
            if when.is_empty()
                || !when.keys().all(known)
                || !date_holds(&entry["when"]["date"], now)
            {
                continue;
            }
            if when.len() == 1 && when.contains_key("date") {
                self.base = self.base.scaled(percent);
            } else {
                self.peak = Some(Peak {
                    days: days_of(&entry["when"]["utc_days"]),
                    hours: hours_of(&entry["when"]),
                    percent,
                });
            }
        }
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn percent_of(factor: &Value) -> Option<u32> {
    let factor = factor
        .as_f64()
        .or_else(|| factor.get("text").and_then(Value::as_f64))?;
    (0.0..=100.0)
        .contains(&factor)
        .then(|| (factor * 100.0).round() as u32)
}

fn days_of(rule: &Value) -> u8 {
    let Some(named) = rule["in"].as_array() else {
        return u8::MAX;
    };
    WEEK.iter()
        .enumerate()
        .filter(|(_, day)| named.iter().any(|name| name == **day))
        .fold(0, |days, (index, _)| days | 1 << index)
}

fn hours_of(rule: &Value) -> u32 {
    let own = &rule["utc_hours"];
    let hour = |text: &Value| text.as_str()?.split(':').next()?.parse::<u32>().ok();
    let from = hour(&own["gte"]).unwrap_or(0);
    let until = hour(&own["lt"]).unwrap_or(24);
    let mut hours = (0..24)
        .filter(|hour| (from..until).contains(hour))
        .fold(0, |hours, hour| hours | 1 << hour);
    if let Some(any) = rule["any"].as_array() {
        hours &= any.iter().fold(0, |hours, rule| hours | hours_of(rule));
    }
    if let Some(all) = rule["all"].as_array() {
        hours = all.iter().fold(hours, |hours, rule| hours & hours_of(rule));
    }
    hours
}

fn date_holds(rule: &Value, now: u64) -> bool {
    let today = day_text(now);
    rule["gte"]
        .as_str()
        .is_none_or(|from| today.as_str() >= from)
        && rule["lt"]
            .as_str()
            .is_none_or(|until| today.as_str() < until)
}

fn day_text(now: u64) -> String {
    let shifted = now / DAY_SECS + 719_468;
    let era = shifted / 146_097;
    let of_era = shifted % 146_097;
    let year = (of_era - of_era / 1_460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let position = (5 * of_year + 2) / 153;
    let day = of_year - (153 * position + 2) / 5 + 1;
    let month = if position < 10 {
        position + 3
    } else {
        position - 9
    };
    let year = year + era * 400 + u64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

fn stepped(listed: &Value) -> Vec<Tier> {
    let steps = |key: &str| listed.get(key).and_then(Value::as_array);
    let Some(inputs) = steps("input_tiers") else {
        return Vec::new();
    };
    inputs
        .iter()
        .filter_map(|step| step["min"].as_u64().filter(|least| *least > 0))
        .filter_map(|least| {
            let mut entry = serde_json::Map::new();
            for key in ["input", "output", "input_cache_read", "input_cache_write"] {
                let cost = steps(&format!("{key}_tiers"))
                    .and_then(|steps| {
                        steps
                            .iter()
                            .rfind(|step| step["min"].as_u64().unwrap_or(0) <= least)
                    })
                    .and_then(|step| step.get("cost"))
                    .or_else(|| listed.get(key));
                if let Some(cost) = cost {
                    entry.insert(key.to_owned(), cost.clone());
                }
            }
            Some(Tier {
                above: least - 1,
                rates: rates_of(&Value::Object(entry))?,
            })
        })
        .collect()
}

fn amount(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str()?.trim().parse().ok())
        .or_else(|| amount(value.get("price_per_m_decimal")?))
        .filter(|amount| amount.is_finite() && *amount >= 0.0)
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn micros(dollars: f64) -> Option<u64> {
    (0.0..=DOLLARS_MAX)
        .contains(&dollars)
        .then(|| (dollars * 1_000_000.0).round() as u64)
}

fn read_rates(listed: &Value, scale: impl Fn(f64, f64) -> f64) -> Option<Rates> {
    let find = |keys: &[&str]| {
        keys.iter()
            .find_map(|key| listed.get(*key).and_then(amount))
    };
    let input = find(&["input", "prompt", "input_tokens", "input_price"])?;
    let output = find(&["output", "completion", "output_tokens", "output_price"])?;
    let factor = scale(input, output);
    let whole = |cost: f64| micros(cost * factor).and_then(|rate| u32::try_from(rate).ok());
    let rate = |keys: &[&str]| find(keys).and_then(whole);
    Some(Rates {
        input: whole(input)?,
        output: whole(output)?,
        cache_read: rate(&[
            "cache_read",
            "input_cache_read",
            "cached_input",
            "cache_read_tokens",
            "cached_price",
        ]),
        cache_write: rate(&[
            "cache_write",
            "input_cache_write",
            "cache_write_tokens",
            "caching_price",
        ]),
        cache_write_1h: rate(&["input_cache_write_1h"]),
        reasoning: rate(&["reasoning", "internal_reasoning"]).filter(|rate| *rate > 0),
    })
}

fn per_million(listed: &Value) -> Option<Rates> {
    read_rates(listed, |_, _| 1.0)
}

fn rates_of(listed: &Value) -> Option<Rates> {
    read_rates(listed, |input, output| {
        if input.max(output) < PER_TOKEN_LIMIT {
            1_000_000.0
        } else {
            1.0
        }
    })
}

fn on_plan(holder: &Value) -> bool {
    ["providerMetadata", "provider_metadata"]
        .iter()
        .any(|key| holder[*key]["gateway"]["routing"]["finalProvider"] == "token-pass")
}

pub fn reported_cost(answer: &Value) -> Option<u64> {
    let choice = &answer["choices"][0];
    if [answer, &choice["delta"], &choice["message"], choice]
        .into_iter()
        .any(on_plan)
    {
        return Some(0);
    }
    let charged = usage_cost(answer.get("usage").unwrap_or(&Value::Null))
        .or_else(|| gateway_cost(answer))
        .or_else(|| {
            let choice = answer.get("choices")?.get(0)?;
            [choice.get("delta"), choice.get("message"), Some(choice)]
                .into_iter()
                .flatten()
                .find_map(gateway_cost)
        })?;
    micros(charged).filter(|cost| *cost > 0)
}

fn usage_cost(usage: &Value) -> Option<f64> {
    if let Some(ticks) = usage.get("cost_in_usd_ticks").and_then(amount) {
        return Some(ticks / TICKS_PER_DOLLAR);
    }
    let cost = usage.get("cost")?;
    let charged = amount(cost).or_else(|| cost.get("total_cost").and_then(amount))?;
    let own_key = usage["is_byok"] == true;
    let upstream = usage
        .pointer("/cost_details/upstream_inference_cost")
        .and_then(amount)
        .filter(|_| own_key);
    Some(charged + upstream.unwrap_or(0.0))
}

fn gateway_cost(holder: &Value) -> Option<f64> {
    let gateway = ["providerMetadata", "provider_metadata"]
        .iter()
        .find_map(|key| holder.get(*key)?.get("gateway"))?;
    let read = |key: &str| gateway.get(key).and_then(amount);
    let own_key = gateway
        .pointer("/routing/modelAttempts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|attempt| attempt["providerAttempts"].as_array())
        .flatten()
        .any(|attempt| attempt["success"] == true && attempt["credentialType"] == "byok");
    if own_key {
        return read("marketCost");
    }
    read("gatewayCost").or_else(|| read("cost"))
}

pub fn request_cost(price: Option<Price>, usage: Usage, now: u64) -> Option<u64> {
    usage
        .cost_micros
        .or_else(|| price.map(|price| price.cost(usage, now)))
}

pub fn dollars(micros: u64) -> String {
    if micros == 0 {
        return "$0.00".to_owned();
    }
    if micros < 100 {
        return "under $0.0001".to_owned();
    }
    if micros < 100_000 {
        let small = (micros + 50) / 100;
        return format!("$0.{small:04}");
    }
    let cents = micros.saturating_add(5_000) / 10_000;
    format!("${}.{:02}", cents / 100, cents % 100)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Price, Rates, Tier, dollars, reported_cost, request_cost};
    use crate::Usage;

    fn price() -> Price {
        let base = Rates {
            input: 4_000_000,
            output: 20_000_000,
            cache_read: Some(200_000),
            cache_write: Some(5_000_000),
            ..Rates::default()
        };
        Price {
            base,
            tiers: [
                Some(Tier {
                    above: 200_000,
                    rates: Rates {
                        input: 8_000_000,
                        ..base
                    },
                }),
                None,
                None,
            ],
            peak: None,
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
            cost_micros: None,
        };
        assert_eq!(
            price().cost(usage, 0),
            4_000 + 20_000 + 2_000 + 5_000 + 8_000
        );
        assert_eq!(price().cost(Usage::default(), 0), 0);
        let mut split = price();
        split.base.reasoning = Some(10_000_000);
        split.base.cache_write_1h = Some(6_000_000);
        assert_eq!(split.cost(usage, 0), 4_000 + 11_000 + 2_000 + 5_000 + 6_000);
    }

    #[test]
    fn a_long_request_uses_the_long_rate() {
        let usage = |input_tokens| Usage {
            input_tokens,
            ..Usage::default()
        };
        assert_eq!(price().cost(usage(200_000), 0), 800_000);
        assert_eq!(price().cost(usage(300_000), 0), 2_400_000);
        assert!(price().cost(usage(u64::MAX), 0) > 0);
    }

    #[test]
    fn providers_publish_prices_in_different_shapes() {
        let expected = |item| {
            let base = Price::from_model_entry(&item, 0).unwrap().base;
            (base.input, base.output, base.cache_read)
        };
        for item in [
            json!({"pricing":{"prompt":"0.00000025","completion":"0.000001","input_cache_read":"0.000000005","internal_reasoning":"0"}}),
            json!({"pricing":{"input":"0.00000025","output":"0.000001","input_cache_read":"0.000000005"}}),
            json!({"pricing":{"input":0.25,"output":1,"cached_input":0.005}}),
            json!({"metadata":{"pricing":{"input_tokens":0.25,"output_tokens":1.0,"cache_read_tokens":0.005}}}),
            json!({"cost":{"text":{"input":{"price":0.25,"cache":{"read":0.005}},"output":{"price":1}}}}),
            json!({"pricing":{"prompt":{"price_per_m_decimal":"0.25"},"completion":{"price_per_m_decimal":"1"},"input_cache_read":{"price_per_m_decimal":"0.005"}}}),
            json!({"input_price":2.5e-07,"cached_price":5e-09,"output_price":1e-06,"pricing":[]}),
        ] {
            assert_eq!(expected(item), (250_000, 1_000_000, Some(5_000)));
        }
        for odd in [
            json!({}),
            json!({"pricing":{"prompt":"-1","completion":"-1"}}),
            json!({"pricing":{"input":"0.1"}}),
            json!({"cost":{"text":{"input":{"price":0}}}}),
        ] {
            assert_eq!(Price::from_model_entry(&odd, 0), None, "{odd}");
        }
        let free = json!({"pricing":{"prompt":"0","completion":"0"}});
        assert!(Price::from_model_entry(&free, 0).unwrap().is_free());
    }

    #[test]
    fn longer_requests_step_through_the_published_tiers() {
        let vercel = json!({"pricing":{
            "input":"0.0000004","input_tiers":[{"cost":"0.0000004","min":0,"max":256_001},{"cost":"0.0000005","min":256_001}],
            "output":"0.0000024","output_tiers":[{"cost":"0.0000024","min":0,"max":256_001},{"cost":"0.000003","min":256_001}],
            "input_cache_read":"0.00000004"
        }});
        let price = Price::from_model_entry(&vercel, 0).unwrap();
        assert_eq!(price.rates_for(256_000).input, 400_000);
        let long = price.rates_for(256_001);
        assert_eq!(
            (long.input, long.output, long.cache_read),
            (500_000, 3_000_000, Some(40_000))
        );
        let router = json!({"pricing":{"prompt":"0.00004","completion":"0.0002","overrides":[
            {"min_prompt_tokens":272_000,"prompt":"0.00008","completion":"0.0003"},
            {"utc_days":["monday"],"prompt":"1","completion":"1"}
        ]}});
        let price = Price::from_model_entry(&router, 0).unwrap();
        assert_eq!(price.rates_for(272_000).input, 40_000_000);
        assert_eq!(price.rates_for(272_001).output, 300_000_000);
        let public = json!({"input":1.5,"output":7.5,"context_over_200k":{"input":9,"output":9},"tiers":[
            {"input":2,"output":8,"tier":{"type":"context","size":32_000}},
            {"input":3,"output":9,"tier":{"type":"context","size":256_000}}
        ]});
        let price = Price::from_public_list(&public).unwrap();
        assert_eq!(price.rates_for(1).input, 1_500_000);
        assert_eq!(price.rates_for(33_000).input, 2_000_000);
        assert_eq!(price.rates_for(300_000).input, 3_000_000);
    }

    #[test]
    fn the_amount_a_provider_reports_wins_over_the_estimate() {
        for answer in [
            json!({"usage":{"cost":0.0045}}),
            json!({"usage":{"cost":"0.0045"}}),
            json!({"usage":{"cost":{"total_cost":0.0045}}}),
            json!({"usage":{"cost_in_usd_ticks":45_000_000}}),
            json!({"usage":{"cost":0.0005,"is_byok":true,"cost_details":{"upstream_inference_cost":0.004}}}),
            json!({"providerMetadata":{"gateway":{"cost":"0.0045","marketCost":"0.009"}}}),
            json!({"choices":[{"delta":{"provider_metadata":{"gateway":{"cost":"0.0045"}}}}]}),
        ] {
            assert_eq!(reported_cost(&answer), Some(4_500), "{answer}");
        }
        for silent in [
            json!({}),
            json!({"usage":{"cost":0}}),
            json!({"usage":{"cost":-1}}),
            json!({"usage":null,"choices":[]}),
        ] {
            assert_eq!(reported_cost(&silent), None, "{silent}");
        }
        let usage = Usage {
            input_tokens: 1_000,
            cost_micros: Some(7),
            ..Usage::default()
        };
        assert_eq!(request_cost(Some(price()), usage, 0), Some(7));
        assert_eq!(request_cost(None, usage, 0), Some(7));
        assert_eq!(request_cost(None, Usage::default(), 0), None);
    }

    #[test]
    fn busy_hours_and_dated_changes_follow_the_clock() {
        const WEDNESDAY: u64 = 1_798_588_800;
        const HOUR: u64 = 3_600;
        let item = json!({"cost":{
            "text":{"input":{"price":0.15,"cache":{"read":0.003}},"output":{"price":0.6}},
            "multipliers":[{"when":{
                "utc_days":{"in":["mon","tue","wed","thu","fri"]},
                "any":[
                    {"all":[{"utc_hours":{"gte":"01:00"}},{"utc_hours":{"lt":"04:00"}}]},
                    {"all":[{"utc_hours":{"gte":"06:00"}},{"utc_hours":{"lt":"10:00"}}]}
                ]},"factor":2},
                {"when":{"service_tier":{"equals":"priority"}},"factor":{"text":2}}
            ]
        }});
        let price = Price::from_model_entry(&item, WEDNESDAY).unwrap();
        let usage = Usage {
            input_tokens: 1_000_000,
            ..Usage::default()
        };
        for (hour, cost) in [
            (0, 150_000),
            (1, 300_000),
            (4, 150_000),
            (9, 300_000),
            (10, 150_000),
        ] {
            assert_eq!(price.cost(usage, WEDNESDAY + hour * HOUR), cost, "{hour}");
        }
        assert_eq!(price.cost(usage, WEDNESDAY + 3 * 24 * HOUR + HOUR), 150_000);
        let dated = json!({"cost":{
            "text":{"input":{"price":1},"output":{"price":2}},
            "multipliers":[{"when":{"date":{"gte":"2027-01-01"}},"factor":2}]
        }});
        let input = |now| Price::from_model_entry(&dated, now).unwrap().base.input;
        assert_eq!(input(WEDNESDAY), 1_000_000);
        assert_eq!(input(WEDNESDAY + 2 * 24 * HOUR), 2_000_000);
    }

    #[test]
    fn a_request_on_the_token_pass_plan_costs_nothing_extra() {
        let gateway = json!({"gateway":{"cost":"0.0045","routing":{"finalProvider":"token-pass"}}});
        for answer in [
            json!({"providerMetadata":gateway}),
            json!({"choices":[{"delta":{"provider_metadata":gateway}}]}),
        ] {
            assert_eq!(reported_cost(&answer), Some(0));
        }
    }

    #[test]
    fn missing_cache_rates_are_taken_from_a_list_with_the_same_price() {
        let mut bare = price();
        bare.base.cache_read = None;
        assert_eq!(
            bare.filled_from(Some(price())).base.cache_read,
            Some(200_000)
        );
        bare.base.input += 1;
        assert_eq!(bare.filled_from(Some(price())).base.cache_read, None);
    }

    #[test]
    fn small_amounts_keep_four_decimals() {
        for (micros, text) in [
            (0, "$0.00"),
            (1, "under $0.0001"),
            (4_240, "$0.0042"),
            (10_001, "$0.0100"),
            (194_000, "$0.19"),
            (12_340_000, "$12.34"),
        ] {
            assert_eq!(dollars(micros), text);
        }
    }
}
