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
        let stopped = || UsageReadError::new(READ_SCAN_FAILED, "The usage scan stopped.");
        result.changed().await.map_err(|_| stopped())?;
        result.borrow().clone().ok_or_else(stopped)?
    }
}

#[cfg(test)]
mod tests {
    use std::task::{Context, Waker};
    use std::time::Duration;

    use tokio::time::timeout;

    use super::*;

    fn request() -> Request {
        Request {
            input: serde_json::from_value(serde_json::json!({
                "timeZone":"UTC", "sinceDay":"2026-03-01", "untilDay":"2026-03-01"
            }))
            .unwrap(),
            resolved: Resolved::default(),
            state_dir: None,
            custom_prices: UsageModelPrices::default(),
        }
    }

    fn pending_scan(usage: &Usage) -> watch::Sender<Option<Answer>> {
        let (send, result) = watch::channel(None);
        usage
            .inflight
            .0
            .try_lock()
            .unwrap()
            .push((Arc::new(request()), result));
        send
    }

    #[tokio::test]
    async fn interrupted_scan_releases_both_waiters_and_allows_retry() {
        let usage = Usage::new("host".into());
        let send = pending_scan(&usage);
        let mut first = Box::pin(usage.shared(request()));
        let mut second = Box::pin(usage.shared(request()));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(first.as_mut().poll(&mut cx).is_pending());
        assert!(second.as_mut().poll(&mut cx).is_pending());
        assert_eq!(send.receiver_count(), 3);
        // Model the detached task exiting before it publishes an answer.
        drop(send);
        timeout(Duration::from_secs(5), async {
            let expected = UsageReadError::new(READ_SCAN_FAILED, "The usage scan stopped.");
            assert_eq!(first.await.unwrap_err(), expected);
            assert_eq!(second.await.unwrap_err(), expected);
            usage.shared(request()).await.unwrap();
            assert!(usage.inflight.0.lock().await.is_empty());
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn missing_answer_fails_but_a_published_error_is_preserved() {
        let usage = Usage::new("host".into());
        let error = UsageReadError::new(READ_INVALID_WINDOW, "invalid test window");
        let stopped = UsageReadError::new(READ_SCAN_FAILED, "The usage scan stopped.");
        // Only the test sender can notify with None.
        for (answer, expected) in [(None, stopped), (Some(Err(error.clone())), error)] {
            let send = pending_scan(&usage);
            let mut waiter = Box::pin(usage.shared(request()));
            let mut cx = Context::from_waker(Waker::noop());
            assert!(waiter.as_mut().poll(&mut cx).is_pending());
            send.send_replace(answer);
            drop(send);
            let result = timeout(Duration::from_secs(5), waiter).await.unwrap();
            assert_eq!(result.unwrap_err(), expected);
        }
    }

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
        timeout(Duration::from_secs(5), async {
            second.await.unwrap();
            provisional.await.unwrap();
            assert!(usage.inflight.0.lock().await.is_empty());
        })
        .await
        .unwrap();
    }
}
