//! The tab outlives its browser. A short trip to another thread costs no
//! reload. A tab opened behind the others also starts out hidden.

use std::time::{Duration, Instant};

use tern_preview::automation::World;
use tern_preview::session::Progress;
use tern_protocol::attachments::CreateAssetUrlInput;
use tokio::sync::oneshot;

use super::*;
use crate::prefs;

const CHECK_PAGE: Duration = Duration::from_millis(300);

#[derive(Default)]
pub(super) struct Idle {
    /// There while the tab waits to be discarded, also while the user has that
    /// turned off.
    timer: Option<Task<()>>,
    /// Since when it waits.
    since: Option<Instant>,
    pub(super) selected: bool,
    users: usize,
    scroll: Option<(f64, f64)>,
    parked: Option<Target>,
    pub(super) resetting: bool,
    pub(super) restoring: bool,
    pub(super) renewing: Option<Task<()>>,
    pub(super) source: Option<(Backend, CreateAssetUrlInput)>,
}

impl Idle {
    pub(super) fn cancel_restore(&mut self) {
        self.scroll = None;
        self.restoring = false;
        self.renewing = None;
    }

    /// Waits for nothing any more.
    pub(super) fn stop(&mut self) {
        self.timer = None;
        self.cancel_restore();
    }
}

/// While held, this tab cannot be discarded.
#[must_use]
pub struct AgentUse {
    _guard: oneshot::Sender<()>,
}

impl PreviewPanel {
    pub(super) fn watch_edits(&self) {
        drop(
            self.session
                .borrow_mut()
                .evaluate(include_str!("edits.js"), World::Tern),
        );
    }

