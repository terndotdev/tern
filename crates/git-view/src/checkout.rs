//! The dialog that checks a pull request out for a new thread: the
//! reference typed, the pull request it names, and where to check it out.

use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_backend::Backend;
use tern_git::pull_request::{self, DisplayState};
use tern_protocol::ids::ProjectId;
use tern_protocol::pull_request::{
    PrepareMode, PreparePullRequestThreadInput, PreparePullRequestThreadResult,
    PullRequestRefInput, ResolvedPullRequest,
};
use tern_ui::look::Spinner;

use crate::text::t;

/// How long typing rests before the dialog looks the reference up, as
/// upstream waits.
const LOOKUP_DELAY: Duration = Duration::from_millis(450);

/// Opens a new thread in a project on the pull request checked out there.
pub type Start = Rc<dyn Fn(ProjectId, PreparePullRequestThreadResult, &mut App)>;

/// Opens the dialog that checks a pull request out for a new thread in
/// `project`, whose folder is `cwd`, and hands what was checked out to
/// `start`.
pub fn open(
    project: ProjectId,
    cwd: String,
    backend: Backend,
    start: Start,
    window: &mut Window,
    cx: &mut App,
) {
    let dialog = cx.new(|cx| CheckoutDialog::new(project, cwd, backend, start, window, cx));
    let focus = std::cell::Cell::new(true);
    window.open_dialog(cx, move |modal, window, cx| {
        if focus.replace(false) {
            dialog.read(cx).input.focus_handle(cx).focus(window, cx);
        }
        let t = t(cx);
        let state = dialog.read(cx);
        let ready = state.found().is_some() && state.preparing.is_none();
        let preparing = state.preparing;
        let (local, worktree, confirm) = (dialog.clone(), dialog.clone(), dialog.clone());
        tern_ui::surfaces::dialog(modal, t.checkout_pull_request_title, dialog.clone(), cx)
            .on_ok(move |_, window, cx| {
                confirm.update(cx, |dialog, cx| {
                    dialog.check_out(PrepareMode::Worktree, window, cx)
                });
                false
            })
            .footer(
                DialogFooter::new()
                    .child(tern_ui::surfaces::dialog_cancel(t.cancel))
                    .child(
                        Button::new("check-out-here")
                            .outline()
                            .label(t.check_out_here)
                            .disabled(!ready)
                            .loading(preparing == Some(PrepareMode::Local))
                            .on_click(move |_, window, cx| {
                                local.update(cx, |dialog, cx| {
                                    dialog.check_out(PrepareMode::Local, window, cx)
                                })
                            }),
                    )
                    .child(
                        Button::new("check-out-in-worktree")
                            .primary()
                            .label(t.check_out_in_new_worktree)
                            .disabled(!ready)
                            .loading(preparing == Some(PrepareMode::Worktree))
                            .on_click(move |_, window, cx| {
                                worktree.update(cx, |dialog, cx| {
                                    dialog.check_out(PrepareMode::Worktree, window, cx)
                                })
                            }),
                    ),
            )
    });
}

/// Where the dialog is with the reference typed.
enum Lookup {
    /// Nothing typed, or typing has not rested yet.
    Idle,
    /// What was typed names no pull request.
    Invalid,
    Resolving(String),
    Found(String, ResolvedPullRequest),
    Failed(String, SharedString),
}

/// The dialog's content: the reference field and what it found.
struct CheckoutDialog {
    project: ProjectId,
    cwd: String,
    backend: Backend,
    start: Start,
    input: Entity<InputState>,
    lookup: Lookup,
    /// The checkout under way, if one is.
    preparing: Option<PrepareMode>,
    error: Option<SharedString>,
    _lookup_task: Option<Task<()>>,
    _prepare_task: Option<Task<()>>,
    _input_events: Subscription,
}

impl CheckoutDialog {
    fn new(
        project: ProjectId,
        cwd: String,
        backend: Backend,
        start: Start,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = t(cx).checkout_pull_request_placeholder;
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let input_events = cx.subscribe_in(&input, window, |this, _, event, window, cx| {
            if let InputEvent::Change = event {
                this.typed(window, cx);
            }
        });
        Self {
            project,
            cwd,
            backend,
            start,
            input,
            lookup: Lookup::Idle,
            preparing: None,
            error: None,
            _lookup_task: None,
            _prepare_task: None,
            _input_events: input_events,
        }
    }

