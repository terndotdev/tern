//! One idle-sleep request for the server. Only committed work matters, not which
//! client sent it, which thread is on screen, or whether any client is still here.

mod activity;
#[cfg(target_os = "linux")]
#[path = "power/linux.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "power/macos.rs"]
mod platform;
#[cfg(windows)]
#[path = "power/windows.rs"]
mod platform;

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tern_protocol::server::PreventSleep;
use tern_server::own::{Settings, db::Database};
use tokio::time::{Instant, sleep_until, timeout};

// Bound the number of snapshots during streaming. Only sample power while
// there is work, never on every token or while the server is idle.
const COALESCE: Duration = Duration::from_millis(200);
const POWER_CHECK: Duration = Duration::from_secs(5);
const OS_TIMEOUT: Duration = Duration::from_secs(2);

trait Power {
    type Request;
    async fn plugged_in(&self) -> Result<bool, &'static str>;
    async fn acquire(&self) -> Result<Self::Request, &'static str>;
    async fn release(&self, request: Self::Request) {
        drop(request);
    }
    fn valid(&self, _request: &mut Self::Request) -> bool {
        true
    }
}

struct Policy<P: Power> {
    power: P,
    request: Option<P::Request>,
    warning: Option<&'static str>,
}

impl<P: Power> Policy<P> {
    async fn update(&mut self, mode: PreventSleep, active: bool) {
        let eligible = match (active, mode) {
            (false, _) | (_, PreventSleep::Off) => Ok(false),
            (true, PreventSleep::Always) => Ok(true),
            (true, PreventSleep::PluggedIn) => timeout(OS_TIMEOUT, self.power.plugged_in())
                .await
                .unwrap_or(Err("power source check timed out")),
        };
        let mut warning = eligible.err();
        if self
            .request
            .as_mut()
            .is_some_and(|request| eligible != Ok(true) || !self.power.valid(request))
            && let Some(request) = self.request.take()
            && timeout(OS_TIMEOUT, self.power.release(request))
                .await
                .is_err()
        {
            warning = Some("releasing the sleep request timed out");
        }
        if eligible == Ok(true) && self.request.is_none() {
            match timeout(OS_TIMEOUT, self.power.acquire()).await {
                Ok(Ok(request)) => self.request = Some(request),
                Ok(Err(reason)) => warning = Some(reason),
                Err(_) => warning = Some("sleep request timed out"),
            }
        }
        if let Some(reason) = warning
            && self.warning != warning
        {
            tracing::warn!(
                reason,
                "Cannot manage idle sleep. Check system power settings. Agent work continues."
            );
        }
        self.warning = warning;
    }
}

fn mode(settings: &Value) -> PreventSleep {
    serde_json::from_value(settings["preventSleep"].clone()).unwrap_or(PreventSleep::Off)
}

pub(super) async fn run(db: Arc<Database>, settings: Arc<Settings>) {
    monitor(db, settings, platform::Native).await;
}

async fn monitor(db: Arc<Database>, settings: Arc<Settings>, power: impl Power) {
    let mut writes = db.changes();
    let mut changes = settings.subscribe();
    let mut policy = Policy {
        power,
        request: None,
        warning: None,
    };
    let mut mode_now = mode(&settings.current());
    let mut active = false;
    let mut next_check = Instant::now();
    let mut failed = false;
    loop {
        writes.borrow_and_update();
        let working = if mode_now == PreventSleep::Off {
            Ok(false)
        } else {
            let db = db.clone();
            tokio::task::spawn_blocking(move || db.snapshot(activity::working))
                .await
                .map_err(|_| ())
                .and_then(|result| result.map_err(|_| ()))
        };
        if working.is_err() && !failed {
            tracing::warn!(
                "Cannot read active work. Releasing idle sleep prevention and retrying."
            );
        }
        failed = working.is_err();
        let was_active = active;
        active = working.unwrap_or(false);
        if was_active != active || Instant::now() >= next_check {
            policy.update(mode_now, active).await;
            next_check = Instant::now() + POWER_CHECK;
        }
        tokio::select! {
            _ = changes.recv() => {
                mode_now = mode(&settings.current());
                next_check = Instant::now();
            }
            _ = writes.changed(), if mode_now != PreventSleep::Off => {
                tokio::time::sleep(COALESCE).await;
            }
            _ = sleep_until(next_check), if active || failed => {}
        }
    }
}

#[cfg(test)]
mod tests;
