//! What an agent does in this tab, through the tern app's server
//! (`tern_preview::automation`). It is the tab the user sees and uses, so the
//! page, its address and its size change in front of them.
//!
//! Each request ends by its deadline, with what it did or with why it did not.

use std::time::{Duration, Instant};

use serde::Deserialize;
use tern_preview::automation::{
    Acted, Ask, POLL, Page, PageState, START, World, evaluation, parse, parse_value,
};
use tern_preview::host::Detail;
use tern_preview::session::Progress;
use tern_protocol::preview_automation::{
    Action, ColorScheme, Dialog, LoadError, Picture, Readiness as Until, Snapshot, Viewport,
};

use super::viewport::fit;
use super::*;

const CLOSED: &str = "The tab was closed before this finished.";
const STARTUP_TIMEOUT: &str = "The preview browser did not finish starting in time.";
const PERSON: &str = "This tab is waiting for the person to answer a certificate or site permission question. Only they can answer in the browser tab.";
const DIALOG: &str = "The page has a dialog open and does nothing until it is answered. Read it with preview_status and answer it with preview_dialog.";
/// A page busy in a script of its own may not answer at all.
const BUSY: &str = "The page did not answer in time.";
const BLANK: &str = "The tab has no page yet. Open one with preview_navigate.";

/// How long after an agent's press what the page opens is taken for its doing.
/// A page may ask its server first, and no engine lets it open anything for
/// much longer.
const AGENTS_DOING: Duration = Duration::from_secs(5);

/// How far the tab's state was looked at: what a status says of it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TabState {
    pub url: Option<String>,
    pub title: Option<String>,
    pub loading: bool,
    pub load_error: Option<LoadError>,
    pub viewport: Viewport,
    pub color_scheme: ColorScheme,
    pub dialog: Option<Dialog>,
    pub visible: bool,
}

type Panel = WeakEntity<PreviewPanel>;

impl PreviewPanel {
    pub fn state(&self) -> TabState {
        let session = self.session.borrow();
        let load_error = if session.question().is_some() {
            Some(LoadError {
                url: session.page_url().unwrap_or_default().to_owned(),
                description: PERSON.into(),
            })
        } else {
            session.failure().map(|(url, failure)| LoadError {
                url: url.to_owned(),
                description: said(failure),
            })
        };
        TabState {
            url: session.page_url().map(str::to_owned),
            title: session.title(),
            loading: self.idle.restoring || session.navigation().loading,
            visible: self.shown && !session.is_blank() && load_error.is_none(),
            load_error,
            viewport: self.viewport.clone(),
            color_scheme: self.color_scheme,
            dialog: session.dialog().cloned(),
        }
    }

    /// Checks an open tab and, with a target, loads it as far as `until` says.
    pub fn agent_navigate(
        &mut self,
        target: Option<Target>,
        until: Until,
        deadline: Instant,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), String>> {
        let live = self.events.is_some();
        self.wake(target.is_none(), window, cx);
        let readiness = self.session.borrow().readiness();
        if let Some(why) = unavailable(readiness) {
            return Task::ready(Err(why.to_owned()));
        }
        let Some(target) = target else {
            return wait_for_host(readiness, deadline, cx);
        };
        self.sync_appearance(cx);
        let asked = target.address();
        let within = live && self.session.borrow().moves_within(&target);
        self.open(target, window, cx);
        if until == Until::None {
            return wait_for_host(readiness, deadline, cx);
        }
        cx.spawn(async move |this, cx| load(&this, &asked, within, until, deadline, cx).await)
    }

    /// Reads the page, with a picture of it when one is asked for.
    pub fn agent_snapshot(
        &mut self,
        picture: Picture,
        deadline: Instant,
        cx: &mut Context<Self>,
    ) -> Task<Result<Snapshot, String>> {
        self.sync_appearance(cx);
        if let Err(why) = self.has_page() {
            return Task::ready(Err(why));
        }
        cx.spawn(async move |this, cx| {
            let page: Page = ask(&this, &Ask::Snapshot, deadline, cx).await?;
            let mut snapshot = page.into_snapshot();
            if picture != Picture::None {
                let detail = if picture == Picture::Full {
                    Detail::Full
                } else {
                    Detail::Capped
                };
                let taken = this
                    .update(cx, |this, _| this.session.borrow_mut().picture(detail))
                    .map_err(|_| CLOSED)?;
                snapshot.screenshot = Some(answered(taken, deadline, cx).await??);
            }
            Ok(snapshot)
        })
    }