    /// Keep this guard through the last read of the tab. Cancellation and
    /// errors release it too. Concurrent requests share the same browser.
    pub fn agent_use(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AgentUse {
        self.idle.users += 1;
        self.idle.timer = None;
        self.wake(true, window, cx);
        let (guard, released) = oneshot::channel::<()>();
        cx.spawn(async move |this, cx| {
            let _ = released.await;
            let _ = this.update(cx, |this, cx| {
                this.idle.users -= 1;
                this.schedule_discard(cx);
            });
        })
        .detach();
        AgentUse { _guard: guard }
    }

    pub(super) fn schedule_discard(&mut self, cx: &mut Context<Self>) {
        self.idle.timer = None;
        self.start_idle_timer(cx);
    }

    pub(super) fn start_idle_timer(&mut self, cx: &mut Context<Self>) {
        if self.idle.timer.is_some() || !self.can_discard() {
            return;
        }
        let now = cx.background_executor().now();
        self.idle.since = Some(now);
        self.wait_to_discard(now, cx);
    }

    /// Waits for as long as the user set now, which also holds for a tab hidden by
    /// then. What it waited already counts.
    pub(super) fn follow_idle_time(&mut self, cx: &mut Context<Self>) {
        let Some(since) = self.idle.since.filter(|_| self.idle.timer.is_some()) else {
            return;
        };
        self.idle.timer = None;
        if self.can_discard() {
            self.wait_to_discard(since, cx);
        }
    }

    fn wait_to_discard(&mut self, since: Instant, cx: &mut Context<Self>) {
        let Some(idle) = prefs::unload_after(cx) else {
            self.idle.timer = Some(Task::ready(()));
            return;
        };
        let waited = cx
            .background_executor()
            .now()
            .saturating_duration_since(since);
        self.idle.timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(idle.saturating_sub(waited))
                .await;
            let Ok((target, check)) = this.update(cx, |this, _| {
                let mut session = this.session.borrow_mut();
                let target = this.restorable(&session);
                let check =
                    (target.is_some() && session.failure().is_none() && session.dialog().is_none())
                        .then(|| session.evaluate(include_str!("idle.js"), World::Tern));
                (target, check)
            }) else {
                return;
            };
            let needs_answer = check.is_some();
            let scroll = if let Some(check) = check {
                let timer = cx.background_executor().timer(CHECK_PAGE);
                tokio::select! {
                    answer = check => answer.ok().and_then(Result::ok)
                        .and_then(|value| serde_json::from_str(&value).ok()).flatten(),
                    () = timer => None,
                }
            } else {
                None
            };
            let _ = this.update(cx, |this, cx| {
                this.idle.timer = None;
                if !this.can_discard() {
                    return;
                }
                // Only a clean document answers with a position. Keep edits
                // and err on the side of keeping a page that did not answer.
                if (needs_answer && scroll.is_none())
                    || this.restorable(&this.session.borrow()) != target
                {
                    this.start_idle_timer(cx);
                    return;
                }
                if target.is_some() || this.session.borrow().is_blank() {
                    this.idle.parked = target;
                    this.discard(scroll, cx);
                }
            });
        }));
    }

    fn restorable(&self, session: &Session) -> Option<Target> {
        let target = session.resume_target()?;
        // Only the original file has a resource we can ask the server to
        // sign again. Keep its anchors and relative pages in their browser.
        if let Some((_, served)) = &self.served
            && let Target::Web(url) = &target
            && url::Url::parse(url).is_ok_and(|url| url.path().starts_with("/api/assets/"))
            && (served != &target || self.idle.source.is_none())
        {
            return None;
        }
        Some(target)
    }

    fn can_discard(&self) -> bool {
        let session = self.session.borrow();
        !self.idle.selected
            // WebView2 ends InPrivate when the last controller closes.
            && !(crate::host::USES_WEBVIEW2 && self.profile() == tern_preview::profiles::Profile::Incognito)
            // A page that waits for its window, or is in one, would come back as
            // another, which the other cannot hear.
            && self.popups.is_empty()
            && !self.is_popup()
            && self.idle.users == 0
            && self.events.is_some()
            && session.dialog().is_none()
            && session.question().is_none()
            && !session.asks_for_files()
            && session.readiness() == Readiness::Ready
    }

    pub(super) fn discard(&mut self, scroll: Option<(f64, f64)>, cx: &mut Context<Self>) {
        self.events = None;
        self.idle.cancel_restore();
        self.idle.scroll = scroll;
        self.page = None;
        #[cfg(target_os = "linux")]
        {
            self.raster_subscriptions.clear();
            if let Some((page, _, _)) = self.raster.take() {
                page.release(cx);
            }
        }
        self.session
            .borrow_mut()
            .replace_view(Box::new(crate::host::Unavailable));
        self.dark = None;
        cx.notify();
    }

    #[cfg(target_os = "linux")]
    pub(super) fn attach_raster(
        &mut self,
        pending: Option<crate::host::linux::PendingPage>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(pending) = pending {
            let (raster, damage, subscriptions) = pending.attach(window, cx);
            let focus = cx.focus_handle();
            self.raster_subscriptions.extend(subscriptions);
            self.raster_subscriptions
                .push(cx.on_blur(&focus, window, |this, _, _| {
                    this.session.borrow_mut().blur()
                }));
            self.raster = Some((raster, focus, damage));
        }
    }

    /// An explicit navigation replaces the old page without loading it first.
    pub(super) fn wake(&mut self, restore: bool, window: &mut Window, cx: &mut Context<Self>) {
        // A window that is closing gets no other web view.
        if self.events.is_some() || self.is_popup() || self.idle.resetting {
            return;
        }
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        let host = crate::host::open(window, cx, sender, crate::host::Shows::Tab(self.profile()));
        self.attach(host, receiver, restore, window, cx);
    }

    pub(super) fn attach(
        &mut self,
        host: crate::host::Host,
        receiver: tokio::sync::mpsc::UnboundedReceiver<HostEvent>,
        restore: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.session.borrow_mut().replace_view(host.web_view);
        self.page = host.page;
        #[cfg(target_os = "linux")]
        self.attach_raster(host.raster, window, cx);
        self.listen(receiver, window, cx);
        self.sync_appearance(cx);
        self.schedule_discard(cx);
        let target = self.idle.parked.take();
        if !restore
            || matches!(
                self.session.borrow().readiness(),
                Readiness::Unavailable | Readiness::WebView2Missing
            )
        {
            return;
        }
        if let Some(target) = target {
            self.resume_page(target, window, cx);
        }
    }

    pub(super) fn resume_page(
        &mut self,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.idle.restoring = true;
        if self
            .served
            .as_ref()
            .is_some_and(|(_, page)| *page == target)
            && let Some((backend, input)) = &self.idle.source
        {
            let answer = backend.asset_url(input.clone());
            self.idle.renewing = Some(cx.spawn_in(window, async move |this, cx| {
                let timer = cx.background_executor().timer(Duration::from_secs(10));
                let url = tokio::select! {
                    answer = answer => answer.ok().and_then(Result::ok),
                    () = timer => None,
                };
                let _ = this.update_in(cx, |this, window, cx| {
                    this.idle.renewing = None;
                    if let Some(url) = url
                        && let Some((_, page)) = &mut this.served
                    {
                        *page = Target::Web(url);
                        this.session.borrow_mut().renew(page.clone());
                    } else {
                        this.receive(
                            HostEvent::Failed {
                                url: target.address(),
                                failure: tern_preview::failure::Failure::FileMissing,
                            },
                            window,
                            cx,
                        );
                    }
                });
            }));
        } else {
            self.session.borrow_mut().resume(target);
        }
    }

    pub(super) fn finish_restore(&mut self) {
        if !self.idle.restoring {
            return;
        }
        let mut session = self.session.borrow_mut();
        if session.failure().is_some()
            || matches!(
                session.readiness(),
                Readiness::Unavailable | Readiness::WebView2Missing
            )
        {
            self.idle.cancel_restore();
        } else if session.progress() == Progress::Loaded {
            self.idle.restoring = false;
            if let Some((x, y)) = self.idle.scroll.take() {
                // Only numbers from JSON enter the script. It runs before
                // the next automation query on this document.
                drop(session.evaluate(&format!("scrollTo({x}, {y}); return ''"), World::Tern));
            }
        }
    }
}
