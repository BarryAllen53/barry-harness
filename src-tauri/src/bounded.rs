use std::{future::Future, time::Duration};

pub async fn within<T>(
    budget: Duration,
    work: impl Future<Output = T> + Send + 'static,
) -> Option<T>
where
    T: Send + 'static,
{
    let task = tauri::async_runtime::spawn(work);
    match tokio::time::timeout(budget, task).await {
        Ok(Ok(value)) => Some(value),
        Ok(Err(error)) => {
            tracing::warn!(%error, "a step that runs beside the turn ended abnormally");
            None
        }
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::within;
    use std::{
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        time::{Duration, Instant},
    };

    #[tokio::test]
    async fn work_that_finishes_in_time_returns_its_value() {
        assert_eq!(within(Duration::from_secs(5), async { 7 }).await, Some(7));
    }

    #[tokio::test]
    async fn slow_work_is_left_behind_but_keeps_running() {
        let finished = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&finished);
        let started = Instant::now();
        let outcome = within(Duration::from_millis(20), async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            flag.store(true, Ordering::SeqCst);
        })
        .await;
        assert!(outcome.is_none());
        assert!(started.elapsed() < Duration::from_millis(150));
        assert!(!finished.load(Ordering::SeqCst));
        let deadline = Instant::now() + Duration::from_secs(5);
        while !finished.load(Ordering::SeqCst) {
            assert!(Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}