    /// Waits until the page matches all of `wanted`, an [`Ask::Matches`].
    pub fn agent_wait(
        &mut self,
        wanted: Ask,
        deadline: Instant,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), String>> {
        if let Err(why) = self.has_page() {
            return Task::ready(Err(why));
        }
        cx.spawn(async move |this, cx| {
            while Instant::now() < deadline {
                match read(&this, &wanted, deadline, cx).await {
                    Ok(answer) => {
                        if parse::<bool>(&answer)? {
                            return Ok(());
                        }
                    }
                    // A page on its way out answers nothing; the next one may.
                    Err(_) => {
                        this.update(cx, |this, _| this.has_page())
                            .map_err(|_| CLOSED)??;
                    }
                }
                cx.background_executor().timer(POLL).await;
            }
            Err("The page did not match every condition in time.".to_owned())
        })
    }

    /// Lays the page out at `viewport`, and waits until it is.
    pub fn agent_resize(
        &mut self,
        viewport: Viewport,
        deadline: Instant,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), String>> {
        let size = viewport.size();
        let readiness = self.session.borrow().readiness();
        if let Some(why) = unavailable(readiness) {
            return Task::ready(Err(why.to_owned()));
        }
        if size.is_some() && !self.shown && !crate::host::SIZED_HIDDEN {
            return Task::ready(Err(
                "This browser cannot resize a hidden tab. Show the tab with preview_open first."
                    .to_owned(),
            ));
        }
        let blank = self.session.borrow().is_blank();
        if !blank && let Err(why) = self.has_page() {
            return Task::ready(Err(why));
        }
        self.set_viewport(viewport, cx);
        // Even a blank tab must have a working host to keep the setting.
        let ready = wait_for_host(readiness, deadline, cx);
        cx.spawn(async move |this, cx| {
            ready.await?;
            loop {
                let applied = this
                    .read_with(cx, |this, _| {
                        if this.viewport.size() != size {
                            return Err("The tab was given another size.");
                        }
                        this.session.borrow().viewport_ready()
                    })
                    .map_err(|_| CLOSED)??;
                if applied {
                    break;
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(
                        "The browser did not confirm the viewport change in time.".to_owned()
                    );
                }
                cx.background_executor().timer(POLL.min(remaining)).await;
            }
            if blank {
                return Ok(());
            }
            let Some((width, height)) = size else {
                // The tab gives the page its room with the next frame.
                cx.background_executor().timer(POLL).await;
                return Ok(());
            };
            while Instant::now() < deadline {
                let state = ask::<PageState>(&this, &Ask::State, deadline, cx).await;
                // A page drawn smaller rounds by a pixel of the screen, which
                // is more of its own.
                let slack = this
                    .read_with(cx, |this, _| (1. / this.session.borrow().scale()).ceil())
                    .map_err(|_| CLOSED)? as u32;
                if let Ok(state) = state
                    && state.width.abs_diff(width) <= slack
                    && state.height.abs_diff(height) <= slack
                {
                    return Ok(());
                }
                cx.background_executor().timer(POLL).await;
            }
            Err(
                "The page did not take that size in time. Call preview_status to see its size now."
                    .to_owned(),
            )
        })
    }

