//! A new WebKitNetworkSession alone still resumes TLS in the old network
//! process. Pin the child before trusting a leaf, then wait for its natural
//! exit after dropping the session. Never send it a signal or trust a delay.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::os::fd::OwnedFd;
use std::time::{Duration, Instant};
use tern_preview::profiles::Profile;

use gpui_kit::{App, Global, Task};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::process::{Pid, PidfdFlags, pidfd_open};

use crate::host::ClearError;

pub(crate) struct ReleaseViews {
    pub id: Profile,
    pub restart: bool,
}
impl Global for ReleaseViews {}

thread_local! {
    static TRUST: RefCell<HashMap<Profile, Trust>> = RefCell::default();
    static BLOCKED: RefCell<HashMap<Profile, bool>> = RefCell::default();
}

enum Trust {
    Child(OwnedFd),
    Unknown,
}

pub(crate) fn blocked(id: Profile) -> bool {
    restart_required(id).is_some()
}

pub(crate) fn restart_required(id: Profile) -> Option<bool> {
    BLOCKED.with_borrow(|blocked| blocked.get(&id).copied())
}

// InPrivate can end without a site-data clear. Only drop its filters once
// the process that could resume the previous session has actually exited.
pub(super) fn reap_private() {
    let id = Profile::Incognito;
    let ended = TRUST.with_borrow_mut(|all| {
        if matches!(all.get(&id), Some(Trust::Child(handle)) if exited(handle) == Some(true)) {
            all.remove(&id);
            return true;
        }
        false
    });
    if ended {
        super::isolation::released(id);
    }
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

pub(super) fn trusting(id: Profile) {
    TRUST.with_borrow_mut(|trust| {
        if !trust.contains_key(&id)
            || matches!(trust.get(&id), Some(Trust::Child(handle)) if exited(handle) == Some(true))
        {
            trust.insert(id, child().map_or(Trust::Unknown, Trust::Child));
        }
    });
}

pub(in crate::host) fn release(id: Profile, cx: &mut App) -> Task<Result<(), ClearError>> {
    if blocked(id) {
        return Task::ready(Err(ClearError::Restart));
    }
    let Some(trust) = TRUST.with_borrow_mut(|all| all.remove(&id)) else {
        return Task::ready(Ok(()));
    };

    // The guard survives timeout and cancellation. No new view may use a
    // resumed connection while another tab, popup or page holds it open.
    BLOCKED.with_borrow_mut(|all| all.insert(id, false));
    super::storage::release(id);
    cx.set_global(ReleaseViews { id, restart: false });
    cx.spawn(async move |cx| {
        if let Trust::Child(handle) = trust {
            let deadline = Instant::now() + Duration::from_secs(4);
            while Instant::now() < deadline {
                match exited(&handle) {
                    Some(true) => {
                        super::isolation::released(id);
                        BLOCKED.with_borrow_mut(|all| all.remove(&id));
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
        BLOCKED.with_borrow_mut(|all| all.insert(id, true));
        cx.update(|cx| cx.set_global(ReleaseViews { id, restart: true }));
        Err(ClearError::Restart)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    async fn only_a_used_exception_requires_proof_of_exit(cx: &mut TestAppContext) {
        let id = Profile::Original;
        assert_eq!(cx.update(|cx| release(id, cx)).await, Ok(()));
        assert!(!blocked(id));
        TRUST.with_borrow_mut(|all| all.insert(id, Trust::Unknown));
        assert_eq!(
            cx.update(|cx| release(id, cx)).await,
            Err(ClearError::Restart)
        );
        assert!(blocked(id));
        assert!(!blocked(Profile::Incognito));
        assert!(super::super::storage::session(crate::host::Storage::Shared(id)).is_none());
        assert_eq!(
            cx.update(|cx| release(id, cx)).await,
            Err(ClearError::Restart)
        );
        BLOCKED.with_borrow_mut(|all| all.remove(&id));
    }
}
