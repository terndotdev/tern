//! Signing an agent's MCP server in, from the notice that says it needs it or
//! from the server's row in the settings: the dialog that opens the approval
//! page and takes back the address the browser landed on.
//!
//! Ported from `McpSignInAction` in
//! `upstream/apps/web/src/components/chat/McpSignInAction.tsx`.

use tern_conversation::mcp::{Asked, Attempt, NoticeState, Notices, Outcome, Phase, SignIn};
use tern_conversation_view::text as conversation_text;
use tern_protocol::mcp::{
    McpSignInCompleteInput, McpSignInCompleteResult, McpSignInStartInput, McpSignInStartResult,
};
use tokio::sync::oneshot;

use super::*;

impl Workspace {
    /// Opens the sign-in for `target`, from the notice raised at
    /// `notice_at`, and starts it.
    pub(super) fn open_mcp_sign_in(
        &mut self,
        target: McpSignInStartInput,
        notice_at: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(backend) = self.backend().cloned() else {
            return;
        };
        let dialog =
            cx.new(|cx| McpSignInDialog::new(target.clone(), notice_at, backend, window, cx));
        dialog.update(cx, |dialog, cx| dialog.begin(window, cx));
        let title =
            SharedString::from((conversation_text::t(cx).mcp_sign_in_title)(&target.server));
        window.open_dialog(cx, move |modal, _, cx| {
            let t = conversation_text::t(cx);
            let state = dialog.read(cx);
            let callback = state.input.read(cx).value();
            let retry = state.flow.url().is_none()
                && matches!(state.flow.phase(), Some(Phase::Failed { .. }));
            let ready = state.flow.can_finish(&callback);
            let finishing = matches!(state.flow.phase(), Some(Phase::Finishing { .. }));
            let (confirm, act) = (dialog.clone(), dialog.clone());
            let action = if retry {
                Button::new("mcp-sign-in-retry")
                    .primary()
                    .label(t.mcp_try_again)
                    .on_click(move |_, window, cx| {
                        act.update(cx, |dialog, cx| dialog.begin(window, cx))
                    })
            } else {
                Button::new("mcp-sign-in-finish")
                    .primary()
                    .label(t.mcp_finish_sign_in)
                    .disabled(!ready)
                    .loading(finishing)
                    .on_click(move |_, window, cx| {
                        act.update(cx, |dialog, cx| dialog.finish(window, cx))
                    })
            };
            tern_ui::surfaces::dialog(modal, cx)
                .title(title.clone())
                .child(dialog.clone())
                .on_ok(move |_, window, cx| {
                    confirm.update(cx, |dialog, cx| dialog.finish(window, cx));
                    false
                })
                .footer(
                    DialogFooter::new()
                        .child(tern_ui::surfaces::dialog_cancel(t.cancel))
                        .child(action),
                )
        });
    }

    /// The latest notice on this server's threads that asked `server` to
    /// sign in, and where its sign-in is.
    fn mcp_sign_in_request(&self, server: &str, cx: &App) -> Option<(Asked, NoticeState)> {
        let (asked, state) = cx.try_global::<McpSignIns>()?.0.request(server)?;
        let thread = &asked.target.thread_id;
        #[cfg(debug_assertions)]
        let made_up = asked.target.provider_thread_id.as_str()
            == crate::thread_view::DEBUG_MCP_PROVIDER_THREAD;
        #[cfg(not(debug_assertions))]
        let made_up = false;
        // A notice on another server's thread cannot sign in through this one.
        let here = made_up || self.shell().threads.iter().any(|row| &row.id == thread);
        here.then(|| (asked.clone(), state))
    }
}

/// The MCP sign-ins this run of tern has seen, shared by the conversation's
/// notices and the settings' rows, so each says where a sign-in is wherever
/// it was started.
#[derive(Default)]
pub struct McpSignIns(pub Notices);

impl Global for McpSignIns {}

/// Changes where the MCP sign-ins are. The notices and the settings redraw.
pub(crate) fn update_mcp_notices(cx: &mut App, change: impl FnOnce(&mut Notices)) {
    cx.update_default_global::<McpSignIns, _>(|sign_ins, _| change(&mut sign_ins.0));
}