    /// Does `action` once the page can take it. Answers what is selected after
    /// a select.
    pub fn agent_act(
        &mut self,
        action: Action,
        deadline: Instant,
        cx: &mut Context<Self>,
    ) -> Task<Result<Option<Vec<String>>, String>> {
        if let Err(why) = self.has_page() {
            return Task::ready(Err(why));
        }
        let action = Ask::Act {
            action,
            in_window: self.is_popup(),
        };
        let presses = action.world() == World::Press;
        cx.spawn(async move |this, cx| {
            let note_press = |cx: &mut AsyncApp| {
                if presses {
                    let now = cx.background_executor().now();
                    // The tab may have closed, which the page's answer tells.
                    let _ = this.update(cx, |this, _| this.agent_pressed = Some(now));
                }
            };
            loop {
                note_press(cx);
                let answer = read(&this, &action, deadline, cx).await;
                // The page may have kept it waiting.
                note_press(cx);
                let why = match answer {
                    Ok(answer) => match parse::<Acted>(&answer)? {
                        Acted::Done { selected } => {
                            // What it set off, such as a load, shows in the status.
                            cx.background_executor().timer(POLL).await;
                            asks(&this, cx)?;
                            return Ok(selected);
                        }
                        Acted::Wait(why) => why,
                    },
                    Err(_) if asks(&this, cx)? => return Ok(None),
                    Err(why) => {
                        return Err(format!(
                            "{why} It is not known whether this happened. Look at the page with preview_snapshot before trying again."
                        ));
                    }
                };
                if Instant::now() + POLL >= deadline {
                    return Err(format!("{why} Nothing was done."));
                }
                cx.background_executor().timer(POLL).await;
                this.update(cx, |this, _| this.has_page())
                    .map_err(|_| CLOSED)??;
            }
        })
    }

    /// Whether what the page opens now is an agent's doing, who leaves the user
    /// the keys and the page they look at.
    pub(super) fn agent_presses(&self, cx: &App) -> bool {
        let now = cx.background_executor().now();
        self.agent_pressed
            .is_some_and(|pressed| now.saturating_duration_since(pressed) < AGENTS_DOING)
    }

    /// Runs `expression` in the page and answers its value.
    pub fn agent_evaluate(
        &mut self,
        expression: String,
        await_promise: bool,
        deadline: Instant,
        cx: &mut Context<Self>,
    ) -> Task<Result<serde_json::Value, String>> {
        if let Err(why) = self.has_page() {
            return Task::ready(Err(why));
        }
        cx.spawn(async move |this, cx| {
            for as_expression in [false, true] {
                let script = evaluation(&expression, await_promise, as_expression);
                let answer = run(&this, &script, World::Page, deadline, cx).await?;
                if let Some(value) = parse_value(&answer)? {
                    return Ok(value);
                }
            }
            Err("This page does not allow scripts.".to_owned())
        })
    }

    /// The page's size in CSS pixels, none when it does not say at once.
    pub fn agent_size(&self, cx: &mut Context<Self>) -> Task<Option<(u32, u32)>> {
        if self.has_page().is_err() {
            return Task::ready(None);
        }
        cx.spawn(async move |this, cx| {
            let deadline = Instant::now() + Duration::from_secs(1);
            let state: PageState = ask(&this, &Ask::State, deadline, cx).await.ok()?;
            (state.width > 0 && state.height > 0).then_some((state.width, state.height))
        })
    }

    /// Change only this tab and wait for the engine before reporting success.
    pub fn agent_set_color_scheme(
        &mut self,
        scheme: ColorScheme,
        deadline: Instant,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), String>> {
        let readiness = self.session.borrow().readiness();
        if let Some(why) = unavailable(readiness) {
            return Task::ready(Err(why.to_owned()));
        }
        if scheme != ColorScheme::System && !crate::host::PAGE_APPEARANCE {
            return Task::ready(Err(
                "This browser shares its color scheme across tabs. A separate light or dark appearance is unavailable.".to_owned(),
            ));
        }
        let ready = wait_for_host(readiness, deadline, cx);
        if !crate::host::PAGE_APPEARANCE {
            // System is already the only choice. Do not write a shared setting.
            return ready;
        }
        if self.appearance_request.upgrade().is_some() {
            return Task::ready(Err(
                "This tab is still changing its appearance. Try again.".to_owned()
            ));
        }
        let request = Rc::new(());
        self.appearance_request = Rc::downgrade(&request);
        let current = move |tab: &Self| {
            tab.appearance_request
                .ptr_eq(&Rc::downgrade(&request))
                .then_some(())
                .ok_or_else(|| "The tab's appearance was reset.".to_owned())
        };
        cx.spawn(async move |this, cx| {
            ready.await?;
            let answer = this
                .update(cx, |this, cx| {
                    current(this)?;
                    this.dark = None;
                    Ok::<_, String>(
                        this.session
                            .borrow_mut()
                            .request_dark(page_dark(scheme, cx)),
                    )
                })
                .map_err(|_| CLOSED)??;
            let result = answered(answer, deadline, cx)
                .await
                .and_then(|result| result);
            this.update(cx, |this, cx| {
                current(this)?;
                this.appearance_request = std::rc::Weak::new();
                if result.is_ok() {
                    this.color_scheme = scheme;
                }
                // Commit the accepted preference or restore the old one.
                this.sync_appearance(cx);
                cx.notify();
                result
            })
            .map_err(|_| CLOSED)?
        })
    }

