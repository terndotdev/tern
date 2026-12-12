//! The thread's pull request, in a tab of the panel beside the conversation:
//! its state, branches, review and checks, and links out to the host.
//!
//! Ported from the summary `ThreadPullRequestsPanel` and
//! `PullRequestDetailPanel` show in `upstream/apps/web/src/components/pullRequest`.
//! The thread shell carries the pull request as the server read it last, and
//! its checks are asked for when the tab shows it.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_backend::Backend;
use tern_core::RpcError;
use tern_core::tone::Tone;
use tern_git::pull_request::{self, CheckGroup, DisplayState};
use tern_protocol::ids::ProjectId;
use tern_protocol::pull_request::{
    ChecksState, PullRequestCheck, PullRequestChecks, PullRequestRef, ReviewDecision,
    ThreadPullRequestLink,
};
use tern_ui::copy_feedback::CopyButton;
use tern_ui::look::{self, SkeletonShape};

use crate::changes_panel;
use crate::text::{Text, t};

/// What the panel asks of the workspace.
pub enum PullRequestEvent {
    /// Open the dialog that checks a pull request out for a new thread.
    CheckOut,
}

impl EventEmitter<PullRequestEvent> for PullRequestPanel {}

#[derive(Default)]
struct Checks {
    rows: Option<Vec<PullRequestCheck>>,
    error: Option<SharedString>,
    pending: bool,
}

impl Checks {
    fn shows_skeleton(&self) -> bool {
        self.pending && self.rows.is_none() && self.error.is_none()
    }

    fn finish(&mut self, result: Result<Option<PullRequestChecks>, String>) {
        self.pending = false;
        match result {
            Ok(checks) => {
                self.rows = Some(checks.map_or_else(Vec::new, |checks| checks.checks));
                self.error = None;
            }
            Err(error) => self.error = Some(error.into()),
        }
    }
}

#[derive(Clone, PartialEq)]
struct Shown {
    reference: PullRequestRef,
    link: ThreadPullRequestLink,
}

impl Shown {
    /// What changes when the server reads the pull request again, which
    /// reloads its checks.
    fn version(&self) -> (&PullRequestRef, Option<&str>) {
        let updated = self
            .link
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.updated_at.as_deref());
        (&self.reference, updated)
    }
}

/// The key context of the tab. It has no text of its own to find in, so
/// Cmd-F there finds in the conversation, as upstream's `chat.find` does
/// from every panel but the terminal and the browser.
pub const CONTEXT: &str = "PullRequestPanel";

pub struct PullRequestPanel {
    shown: Option<Shown>,
    backend: Option<Backend>,
    checks: Checks,
    checks_task: Option<Task<()>>,
    focus: FocusHandle,
}