    /// The pull request found for what the field holds now.
    fn found(&self) -> Option<(&str, &ResolvedPullRequest)> {
        match &self.lookup {
            Lookup::Found(reference, found) => Some((reference, found)),
            _ => None,
        }
    }

    /// Looks up what was typed once typing rests.
    fn typed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.input.read(cx).value().to_string();
        let reference = pull_request::parse_reference(&value);
        let looked_up = match &self.lookup {
            Lookup::Resolving(reference)
            | Lookup::Found(reference, _)
            | Lookup::Failed(reference, _) => Some(reference),
            _ => None,
        };
        if reference.is_some() && reference.as_ref() == looked_up {
            return;
        }
        self.lookup = Lookup::Idle;
        self.error = None;
        let (backend, cwd) = (self.backend.clone(), self.cwd.clone());
        let empty = value.trim().is_empty();
        self._lookup_task = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(LOOKUP_DELAY).await;
            let Some(reference) = reference else {
                let _ = this.update(cx, |this, cx| {
                    this.lookup = if empty { Lookup::Idle } else { Lookup::Invalid };
                    cx.notify();
                });
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.lookup = Lookup::Resolving(reference.clone());
                cx.notify();
            });
            let answer = backend.resolve_pull_request(PullRequestRefInput {
                cwd,
                reference: reference.clone(),
            });
            let result = answer
                .await
                .unwrap_or_else(|_| Err("the connection closed".to_owned()));
            let _ = this.update(cx, |this, cx| {
                this.lookup = match result {
                    Ok(found) => Lookup::Found(reference, found),
                    Err(error) => Lookup::Failed(reference, error.into()),
                };
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Checks the pull request found out, then opens a new thread on it.
    fn check_out(&mut self, mode: PrepareMode, window: &mut Window, cx: &mut Context<Self>) {
        if self.preparing.is_some() {
            return;
        }
        let Some((reference, _)) = self.found() else {
            return;
        };
        let answer = self
            .backend
            .prepare_pull_request_thread(PreparePullRequestThreadInput {
                cwd: self.cwd.clone(),
                reference: reference.to_owned(),
                mode,
                thread_id: None,
            });
        self.preparing = Some(mode);
        self.error = None;
        let (project, start) = (self.project.clone(), self.start.clone());
        self._prepare_task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = answer
                .await
                .unwrap_or_else(|_| Err("the connection closed".to_owned()));
            let _ = this.update_in(cx, |this, window, cx| {
                this.preparing = None;
                match result {
                    Ok(prepared) => {
                        window.close_dialog(cx);
                        start(project, prepared, cx);
                    }
                    Err(error) => {
                        this.error = Some((t(cx).could_not_check_out_pull_request)(&error).into());
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}

impl Render for CheckoutDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = t(cx);
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;
        let status = match &self.lookup {
            Lookup::Idle => None,
            Lookup::Invalid => Some(
                div()
                    .text_sm()
                    .text_color(theme.danger)
                    .child(t.checkout_pull_request_invalid)
                    .into_any_element(),
            ),
            Lookup::Resolving(_) => Some(
                h_flex()
                    .gap_2()
                    .text_sm()
                    .text_color(muted)
                    .child(Spinner::new().small())
                    .child(t.looking_up_pull_request)
                    .into_any_element(),
            ),
            Lookup::Failed(_, error) => Some(
                div()
                    .text_sm()
                    .text_color(theme.danger)
                    .child((t.could_not_find_pull_request)(error))
                    .into_any_element(),
            ),
            Lookup::Found(_, found) => Some(
                v_flex()
                    .gap_1()
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        h_flex()
                            .gap_2()
                            .child(crate::pull_request_panel::state_badge(
                                DisplayState::of(found.state, false),
                                cx,
                            ))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(format!("#{}", found.number)),
                            ),
                    )
                    .child(div().text_sm().font_semibold().child(found.title.clone()))
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .truncate()
                            .child(format!("{} ← {}", found.base_branch, found.head_branch)),
                    )
                    .into_any_element(),
            ),
        };
        v_flex()
            .gap_3()
            .child(
                div()
                    .text_sm()
                    .text_color(muted)
                    .child(t.checkout_pull_request_body),
            )
            .child(Input::new(&self.input))
            .children(status)
            .children(
                self.error
                    .clone()
                    .map(|error| div().text_sm().text_color(theme.danger).child(error)),
            )
    }
}