    pub(super) fn reset_color_scheme(&mut self, cx: &mut Context<Self>) {
        self.appearance_request = std::rc::Weak::new();
        self.color_scheme = ColorScheme::System;
        self.dark = None;
        self.sync_appearance(cx);
        cx.notify();
    }

    pub fn set_viewport(&mut self, viewport: Viewport, cx: &mut Context<Self>) {
        self.viewport = viewport;
        // At once, since a tab that does not show draws no frame that would.
        let size = self.viewport.size();
        let scale = size.map_or(1., |size| f64::from(fit(size, self.pane.get())));
        self.session.borrow_mut().request_viewport(size, scale);
        cx.notify();
    }

    fn has_page(&self) -> Result<(), String> {
        let session = self.session.borrow();
        if let Some(why) = unavailable(session.readiness()) {
            return Err(why.to_owned());
        }
        if session.question().is_some() {
            return Err(PERSON.into());
        }
        if let Some((url, failure)) = session.failure() {
            return Err(format!("{url} did not load: {}", said(failure)));
        }
        if session.is_blank() {
            return Err(BLANK.to_owned());
        }
        if session.dialog().is_some() {
            return Err(DIALOG.to_owned());
        }
        Ok(())
    }
}

fn unavailable(readiness: Readiness) -> Option<&'static str> {
    let text = crate::text::text(Locale::English);
    match readiness {
        Readiness::Unavailable => Some(text.unavailable_hint),
        Readiness::WebView2Missing => Some(text.webview2_missing),
        Readiness::Starting | Readiness::Ready => None,
    }
}

fn wait_for_host(
    readiness: Readiness,
    deadline: Instant,
    cx: &mut Context<PreviewPanel>,
) -> Task<Result<(), String>> {
    if readiness == Readiness::Ready {
        return Task::ready(Ok(()));
    }
    cx.spawn(async move |this, cx| {
        loop {
            let readiness = this
                .read_with(cx, |this, _| this.session.borrow().readiness())
                .map_err(|_| CLOSED)?;
            if let Some(why) = unavailable(readiness) {
                return Err(why.to_owned());
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(STARTUP_TIMEOUT.to_owned());
            }
            if readiness == Readiness::Ready {
                return Ok(());
            }
            cx.background_executor().timer(POLL.min(remaining)).await;
        }
    })
}

/// Why a page did not load, for an agent, which reads English.
fn said(failure: &tern_preview::failure::Failure) -> String {
    crate::text::text(Locale::English).failure(failure)
}