impl Focusable for PullRequestPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl PullRequestPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            shown: None,
            backend: None,
            checks: Checks::default(),
            checks_task: None,
            focus: cx.focus_handle(),
        }
    }

    /// Shows `link`, a pull request of `project`, or that the thread has
    /// none. A pull request shown anew, or read again by the server, loads
    /// its checks.
    pub fn show(
        &mut self,
        link: Option<(ProjectId, ThreadPullRequestLink)>,
        backend: Option<Backend>,
        cx: &mut Context<Self>,
    ) {
        let shown = link.map(|(project, link)| Shown {
            reference: pull_request::reference(&link, project),
            link,
        });
        let server_changed = match (&self.backend, &backend) {
            (Some(before), Some(after)) => !before.same_backend(after),
            (None, None) => false,
            _ => true,
        };
        if !server_changed && shown == self.shown {
            return;
        }
        let reload = server_changed
            || shown.as_ref().map(Shown::version) != self.shown.as_ref().map(Shown::version);
        if server_changed
            || shown.as_ref().map(|shown| &shown.reference)
                != self.shown.as_ref().map(|shown| &shown.reference)
        {
            self.checks = Checks::default();
            self.checks_task = None;
        }
        self.backend = backend;
        self.shown = shown;
        if reload {
            self.refresh(cx);
        }
        cx.notify();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(shown) = &self.shown else {
            return;
        };
        #[cfg(debug_assertions)]
        if let Some(result) = fake::checks(&shown.reference) {
            self.checks.finish(result);
            cx.notify();
            return;
        }
        let Some(backend) = &self.backend else {
            return;
        };
        let answer = backend.pull_request_checks(shown.reference.clone());
        self.checks.pending = true;
        // Replacing the task prevents older replies from reaching this view.
        self.checks_task = Some(cx.spawn(async move |this, cx| {
            let result = answer
                .await
                .unwrap_or(Err(RpcError::Interrupted))
                .map_err(|error| error.to_string());
            let _ = this.update(cx, |this, cx| {
                this.checks.finish(result);
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn render_empty(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = t(cx);
        look::empty_state(
            Icon::empty().path(state_icon(DisplayState::Open)),
            t.no_pull_request,
            Some(t.no_pull_request_body.into()),
            cx,
        )
        .child(
            div().pt_1().child(
                Button::new("check-out-pull-request")
                    .small()
                    .outline()
                    .label(t.checkout_pull_request)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(PullRequestEvent::CheckOut))),
            ),
        )
        .into_any_element()
    }

    fn render_header(&self, shown: &Shown, cx: &mut Context<Self>) -> impl IntoElement {
        let t = t(cx);
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let link = &shown.link;
        let snapshot = link.snapshot.as_ref();
        let title = snapshot.map_or_else(|| link.url.clone(), |snapshot| snapshot.title.clone());
        v_flex()
            .gap_1p5()
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .when_some(snapshot, |this, snapshot| {
                        this.child(state_badge(
                            DisplayState::of(snapshot.state, snapshot.is_draft),
                            cx,
                        ))
                    })
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(format!("{} #{}", link.repository, link.number)),
                    ),
            )
            .child(div().text_base().font_semibold().child(title))
            .when_some(snapshot, |this, snapshot| {
                this.child(
                    h_flex()
                        .gap_1()
                        .min_w_0()
                        .text_xs()
                        .text_color(muted)
                        .child(Icon::empty().path("icons/git-branch.svg").size_3())
                        .child(div().min_w_0().truncate().child(format!(
                            "{} ← {}",
                            snapshot.base_branch, snapshot.head_branch
                        ))),
                )
                .when_some(
                    snapshot.additions.zip(snapshot.deletions),
                    |this, (additions, deletions)| {
                        this.child(
                            h_flex()
                                .gap_2()
                                .text_xs()
                                .child(changes_panel::counts(additions, deletions, cx))
                                .when_some(snapshot.changed_files, |this, files| {
                                    this.child(
                                        div().text_color(muted).child((t.files_changed)(files)),
                                    )
                                }),
                        )
                    },
                )
                .when_some(snapshot.review_decision, |this, decision| {
                    this.child(review_line(decision, t, cx))
                })
            })
            .when(snapshot.is_none(), |this| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(t.pull_request_not_read),
                )
            })
    }

    fn render_actions(&self, shown: &Shown, cx: &mut Context<Self>) -> impl IntoElement {
        let t = t(cx);
        let (url, link) = (shown.link.url.clone(), shown.link.url.clone());
        h_flex()
            .gap_2()
            .flex_wrap()
            .child(
                Button::new("open-pull-request")
                    .small()
                    .primary()
                    .icon(IconName::ExternalLink)
                    .label(t.open_pull_request_in_browser)
                    .on_click(move |_, _, cx| cx.open_url(&url)),
            )
            .child(
                CopyButton::new(
                    SharedString::from(format!(
                        "copy-pull-request-link-{}/{}/{}",
                        shown.link.host, shown.link.repository, shown.link.number
                    )),
                    t.copy_link,
                    link,
                )
                .labeled()
                .outline(),
            )
    }

    fn render_checks(&self, shown: &Shown, cx: &mut Context<Self>) -> impl IntoElement {
        let t = t(cx);
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;
        let reported = shown
            .link
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.checks_state);
        let (state, counts) = match &self.checks.rows {
            Some(checks) => (
                pull_request::checks_state(checks),
                Some(pull_request::count(checks)),
            ),
            None => (reported, None),
        };
        let summary = state.and_then(|state| {
            let label = match state {
                ChecksState::Passing => t.checks_passing,
                ChecksState::Failing => t.checks_failing,
                ChecksState::Pending => t.checks_pending,
                ChecksState::Unknown => return None,
            };
            let group = match state {
                ChecksState::Passing => CheckGroup::Passed,
                ChecksState::Failing => CheckGroup::Failed,
                _ => CheckGroup::Pending,
            };
            let color = tone_color(pull_request::checks_tone(state), cx);
            Some(
                h_flex()
                    .gap_1p5()
                    .text_sm()
                    .text_color(color)
                    .child(Icon::empty().path(check_icon(group)).size_4())
                    .child(label),
            )
        });
        let skeleton = self.checks.shows_skeleton();
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .justify_between()
                    .child(div().text_sm().font_semibold().child(t.checks))
                    .child(
                        Button::new("refresh-checks")
                            .ghost()
                            .xsmall()
                            .icon(IconName::RefreshCw)
                            .tooltip(t.refresh_checks)
                            .loading(self.checks.pending && !skeleton)
                            .disabled(self.checks.pending)
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    ),
            )
            .children(summary)
            .when_some(
                counts.filter(|counts| *counts != Default::default()),
                |this, counts| {
                    this.child(div().text_xs().text_color(muted).child((t.check_counts)(
                        counts.passed,
                        counts.failed,
                        counts.pending,
                        counts.skipped,
                    )))
                },
            )
            .children(self.checks.error.as_ref().map(|error| {
                div()
                    .text_sm()
                    .text_color(theme.danger)
                    .child((t.could_not_load_checks)(error))
            }))
            .children(skeleton.then(|| checks_skeleton(t.loading_checks, cx)))
            .children(self.checks.rows.as_ref().map(|checks| {
                if checks.is_empty() {
                    div().text_sm().text_color(muted).child(t.no_checks)
                } else {
                    v_flex().gap_0p5().children(
                        pull_request::sorted(checks)
                            .into_iter()
                            .enumerate()
                            .map(|(index, check)| check_row(index, check, t, cx)),
                    )
                }
            }))
    }
}

