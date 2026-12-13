//! Join identical reads on this server only. The task owns the scan so losing a waiter
//! cannot cancel other callers' work or leave the cache half updated.

use super::*;
use tokio::sync::watch;

type Answer = Result<UsageSummary, UsageReadError>;
type Pending = (Arc<Request>, watch::Receiver<Option<Answer>>);

#[derive(PartialEq)]
pub(super) struct Request {
    pub input: UsageSummaryInput,
    pub resolved: Resolved,
    pub state_dir: Option<PathBuf>,
    pub custom_prices: UsageModelPrices,
}

#[derive(Default)]
pub(super) struct Inflight(Mutex<Vec<Pending>>);

impl Usage {
    pub(super) async fn shared(&self, request: Request) -> Answer {
        let mut pending = self.inflight.0.lock().await;
        pending.retain(|(_, result)| result.has_changed().is_ok());
        let mut result = if let Some((_, result)) = pending.iter().find(|(key, _)| **key == request)
        {
            result.clone()
        } else {
            let (send, result) = watch::channel(None);
            let request = Arc::new(request);
            pending.push((request.clone(), result.clone()));
            let usage = self.clone();
            tokio::spawn(async move {
                let answer = usage.scan(request.clone(), None).await;
                let mut pending = usage.inflight.0.lock().await;
                pending.retain(|(key, _)| !Arc::ptr_eq(key, &request));
                send.send_replace(Some(answer));
            });
            result
        };
        drop(pending);
        result
            .changed()
            .await
            .map_err(|_| UsageReadError::new(READ_SCAN_FAILED, "The usage scan stopped."))?;
        result.borrow().clone().expect("a completed scan")
    }
}

#[cfg(test)]
mod tests {
    use std::task::{Context, Waker};

    use super::*;

    #[tokio::test]
    async fn equal_waiters_share_work_and_cancelling_the_first_does_not_cancel_the_scan() {
        let usage = Usage::new("host".into());
        let state = tempfile::tempdir().unwrap();
        let request = |wait| {
            let input = serde_json::from_value(serde_json::json!({
                "timeZone":"UTC", "sinceDay":"2026-03-01", "untilDay":"2026-03-01",
                "awaitRefresh":wait, "provisional":true
            }))
            .unwrap();
            usage.summary(
                input,
                Resolved::default(),
                state.path(),
                UsageModelPrices::default(),
            )
        };
        // Register all the requests before letting the current-thread runtime run any scan.
        let mut first = Box::pin(request(true));
        let mut second = Box::pin(request(true));
        let mut provisional = Box::pin(request(false));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(first.as_mut().poll(&mut cx).is_pending());
        assert!(second.as_mut().poll(&mut cx).is_pending());
        assert!(provisional.as_mut().poll(&mut cx).is_pending());
        assert_eq!(usage.inflight.0.try_lock().unwrap().len(), 2);
        drop(first);
        second.await.unwrap();
        provisional.await.unwrap();
        assert!(usage.inflight.0.lock().await.is_empty());
    }
}
