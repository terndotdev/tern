//! An approval the provider waits on, as a row at the end of the
//! conversation. The thread view sends the answer and knows which answers
//! are on their way; it gives both through [`Host`].

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_protocol::ids::RuntimeRequestId;
use tern_protocol::thread::{ApprovalDecision, ApprovalOption, RuntimeRequestKind};
use tern_ui::look::Lucide;

use crate::text::{self, t};

/// The view the approvals show in: it answers them and knows which answers
/// are on their way.
pub trait Host: Sized + 'static {
    /// Whether the answer to `request` is on its way.
    fn responding(&self, request: &RuntimeRequestId) -> bool;

    /// Answers `request` with `decision`.
    fn respond(
        &mut self,
        request: RuntimeRequestId,
        decision: ApprovalDecision,
        cx: &mut Context<Self>,
    );
}

/// The icon of an approval's kind, as upstream's `APPROVAL_PRESENTATION`.
fn approval_icon(kind: RuntimeRequestKind) -> Lucide {
    match kind {
        RuntimeRequestKind::Command => Lucide::Terminal,
        RuntimeRequestKind::FileChange => Lucide::SquarePen,
        RuntimeRequestKind::FileRead => Lucide::Eye,
        RuntimeRequestKind::McpElicitation => Lucide::Hammer,
        _ => Lucide::Wrench,
    }
}

/// An approval the provider waits on, as a row of the conversation:
/// upstream's `TimelinePendingApprovalRow` with the inline actions of
/// `ComposerPendingApprovalActions`. The step's icon and what it asks, then
/// under it "승인 대기 중 · 거절 승인 더 보기", Cancel and "always allow this
/// session" sitting in the More menu.
#[allow(clippy::too_many_arguments)]
pub fn approval_row<V: Host>(
    index: usize,
    request: &RuntimeRequestId,
    kind: RuntimeRequestKind,
    prompt: Option<&SharedString>,
    server: Option<&'static str>,
    reason: Option<&SharedString>,
    options: &[ApprovalOption],
    can_respond: bool,
    view: &WeakEntity<V>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let t = t(cx);
    let (label, _) = approval_labels(kind, t);
    let responding = view
        .upgrade()
        .is_some_and(|view| view.read(cx).responding(request));
    let disabled = responding || !can_respond;
    let respond = |decision: ApprovalDecision| {
        let (view, request) = (view.clone(), request.clone());
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            let request = request.clone();
            // The view outlives its list, so the update only fails while it closes.
            let _ = view.update(cx, |view, cx| view.respond(request, decision, cx));
        }
    };
    // Decline and Approve read inline; the rest wait in More.
    let primary = options.iter().filter(|option| {
        matches!(
            option.decision,
            ApprovalDecision::Decline | ApprovalDecision::Accept
        )
    });
    let more: Vec<ApprovalOption> = options
        .iter()
        .filter(|option| {
            !matches!(
                option.decision,
                ApprovalDecision::Decline | ApprovalDecision::Accept
            )
        })
        .cloned()
        .collect();
    let inline = |id: (&'static str, usize), text: SharedString, strong: bool| {
        div()
            .id(id)
            .font_medium()
            .text_color(if strong {
                theme.foreground
            } else {
                theme.muted_foreground
            })
            .when(!disabled, |this| {
                this.cursor_pointer()
                    .hover(|style| style.underline().text_color(theme.foreground))
            })
            .when(disabled, |this| this.opacity(0.64))
            .child(text)
    };
    let actions = h_flex().flex_wrap().gap_x_2().gap_y_1().map(|this| {
        if !can_respond {
            return this.child(div().text_color(theme.warning).child(t.provider_gone));
        }
        this.child(
            h_flex()
                .gap_1()
                .text_color(theme.warning)
                .child(Icon::new(Lucide::Shield).size_3())
                .child(t.waiting_for_approval),
        )
        .child(div().text_color(theme.muted_foreground).child("·"))
        .children(primary.enumerate().map(|(position, option)| {
            let button = inline(
                ("approval-option", index * 16 + position),
                option.label.clone().into(),
                option.decision == ApprovalDecision::Accept,
            );
            if disabled {
                button.into_any_element()
            } else {
                button.on_click(respond(option.decision)).into_any_element()
            }
        }))
        .when(!more.is_empty(), |this| {
            let (view, request) = (view.clone(), request.clone());
            this.child(
                // Upstream's muted `InlineButton`: plain text that turns
                // `foreground` under the pointer, beside Decline and Approve.
                Button::new(("approval-more", index))
                    .text()
                    .xsmall()
                    .font_medium()
                    .text_color(theme.muted_foreground)
                    .label(t.more)
                    .disabled(disabled)
                    .dropdown_menu(move |menu, _, _| {
                        more.iter().fold(menu, |menu, option| {
                            let (view, request, decision) =
                                (view.clone(), request.clone(), option.decision);
                            menu.item(PopupMenuItem::new(option.label.clone()).on_click(
                                move |_, _, cx| {
                                    let request = request.clone();
                                    let _ = view
                                        .update(cx, |view, cx| view.respond(request, decision, cx));
                                },
                            ))
                        })
                    }),
            )
        })
    });
    let text: SharedString = prompt.cloned().unwrap_or_else(|| label.into());
    v_flex()
        .id(("approval-row", index))
        .gap_1()
        .child(
            h_flex()
                .items_start()
                .gap_1p5()
                .min_h_6()
                .px(px(2.))
                .py_0p5()
                .text_sm()
                .line_height(relative(1.625))
                .child(
                    div()
                        .flex_none()
                        .w_6()
                        .h_6()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Icon::new(approval_icon(kind))
                                .size_4()
                                .text_color(theme.muted_foreground),
                        ),
                )
                .child(
                    div()
                        .min_w_0()
                        .when(server.is_none(), |this| this.flex_1())
                        .text_color(theme.foreground)
                        // tern's own tool reads as a sentence, not as code.
                        .when(prompt.is_some() && server.is_none(), |this| {
                            this.font_family(theme.mono_font_family.clone())
                                .text_size(rems(0.8125))
                        })
                        .child(text),
                )
                // Beside it, as the timeline names the server of a tool.
                .when_some(server, |this, server| {
                    this.child(
                        div()
                            .flex_none()
                            .text_xs()
                            .line_height(px(24.))
                            .text_color(theme.muted_foreground)
                            .child(server),
                    )
                }),
        )
        .child(
            v_flex()
                .ml(px(30.))
                .pb_1()
                .gap_1()
                .text_xs()
                .when_some(reason.cloned(), |this, reason| {
                    this.child(div().text_color(theme.muted_foreground).child(reason))
                })
                .child(actions),
        )
        .into_any_element()
}

/// What an approval of each kind is called, and what its prompt names.
fn approval_labels(kind: RuntimeRequestKind, t: &text::Text) -> (&'static str, &'static str) {
    match kind {
        RuntimeRequestKind::Command => t.command_approval,
        RuntimeRequestKind::FileChange => t.file_change_approval,
        RuntimeRequestKind::FileRead => t.file_read_approval,
        RuntimeRequestKind::Permission => t.permission_approval,
        RuntimeRequestKind::McpElicitation => t.app_access_approval,
        _ => t.other_approval,
    }
}