fn checks_skeleton(label: &'static str, cx: &App) -> Stateful<Div> {
    v_flex()
        .id("checks-loading")
        .role(Role::ProgressIndicator)
        .aria_label(label)
        .gap_0p5()
        .children(
            [(0.6, 0.36), (0.44, 0.28), (0.52, 0.34)].map(|(name, detail)| {
                h_flex()
                    .items_start()
                    .gap_2()
                    .px_1()
                    .py_1()
                    .child(look::skeleton(SkeletonShape::Line, cx).size_4().flex_none())
                    .child(
                        v_flex()
                            .flex_1()
                            .gap_1p5()
                            .py_0p5()
                            .child(
                                look::skeleton(SkeletonShape::Line, cx)
                                    .w(relative(name))
                                    .h_3(),
                            )
                            .child(
                                look::skeleton(SkeletonShape::Line, cx)
                                    .w(relative(detail))
                                    .h_2(),
                            ),
                    )
            }),
        )
}

impl Render for PullRequestPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = v_flex()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .size_full();
        let Some(shown) = self.shown.clone() else {
            return root.child(self.render_empty(cx));
        };
        let border = cx.theme().border;
        root.child(
            v_flex()
                .id("pull-request")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p_3()
                .gap_3()
                .child(self.render_header(&shown, cx))
                .child(self.render_actions(&shown, cx))
                .child(div().h_px().bg(border))
                .child(self.render_checks(&shown, cx)),
        )
    }
}

/// A theme's color for `tone`.
pub fn tone_color(tone: Tone, cx: &App) -> Hsla {
    let theme = cx.theme();
    match tone {
        Tone::Success => theme.success,
        Tone::Warning => theme.warning,
        Tone::Danger => theme.danger,
        Tone::Muted => theme.muted_foreground,
        Tone::Merged => theme.magenta,
    }
}

pub fn state_icon(state: DisplayState) -> &'static str {
    match state {
        DisplayState::Open => "icons/git-pull-request.svg",
        DisplayState::Draft => "icons/git-pull-request-draft.svg",
        DisplayState::Closed => "icons/git-pull-request-closed.svg",
        DisplayState::Merged => "icons/git-merge.svg",
    }
}

pub fn state_label(state: DisplayState, t: &Text) -> &'static str {
    match state {
        DisplayState::Open => t.pull_request_open,
        DisplayState::Draft => t.pull_request_draft,
        DisplayState::Closed => t.pull_request_closed,
        DisplayState::Merged => t.pull_request_merged,
    }
}

/// The state as a small pill in its color.
pub fn state_badge(state: DisplayState, cx: &App) -> impl IntoElement + use<> {
    let color = tone_color(state.tone(), cx);
    h_flex()
        .flex_none()
        .gap_1()
        .px_2()
        .py_0p5()
        .rounded_full()
        .border_1()
        .border_color(color.opacity(0.4))
        .text_xs()
        .text_color(color)
        .child(Icon::empty().path(state_icon(state)).size_3())
        .child(state_label(state, t(cx)))
}

