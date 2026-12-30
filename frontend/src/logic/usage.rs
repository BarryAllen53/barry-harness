use bh_types::{
    Usage,
    ipc::{LimitSource, RequestUsage},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pressure {
    Calm,
    Notice,
    High,
    Critical,
}

impl Pressure {
    pub fn name(self) -> &'static str {
        match self {
            Self::Calm => "calm",
            Self::Notice => "notice",
            Self::High => "high",
            Self::Critical => "critical",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Throughput {
    pub tokens: u64,
    pub elapsed_ms: u64,
    pub live: bool,
}

impl Throughput {
    #[allow(clippy::cast_precision_loss)]
    pub fn tokens_per_second(self) -> f64 {
        self.tokens as f64 * 1000.0 / self.elapsed_ms.max(1) as f64
    }

    pub fn label(self) -> String {
        let rate = self.tokens_per_second();
        let number = if rate >= 100.0 {
            format!("{rate:.0}")
        } else {
            format!("{rate:.1}")
        };
        if self.live {
            format!("{number} tok/s")
        } else {
            format!("avg {number} tok/s")
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContextMeter {
    pub used: u64,
    pub window: Option<u32>,
    pub percent: Option<u8>,
    pub pressure: Pressure,
    pub source: Option<LimitSource>,
}

pub fn measure(request: Option<RequestUsage>) -> Option<ContextMeter> {
    let RequestUsage { usage, context, .. } = request?;
    let usage: Usage = usage?;
    let used = usage.total_input().saturating_add(usage.output_tokens);
    let window = context
        .and_then(|context| context.tokens)
        .filter(|window| *window > 0);
    let percent = window.map(|window| {
        let window = u64::from(window);
        let value = used.saturating_mul(100) / window;
        u8::try_from(value.min(100)).unwrap_or(100)
    });
    let pressure = match percent {
        Some(percent) if percent >= 95 => Pressure::Critical,
        Some(percent) if percent >= 80 => Pressure::High,
        Some(percent) if percent >= 42 => Pressure::Notice,
        _ => Pressure::Calm,
    };
    Some(ContextMeter {
        used,
        window,
        percent,
        pressure,
        source: context.map(|context| context.source),
    })
}

impl ContextMeter {
    pub fn tokens_label(&self) -> String {
        let used = compact(self.used);
        match self.window {
            Some(window) => format!("{used} / {} tokens", compact(u64::from(window))),
            None => format!("{used} tokens used"),
        }
    }

    pub fn percent_label(&self) -> Option<String> {
        self.percent.map(|percent| format!("{percent}% used"))
    }

    pub fn detail(&self) -> String {
        match (self.window, self.percent) {
            (Some(_), Some(percent)) => format!(
                "{percent}% of the context window. Limit source: {}. Counts the latest request and its reply.",
                match self.source {
                    Some(LimitSource::Provider) => "model catalog",
                    Some(LimitSource::Configured) => "provider configuration",
                    Some(LimitSource::BuiltIn) => "built-in model information",
                    _ => "assumed",
                }
            ),
            (None, _) => "the model does not report a context window".to_owned(),
            (Some(_), None) => "the context window is unknown".to_owned(),
        }
    }
}

pub fn cost_label(cost_micros: u64, priced: u64, requests: u64) -> Option<String> {
    if priced == 0 {
        return None;
    }
    let cost = bh_types::dollars(cost_micros);
    let missing = requests.saturating_sub(priced);
    Some(if missing == 0 {
        cost
    } else {
        format!("{cost}, without {missing} requests that have no known price")
    })
}

pub fn compact(tokens: u64) -> String {
    if tokens < 1_000 {
        return tokens.to_string();
    }
    if tokens < 1_000_000 {
        let whole = tokens / 1_000;
        let tenth = (tokens % 1_000) / 100;
        return format!("{whole}.{tenth}k");
    }
    let whole = tokens / 1_000_000;
    let tenth = (tokens % 1_000_000) / 100_000;
    format!("{whole}.{tenth}m")
}

#[cfg(test)]
mod tests {
    use super::{Pressure, compact, measure};
    use bh_types::{Usage, ipc::RequestUsage};

    fn request(total: u64, window: Option<u32>) -> RequestUsage {
        RequestUsage {
            totals: None,
            cache: None,
            usage: Some(Usage {
                input_tokens: total,
                ..Usage::default()
            }),
            context: Some(bh_types::ipc::ContextLimit {
                tokens: window,
                source: bh_types::ipc::LimitSource::BuiltIn,
            }),
        }
    }

    #[test]
    fn the_pressure_changes_at_forty_two_eighty_and_ninety_five_percent() {
        for (total, pressure) in [
            (419, Pressure::Calm),
            (420, Pressure::Notice),
            (799, Pressure::Notice),
            (800, Pressure::High),
            (949, Pressure::High),
            (950, Pressure::Critical),
        ] {
            let meter = measure(Some(request(total, Some(1_000)))).unwrap();
            assert_eq!(meter.pressure, pressure, "{total}");
            assert_eq!(meter.percent, Some(u8::try_from(total / 10).unwrap()));
        }
    }

    #[test]
    fn a_full_or_passed_window_never_shows_more_than_one_hundred_percent() {
        let meter = measure(Some(request(5_000, Some(1_000)))).unwrap();
        assert_eq!(meter.percent, Some(100));
        assert_eq!(meter.pressure, Pressure::Critical);
    }

    #[test]
    fn a_missing_window_still_reports_the_tokens_that_were_used() {
        let meter = measure(Some(request(1_500, None))).unwrap();
        assert_eq!(meter.percent, None);
        assert_eq!(meter.pressure, Pressure::Calm);
        assert_eq!(meter.tokens_label(), "1.5k tokens used");
    }

    #[test]
    fn a_missing_usage_has_no_meter() {
        assert!(measure(None).is_none());
        assert!(
            measure(Some(RequestUsage {
                totals: None,
                cache: None,
                usage: None,
                context: Some(bh_types::ipc::ContextLimit {
                    tokens: Some(1_000),
                    source: bh_types::ipc::LimitSource::BuiltIn
                }),
            }))
            .is_none()
        );
    }

    #[test]
    fn cached_tokens_are_counted_once_and_the_reply_is_included() {
        let usage = Usage {
            input_tokens: 10,
            cache_read_tokens: 90,
            cache_write_5m_tokens: 0,
            cache_write_1h_tokens: 0,
            output_tokens: 500,
            reasoning_tokens: 0,
            cost_micros: None,
        };
        let meter = measure(Some(RequestUsage {
            totals: None,
            cache: None,
            usage: Some(usage),
            context: Some(bh_types::ipc::ContextLimit {
                tokens: Some(1_000),
                source: bh_types::ipc::LimitSource::BuiltIn,
            }),
        }))
        .unwrap();
        assert_eq!(meter.used, 600);
        assert_eq!(meter.percent, Some(60));
    }

    #[test]
    fn a_cost_says_which_requests_it_leaves_out() {
        assert_eq!(super::cost_label(0, 0, 4), None);
        assert_eq!(super::cost_label(1_250_000, 4, 4).unwrap(), "$1.25");
        assert_eq!(
            super::cost_label(1_250_000, 3, 5).unwrap(),
            "$1.25, without 2 requests that have no known price"
        );
    }

    #[test]
    fn tokens_are_shown_in_a_short_form() {
        assert_eq!(compact(999), "999");
        assert_eq!(compact(1_000), "1.0k");
        assert_eq!(compact(12_400), "12.4k");
        assert_eq!(compact(1_000_000), "1.0m");
    }

    #[test]
    fn a_live_rate_reads_as_current_speed_and_a_finished_rate_reads_as_average() {
        let live = super::Throughput {
            tokens: 200,
            elapsed_ms: 2_000,
            live: true,
        };
        assert_eq!(live.tokens_per_second(), 100.0);
        assert_eq!(live.label(), "100 tok/s");
        let finished = super::Throughput {
            tokens: 25,
            elapsed_ms: 2_000,
            live: false,
        };
        assert_eq!(finished.label(), "avg 12.5 tok/s");
    }

    #[test]
    fn a_rate_never_divides_by_zero() {
        let rate = super::Throughput {
            tokens: 1,
            elapsed_ms: 0,
            live: true,
        };
        assert_eq!(rate.tokens_per_second(), 1000.0);
    }
}