/// The latest notice on the active server's threads that asked `server` to
/// sign in, and where its sign-in is, for the settings.
pub(crate) fn mcp_sign_in_request(server: &str, cx: &App) -> Option<(Asked, NoticeState)> {
    let workspace = cx.try_global::<Links>()?.0.upgrade()?;
    workspace.read(cx).mcp_sign_in_request(server, cx)
}

/// Opens the sign-in `request` asked for, from the settings.
pub(crate) fn sign_in_from_settings(request: Asked, window: &mut Window, cx: &mut App) {
    let Some(Links(workspace)) = cx.try_global::<Links>() else {
        return;
    };
    let workspace = workspace.clone();
    let _ = workspace.update(cx, |workspace, cx| {
        workspace.open_mcp_sign_in(request.target, request.at, window, cx)
    });
}

/// The dialog's content: where the sign-in is, the page to approve on, and
/// the field for the address the browser landed on.
struct McpSignInDialog {
    target: McpSignInStartInput,
    /// ISO 8601, the server's time: when the notice was raised.
    notice_at: Option<String>,
    backend: Backend,
    flow: SignIn,
    input: Entity<InputState>,
    _task: Option<Task<()>>,
    _input_events: Subscription,
}

impl McpSignInDialog {
    fn new(
        target: McpSignInStartInput,
        notice_at: Option<String>,
        backend: Backend,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("http://localhost:…"));
        // The footer's button follows what the field holds.
        let input_events = cx.subscribe_in(&input, window, |_, _, event, window, cx| {
            if let InputEvent::Change = event {
                window.refresh();
                cx.notify();
            }
        });
        // Putting the dialog away tells the notice the sign-in stopped.
        let (thread, server) = (target.thread_id.clone(), target.server.clone());
        cx.on_release(move |_, cx| {
            update_mcp_notices(cx, |notices| notices.closed(&thread, &server))
        })
        .detach();
        Self {
            target,
            notice_at,
            backend,
            flow: SignIn::default(),
            input,
            _task: None,
            _input_events: input_events,
        }
    }

    /// Asks the server for the page to approve on, starting over.
    fn begin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let attempt = self.flow.begin();
        self.tell_notice(cx);
        self.input
            .update(cx, |input, cx| input.set_value("", window, cx));
        let answer = start(&self.backend, self.target.clone());
        self._task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = answer
                .await
                .unwrap_or_else(|_| Err("the connection closed".to_owned()));
            let _ = this.update_in(cx, |this, window, cx| {
                let outcome = this.flow.started(attempt, result);
                this.settle(outcome, window, cx);
            });
        }));
        window.refresh();
        cx.notify();
    }

    /// Hands the server the address the browser landed on.
    fn finish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let callback = self.input.read(cx).value().to_string();
        let Some((attempt, callback_url)) = self.flow.finish(&callback) else {
            return;
        };
        self.tell_notice(cx);
        let answer = complete(
            &self.backend,
            McpSignInCompleteInput {
                target: self.target.clone(),
                callback_url,
            },
        );
        self._task = Some(finish_task(answer, attempt, window, cx));
        window.refresh();
        cx.notify();
    }

    /// Shows what a result did: the next phase, or, once signed in, closes
    /// and marks the notices that asked.
    fn settle(&mut self, outcome: Option<Outcome>, window: &mut Window, cx: &mut Context<Self>) {
        match outcome {
            None => return,
            Some(Outcome::Changed) => self.tell_notice(cx),
            Some(Outcome::SignedIn(at)) => {
                let (thread, server) = (&self.target.thread_id, &self.target.server);
                let notice_at = self.notice_at.as_deref();
                update_mcp_notices(cx, |notices| {
                    notices.signed_in(thread, server, at.as_deref(), notice_at)
                });
                window.close_dialog(cx);
            }
        }
        window.refresh();
        cx.notify();
    }

    /// Tells the notice where the sign-in is: under way, or failed and why.
    fn tell_notice(&self, cx: &mut Context<Self>) {
        let (thread, server) = (&self.target.thread_id, &self.target.server);
        let failure = match self.flow.phase() {
            Some(Phase::Failed { message, .. }) => Some(message.as_str()),
            _ => None,
        };
        update_mcp_notices(cx, |notices| match failure {
            Some(message) => notices.failed(thread, server, message),
            None => notices.started(thread, server),
        });
    }
}