fn check_icon(group: CheckGroup) -> &'static str {
    match group {
        CheckGroup::Passed => "icons/circle-check.svg",
        CheckGroup::Failed => "icons/circle-x.svg",
        CheckGroup::Pending => "icons/circle-dot.svg",
        CheckGroup::Skipped => "icons/circle-slash.svg",
    }
}

fn review_line(decision: ReviewDecision, t: &'static Text, cx: &App) -> impl IntoElement + use<> {
    let (icon, label) = match decision {
        ReviewDecision::Approved => ("icons/user-check.svg", t.review_approved),
        ReviewDecision::ChangesRequested => ("icons/user-round-x.svg", t.review_changes_requested),
        ReviewDecision::ReviewRequired | ReviewDecision::Unknown => {
            ("icons/user-round.svg", t.review_required)
        }
    };
    h_flex()
        .gap_1()
        .text_xs()
        .text_color(tone_color(pull_request::review_tone(decision), cx))
        .child(Icon::empty().path(icon).size_3())
        .child(label)
}

fn check_row(
    index: usize,
    check: &PullRequestCheck,
    t: &'static Text,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let (hover, muted, border) = (theme.accent, theme.muted_foreground, theme.border);
    let group = CheckGroup::of(check.status);
    let url = check.url.clone();
    h_flex()
        .id(("check", index))
        .gap_2()
        .px_1()
        .py_1()
        .rounded_md()
        .items_start()
        .text_sm()
        .child(
            div().pt(px(2.)).child(
                Icon::empty()
                    .path(check_icon(group))
                    .size_4()
                    .text_color(tone_color(group.tone(), cx)),
            ),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    h_flex()
                        .gap_1p5()
                        .min_w_0()
                        .child(div().min_w_0().truncate().child(check.name.clone()))
                        .when(check.required == Some(true), |this| {
                            this.child(
                                div()
                                    .flex_none()
                                    .px_1()
                                    .rounded_sm()
                                    .border_1()
                                    .border_color(border)
                                    .text_xs()
                                    .text_color(muted)
                                    .child(t.required_check),
                            )
                        }),
                )
                .when_some(check.description.clone(), |this, description| {
                    this.child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .truncate()
                            .child(description),
                    )
                }),
        )
        .when_some(url, |this, url| {
            let tooltip = url.clone();
            this.cursor_pointer()
                .hover(move |style| style.bg(hover))
                .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
                .on_click(move |_, _, cx| cx.open_url(&url))
        })
}

/// Made-up pull requests for development, which go through the same code as
/// those the server sends. `TERN_FAKE_PULL_REQUESTS=open,draft,merged,closed`
/// gives the listed threads, newest first, those states in turn.
#[cfg(debug_assertions)]
pub mod fake {
    use std::sync::LazyLock;

    use serde_json::json;
    use tern_core::Shell;
    use tern_protocol::pull_request::{PullRequestChecks, PullRequestRef, ThreadPullRequestLink};
    use tern_protocol::shell::ThreadShell;

    const REPOSITORY: &str = "acme/tern-demo";

