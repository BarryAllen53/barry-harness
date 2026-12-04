use std::{
    hash::{BuildHasher, RandomState},
    time::{Duration, Instant},
};

use tokio_util::sync::CancellationToken;

use crate::ProviderError;

const BACKOFF_FACTOR: u32 = 2;
const RETRY_AFTER_MAX: Duration = Duration::from_mins(15);
const UNREACHABLE_BASE_DELAY: Duration = Duration::from_secs(2);
const UNREACHABLE_MAX_DELAY: Duration = Duration::from_secs(30);
const UNREACHABLE_WINDOW: Duration = Duration::from_hours(1);
const MAX_TIMEOUT_RETRIES: u32 = 3;
const JITTER_FLOOR: u64 = 800;
const JITTER_STEPS: u64 = 401;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetryPolicy {
    pub base_delay: Duration,
    pub max_delay: Duration,
    pub max_attempts: u32,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            base_delay: Duration::from_secs(2),
            max_delay: Duration::from_secs(10),
            max_attempts: 11,
        }
    }
}

impl RetryPolicy {
    pub fn backoff_ceiling(&self, retry_index: u32) -> Duration {
        BACKOFF_FACTOR
            .checked_pow(retry_index)
            .and_then(|multiplier| self.base_delay.checked_mul(multiplier))
            .map_or(self.max_delay, |delay| delay.min(self.max_delay))
    }

    pub fn delay(&self, retry_index: u32, retry_after: Option<Duration>, random: u64) -> Duration {
        if let Some(retry_after) = retry_after {
            return retry_after.min(RETRY_AFTER_MAX);
        }
        jittered(self.backoff_ceiling(retry_index), random)
    }

    fn unreachable_ceiling(retry_index: u32) -> Duration {
        BACKOFF_FACTOR
            .checked_pow(retry_index)
            .and_then(|multiplier| UNREACHABLE_BASE_DELAY.checked_mul(multiplier))
            .map_or(UNREACHABLE_MAX_DELAY, |delay| {
                delay.min(UNREACHABLE_MAX_DELAY)
            })
    }

    fn unreachable_delay(retry_index: u32, random: u64) -> Duration {
        jittered(Self::unreachable_ceiling(retry_index), random).min(UNREACHABLE_MAX_DELAY)
    }
}

fn jittered(ceiling: Duration, random: u64) -> Duration {
    let millis = u64::try_from(ceiling.as_millis()).unwrap_or(u64::MAX);
    let factor = JITTER_FLOOR + random % JITTER_STEPS;
    Duration::from_millis(millis.saturating_mul(factor) / 1_000)
}

pub async fn retry<T, Operation, Attempt>(
    policy: &RetryPolicy,
    cancel: &CancellationToken,
    mut operation: Operation,
) -> Result<T, ProviderError>
where
    Operation: FnMut() -> Attempt,
    Attempt: Future<Output = Result<T, ProviderError>>,
{
    let mut retry_index = 0;
    let mut unreachable_index = 0;
    let mut unreachable_since: Option<Instant> = None;
    let mut timeouts = 0;
    loop {
        let outcome = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(ProviderError::Cancelled),
            outcome = operation() => outcome,
        };
        let error = match outcome {
            Ok(value) => return Ok(value),
            Err(error) => error,
        };
        if !error.is_retryable() {
            return Err(error);
        }
        let now = Instant::now();
        let unreachable = error.is_unreachable();
        let delay = if unreachable {
            let started = *unreachable_since.get_or_insert(now);
            if now.duration_since(started) >= UNREACHABLE_WINDOW {
                return Err(error);
            }
            let delay = RetryPolicy::unreachable_delay(unreachable_index, random_u64());
            unreachable_index += 1;
            delay
        } else {
            if retry_index + 1 >= policy.max_attempts {
                return Err(error);
            }
            if matches!(
                &error,
                ProviderError::Timeout {
                    phase: crate::TimeoutPhase::FirstEvent
                }
            ) {
                timeouts += 1;
                if timeouts > MAX_TIMEOUT_RETRIES {
                    return Err(error);
                }
            }
            let delay = policy.delay(retry_index, error.retry_after(), random_u64());
            retry_index += 1;
            delay
        };
        tracing::warn!(
            attempt = retry_index + 1,
            unreachable_attempt = unreachable.then_some(unreachable_index),
            code = error.code().as_str(),
            delay_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
            "retrying provider request"
        );
        tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(ProviderError::Cancelled),
            () = tokio::time::sleep(delay) => {}
        }
    }
}

fn random_u64() -> u64 {
    RandomState::new().hash_one(std::time::SystemTime::now())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::RetryPolicy;

    fn unsjittered(policy: &RetryPolicy, index: u32) -> Duration {
        policy.delay(index, None, 200)
    }

    #[test]
    fn delays_grow_and_stop_at_the_general_ceiling() {
        let policy = RetryPolicy::default();
        assert_eq!(unsjittered(&policy, 0), Duration::from_secs(2));
        assert_eq!(unsjittered(&policy, 1), Duration::from_secs(4));
        assert_eq!(unsjittered(&policy, 2), Duration::from_secs(8));
        assert_eq!(unsjittered(&policy, 3), Duration::from_secs(10));
        assert_eq!(unsjittered(&policy, 10), Duration::from_secs(10));
    }

    #[test]
    fn retry_after_is_bounded() {
        let policy = RetryPolicy::default();
        assert_eq!(
            policy.delay(0, Some(Duration::from_secs(3_600)), 0),
            Duration::from_mins(15)
        );
        assert_eq!(
            policy.delay(0, Some(Duration::from_secs(3)), 0),
            Duration::from_secs(3)
        );
    }

    #[test]
    fn unreachable_delays_grow_and_stop_at_thirty_seconds() {
        assert_eq!(RetryPolicy::unreachable_ceiling(0), Duration::from_secs(2));
        assert_eq!(RetryPolicy::unreachable_ceiling(1), Duration::from_secs(4));
        assert_eq!(RetryPolicy::unreachable_ceiling(2), Duration::from_secs(8));
        assert_eq!(RetryPolicy::unreachable_ceiling(3), Duration::from_secs(16));
        assert_eq!(RetryPolicy::unreachable_ceiling(4), Duration::from_secs(30));
    }
}
