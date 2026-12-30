//! A new WebKitNetworkSession alone still resumes TLS in the old network
//! process. Pin the child before trusting a leaf, then wait for its natural
//! exit after dropping the session. Never send it a signal or trust a delay.

use std::cell::{Cell, RefCell};
use std::fs;
use std::os::fd::OwnedFd;
use std::time::{Duration, Instant};

use gpui_kit::{App, Global, Task};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::process::{Pid, PidfdFlags, pidfd_open};

use crate::host::ClearError;

pub(crate) struct ReleaseViews {
    pub restart: bool,
}
impl Global for ReleaseViews {}

thread_local! {
    static TRUST: RefCell<Trust> = const { RefCell::new(Trust::Unused) };
    static BLOCKED: Cell<bool> = const { Cell::new(false) };
}

enum Trust {
    Unused,
    Child(OwnedFd),
    Unknown,
}

pub(crate) fn blocked() -> bool {
    BLOCKED.get()
}

/// The task's own children only. Linux truncates comm to 15 bytes. An
/// ambiguous list or an unavailable pidfd cannot prove a reset later.
fn child() -> Option<OwnedFd> {
    let mut found = None;
    for id in fs::read_to_string("/proc/thread-self/children")
        .ok()?
        .split_whitespace()
    {
        let pid = Pid::from_raw(id.parse().ok()?)?;
        if fs::read_to_string(format!("/proc/{id}/comm"))
            .ok()?
            .trim_end()
            == "WebKitNetworkPr"
        {
            let handle = pidfd_open(pid, PidfdFlags::empty()).ok()?;
            if found.is_some()
                || exited(&handle) != Some(false)
                || fs::read_to_string(format!("/proc/{id}/comm"))
                    .ok()?
                    .trim_end()
                    != "WebKitNetworkPr"
            {
                return None;
            }
            found = Some(handle);
        }
    }
    found
}

fn exited(handle: &OwnedFd) -> Option<bool> {
    let mut fds = [PollFd::new(handle, PollFlags::IN)];
    match poll(&mut fds, Some(&Timespec::default())).ok()? {
        0 => Some(false),
        1 if fds[0].revents().contains(PollFlags::IN) => Some(true),
        _ => None,
    }
}

pub(super) fn trusting() {
    TRUST.with_borrow_mut(|trust| {
        if matches!(trust, Trust::Unused)
            || matches!(trust, Trust::Child(handle) if exited(handle) == Some(true))
        {
            *trust = child().map_or(Trust::Unknown, Trust::Child);
        }
    });
}

pub(in crate::host) fn release(cx: &mut App) -> Task<Result<(), ClearError>> {
    if BLOCKED.get() {
        return Task::ready(Err(ClearError::Restart));
    }
    let trust = TRUST.replace(Trust::Unused);
    if matches!(trust, Trust::Unused) {
        return Task::ready(Ok(()));
    }

    // The guard survives timeout and cancellation. No new view may use a
    // resumed connection while another tab, popup or page holds it open.
    BLOCKED.set(true);
    super::storage::forget_certificates();
    cx.set_global(ReleaseViews { restart: false });
    cx.spawn(async move |cx| {
        if let Trust::Child(handle) = trust {
            let deadline = Instant::now() + Duration::from_secs(4);
            while Instant::now() < deadline {
                match exited(&handle) {
                    Some(true) => {
                        super::isolation::released();
                        BLOCKED.set(false);
                        return Ok(());
                    }
                    Some(false) => {
                        cx.background_executor()
                            .timer(Duration::from_millis(25))
                            .await
                    }
                    None => break,
                }
            }
        }
        cx.update(|cx| cx.set_global(ReleaseViews { restart: true }));
        Err(ClearError::Restart)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    async fn only_a_used_exception_requires_proof_of_exit(cx: &mut TestAppContext) {
        assert_eq!(cx.update(release).await, Ok(()));
        assert!(!blocked());
        TRUST.set(Trust::Unknown);
        assert_eq!(cx.update(release).await, Err(ClearError::Restart));
        assert!(blocked());
        assert!(super::super::storage::session(crate::host::Storage::Shared).is_none());
        assert_eq!(cx.update(release).await, Err(ClearError::Restart));
        BLOCKED.set(false);
    }
}