    static STATES: LazyLock<Vec<String>> = LazyLock::new(|| {
        std::env::var("TERN_FAKE_PULL_REQUESTS")
            .map(|states| {
                states
                    .split(',')
                    .map(|state| state.trim().to_owned())
                    .filter(|state| !state.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    });

    /// The made-up pull request of `thread`, when they are asked for.
    pub fn link(shell: &Shell, thread: &ThreadShell) -> Option<ThreadPullRequestLink> {
        if STATES.is_empty() {
            return None;
        }
        let mut listed: Vec<&ThreadShell> = shell
            .threads
            .iter()
            .filter(|thread| thread.lineage.is_listed())
            .collect();
        listed.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        let place = listed.iter().position(|listed| listed.id == thread.id)?;
        let state = STATES[place % STATES.len()].as_str();
        let (number, title, head, review, checks, draft, pr_state) = match state {
            "draft" => (
                415,
                "Show a thread's pull request in the right panel",
                "feat/pr-panel",
                "review-required",
                "pending",
                true,
                "open",
            ),
            "merged" => (
                398,
                "Start a thread on a chosen branch or in a new worktree",
                "feat/branch-toolbar",
                "approved",
                "passing",
                false,
                "merged",
            ),
            "closed" => (
                377,
                "Try a second status bar layout",
                "spike/status-bar",
                "changes-requested",
                "failing",
                false,
                "closed",
            ),
            _ => (
                412,
                "Read checks from the host and sum them up",
                "feat/pr-checks",
                "changes-requested",
                "failing",
                false,
                "open",
            ),
        };
        serde_json::from_value(json!({
            "host": "github.com",
            "repository": REPOSITORY,
            "number": number,
            "url": format!("https://github.com/{REPOSITORY}/pull/{number}"),
            "source": "created",
            "linkedAt": "2026-11-30T09:00:00.000Z",
            "snapshot": {
                "state": pr_state,
                "title": title,
                "headBranch": head,
                "baseBranch": "main",
                "isDraft": draft,
                "updatedAt": "2026-11-30T10:12:00.000Z",
                "syncedAt": "2026-11-30T10:12:30.000Z",
                "additions": 642,
                "deletions": 87,
                "changedFiles": 9,
                "reviewDecision": review,
                "checksState": checks,
                "mergeability": "mergeable"
            },
            "stack": null
        }))
        .ok()
    }

    /// The made-up checks of a made-up pull request.
    pub fn checks(reference: &PullRequestRef) -> Option<Result<Option<PullRequestChecks>, String>> {
        if STATES.is_empty() || reference.repository != REPOSITORY {
            return None;
        }
        let check = |name: &str, status: &str, description: &str, required: bool| {
            json!({
                "name": name,
                "status": status,
                "description": description,
                "url": format!("https://github.com/{REPOSITORY}/actions/runs/1"),
                "required": required
            })
        };
        let (state, checks) = match reference.number {
            415 => (
                "open",
                vec![
                    check("fmt", "success", "Successful in 21s", true),
                    check("clippy", "pending", "In progress", true),
                    check("test", "pending", "Queued", true),
                    check(
                        "deploy-preview",
                        "action-required",
                        "Waiting for approval",
                        false,
                    ),
                ],
            ),
            398 => (
                "merged",
                vec![
                    check("fmt", "success", "Successful in 19s", true),
                    check("clippy", "success", "Successful in 2m", true),
                    check("test", "success", "Successful in 4m", true),
                ],
            ),
            377 => (
                "closed",
                vec![
                    check("fmt", "success", "Successful in 20s", true),
                    check("test", "cancelled", "Cancelled after 1m", true),
                ],
            ),
            _ => (
                "open",
                vec![
                    check("fmt", "success", "Successful in 22s", true),
                    check("clippy", "success", "Successful in 2m", true),
                    check("test", "failure", "2 failed, 341 passed", true),
                    check("e2e (macos)", "pending", "In progress", false),
                    check("docs", "skipped", "Skipped", false),
                ],
            ),
        };
        let checks = serde_json::from_value(json!({ "state": state, "checks": checks }))
            .map_err(|error| error.to_string());
        Some(checks.map(Some))
    }
}

#[cfg(test)]
mod tests {
    use super::Checks;
    use tern_protocol::pull_request::{
        CheckStatus, PullRequestCheck, PullRequestChecks, PullRequestState,
    };

    #[test]
    fn skeleton_only_shows_before_the_first_answer() {
        let mut checks = Checks::default();
        assert!(!checks.shows_skeleton());
        checks.pending = true;
        assert!(checks.shows_skeleton());

        checks.finish(Ok(None));
        checks.pending = true;
        assert!(!checks.shows_skeleton());
        assert_eq!(checks.rows, Some(Vec::new()));

        let check = PullRequestCheck {
            name: "Build".into(),
            status: CheckStatus::Success,
            description: None,
            url: None,
            required: None,
            placeholder: None,
        };
        checks.finish(Ok(Some(PullRequestChecks {
            state: PullRequestState::Open,
            checks: vec![check.clone()],
        })));
        checks.pending = true;
        assert!(!checks.shows_skeleton());
        assert_eq!(checks.rows.as_deref(), Some(std::slice::from_ref(&check)));
        checks.finish(Err("Connection closed".into()));
        assert_eq!(checks.rows, Some(vec![check]));
        assert_eq!(checks.error.as_deref(), Some("Connection closed"));
        assert!(!checks.pending);
    }

    #[test]
    fn retry_keeps_the_first_read_error_visible() {
        let mut checks = Checks {
            pending: true,
            ..Checks::default()
        };
        checks.finish(Err("Connection closed".into()));
        checks.pending = true;
        assert!(!checks.shows_skeleton());
        assert_eq!(checks.error.as_deref(), Some("Connection closed"));
        checks.finish(Ok(None));
        assert_eq!(checks.rows, Some(Vec::new()));
        assert!(checks.error.is_none());
        assert!(!checks.pending);
    }
}