fn finish_task(
    answer: oneshot::Receiver<Result<McpSignInCompleteResult, String>>,
    attempt: Attempt,
    window: &mut Window,
    cx: &mut Context<McpSignInDialog>,
) -> Task<()> {
    cx.spawn_in(window, async move |this, cx| {
        let result = answer
            .await
            .unwrap_or_else(|_| Err("the connection closed".to_owned()));
        let _ = this.update_in(cx, |this, window, cx| {
            let outcome = this.flow.finished(attempt, result);
            this.settle(outcome, window, cx);
        });
    })
}

impl Render for McpSignInDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = conversation_text::t(cx);
        let theme = cx.theme().clone();
        let starting = matches!(self.flow.phase(), Some(Phase::Starting)).then(|| {
            h_flex()
                .gap_2()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(Spinner::new().small())
                .child(t.mcp_sign_in_starting)
        });
        let page =
            self.flow.url().map(|url| {
                let (open, copy) = (url.to_owned(), url.to_owned());
                v_flex()
                    .gap_3()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("mcp-open-sign-in-page")
                                    .outline()
                                    .small()
                                    .icon(Lucide::ExternalLink)
                                    .label(t.mcp_open_sign_in_page)
                                    .on_click(move |_, _, cx| cx.open_url(&open)),
                            )
                            .child(
                                tern_ui::copy_feedback::CopyButton::new(
                                    "mcp-copy-sign-in-link",
                                    t.mcp_copy_sign_in_link,
                                    copy,
                                )
                                .labeled(),
                            ),
                    )
                    .child(
                        v_flex()
                            .gap_1p5()
                            .child(div().text_sm().font_medium().child(t.mcp_callback_label))
                            .child(Input::new(&self.input).disabled(matches!(
                                self.flow.phase(),
                                Some(Phase::Finishing { .. })
                            ))),
                    )
            });
        let failed = match self.flow.phase() {
            Some(Phase::Failed { message, .. }) => Some(
                div()
                    .text_sm()
                    .text_color(theme.danger)
                    .child(SharedString::from(message.clone())),
            ),
            _ => None,
        };
        v_flex()
            .gap_4()
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(t.mcp_sign_in_help),
            )
            .children(starting)
            .children(page)
            .children(failed)
    }
}

/// Asks the server for the page to approve on. A debug build answers for
/// the made-up notice of `TERN_DEBUG_MCP` itself.
fn start(
    backend: &Backend,
    target: McpSignInStartInput,
) -> oneshot::Receiver<Result<McpSignInStartResult, String>> {
    #[cfg(debug_assertions)]
    if target.provider_thread_id.as_str() == crate::thread_view::DEBUG_MCP_PROVIDER_THREAD {
        let (reply, answer) = oneshot::channel();
        let _ = reply.send(Ok(McpSignInStartResult {
            authorization_url: Some(
                "https://auth.example.com/oauth/authorize?client_id=tern-debug".to_owned(),
            ),
            signed_in_at: None,
        }));
        return answer;
    }
    backend.mcp_sign_in_start(target)
}

/// Hands the server the address the browser landed on. In a debug build the
/// made-up notice signs in, unless the address holds `fail`.
fn complete(
    backend: &Backend,
    input: McpSignInCompleteInput,
) -> oneshot::Receiver<Result<McpSignInCompleteResult, String>> {
    #[cfg(debug_assertions)]
    if input.target.provider_thread_id.as_str() == crate::thread_view::DEBUG_MCP_PROVIDER_THREAD {
        let (reply, answer) = oneshot::channel();
        let _ = reply.send(if input.callback_url.contains("fail") {
            Err("The sign-in was not approved. Try again from the start.".to_owned())
        } else {
            Ok(McpSignInCompleteResult {
                signed_in_at: Timestamp::now().to_string(),
            })
        });
        return answer;
    }
    backend.mcp_sign_in_complete(input)
}