/// Waits until the load the tab just started is as far as `until`. One that
/// moves `within` the page starts none.
async fn load(
    this: &Panel,
    asked: &str,
    within: bool,
    until: Until,
    deadline: Instant,
    cx: &mut AsyncApp,
) -> Result<(), String> {
    let mut ready_since = None;
    loop {
        let (readiness, progress, failure) = this
            .update(cx, |this, _| {
                let session = this.session.borrow();
                (
                    session.readiness(),
                    session.progress(),
                    this.has_page().err(),
                )
            })
            .map_err(|_| CLOSED)?;
        let came = within || matches!(progress, Progress::Committed | Progress::Loaded);
        if came && asks(this, cx)? {
            // The page came, and its status says what it asks. A question of
            // the page before it is no sign of that.
            return Ok(());
        }
        if let Some(why) = failure {
            return Err(why);
        }
        if readiness == Readiness::Ready {
            ready_since.get_or_insert_with(Instant::now);
        }
        match progress {
            Progress::Loaded => return Ok(()),
            Progress::Committed if until == Until::DomContentLoaded => {
                let state = ask::<PageState>(this, &Ask::State, deadline, cx).await;
                if state.is_ok_and(|state| state.ready) {
                    return Ok(());
                }
            }
            // Nothing began, or the web view turned down what came, as it does
            // a file to download. The page that was there before still is.
            Progress::Idle if ready_since.is_some_and(|since| since.elapsed() >= START) => {
                let there = this
                    .update(cx, |this, _| {
                        this.session.borrow().page_url() == Some(asked)
                    })
                    .map_err(|_| CLOSED)?;
                return if within && there {
                    Ok(())
                } else {
                    Err(format!(
                        "{asked} did not open as a page. It may be a download, which the preview browser does not take."
                    ))
                };
            }
            _ => {}
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "{asked} did not finish loading in time. It is still in the tab: call preview_status or preview_snapshot to see how far it got."
            ));
        }
        cx.background_executor().timer(POLL).await;
    }
}

/// Asks the page `ask` and reads its answer.
async fn ask<T: for<'de> Deserialize<'de>>(
    this: &Panel,
    ask: &Ask,
    deadline: Instant,
    cx: &mut AsyncApp,
) -> Result<T, String> {
    parse(&read(this, ask, deadline, cx).await?)
}

async fn read(
    this: &Panel,
    ask: &Ask,
    deadline: Instant,
    cx: &mut AsyncApp,
) -> Result<String, String> {
    run(this, &ask.script(), ask.world(), deadline, cx).await
}

async fn run(
    this: &Panel,
    script: &str,
    world: World,
    deadline: Instant,
    cx: &mut AsyncApp,
) -> Result<String, String> {
    // A recreated host can be ready before it has the document. In
    // particular, never evaluate an action against its initial blank page.
    while this
        .read_with(cx, |this, _| this.idle.restoring)
        .map_err(|_| CLOSED)?
    {
        if asks(this, cx)? {
            return Err(DIALOG.to_owned());
        }
        if Instant::now() >= deadline {
            return Err(BUSY.to_owned());
        }
        cx.background_executor().timer(POLL).await;
    }
    let mut answer = this
        .update(cx, |this, _| {
            this.has_page()?;
            Ok::<_, String>(this.session.borrow_mut().evaluate(script, world))
        })
        .map_err(|_| CLOSED)??;
    loop {
        let look = cx.background_executor().timer(POLL);
        tokio::select! {
            biased;
            answer = &mut answer => return answer.map_err(|_| CLOSED.to_owned())?,
            () = look => {}
        }
        // A page that waits for an answer runs nothing else.
        if asks(this, cx)? {
            return Err(DIALOG.to_owned());
        }
        if Instant::now() >= deadline {
            return Err(BUSY.to_owned());
        }
    }
}

/// Whether the page waits on a dialog.
fn asks(this: &Panel, cx: &mut AsyncApp) -> Result<bool, String> {
    this.read_with(cx, |this, _| {
        let session = this.session.borrow();
        if session.question().is_some() {
            Err(PERSON.to_owned())
        } else {
            Ok(session.dialog().is_some())
        }
    })
    .map_err(|_| CLOSED.to_owned())?
}

/// What the web view answers by `deadline`. A page busy in a script of its own
/// may not answer at all.
async fn answered<T>(
    answer: tokio::sync::oneshot::Receiver<T>,
    deadline: Instant,
    cx: &mut AsyncApp,
) -> Result<T, String> {
    let left = deadline.saturating_duration_since(Instant::now());
    let timer = cx.background_executor().timer(left);
    tokio::select! {
        answer = answer => answer.map_err(|_| CLOSED.to_owned()),
        () = timer => Err(BUSY.to_owned()),
    }
}
