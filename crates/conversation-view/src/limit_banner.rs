//! The notice over the composer while a usage limit holds the open
//! thread's run: upstream's `UsageLimitRecoveryBanner`, with its buttons to
//! resume the run at the reset and to snooze the thread until then. The
//! thread view decides when it shows and sends what its buttons make; it
//! gives that through [`Host`].

use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::Timestamp;
use tern_conversation::limit_recovery::{Description, Recovery, ResumeAction, SnoozeAction};
use tern_core::timestamps;
use tern_l10n::Locale;
use tern_protocol::command::Command;
use tern_ui::look::{self, Lucide};

use crate::text::t;

/// How far the notice reaches under the composer card, as the question
/// banner does.
const BANNER_TUCK: f32 = 17.;

/// How far in from the composer card's sides the notice sits, upstream's
/// `--chat-composer-drawer-inset`.
const BANNER_INSET: f32 = 22.;

/// The view the notice shows in: it sends what the notice's buttons make.
pub trait Host: Sized + 'static {
    /// Sends `command`, which resuming or snoozing the run made, when there
    /// is one.
    fn send_limit_recovery(&mut self, command: Option<Command>, cx: &mut Context<Self>);
}

/// The notice for `recovery` at `now`, as a banner attached above the
/// composer, with its times in `locale`. Its buttons hand what they make to
/// `view`.
pub fn banner<V: Host>(
    recovery: &Recovery,
    now: Timestamp,
    locale: Locale,
    view: &WeakEntity<V>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let t = t(cx);
    let description = match recovery.description(now, |at| timestamps::upcoming_now(at, locale)) {
        Description::Resumes(time) => (t.limit_resumes)(&time),
        Description::Reset(time) => (t.limit_reset)(&time),
        Description::Resets(time) => (t.limit_resets)(&time),
        Description::Unknown => t.limit_reset_unknown.to_owned(),
    };
    let inline = |id: &'static str, label: &'static str, disabled: bool| {
        let foreground = theme.foreground;
        div()
            .id(id)
            .debug_selector(move || id.into())
            .flex_none()
            .font_medium()
            .text_color(foreground)
            .when(disabled, |this| this.opacity(0.64))
            .when(!disabled, |this| {
                this.cursor_pointer().hover(|style| style.underline())
            })
            .child(label)
    };
    let actions = recovery.can_schedule.then(|| {
        let resume = match recovery.resume_action(now) {
            ResumeAction::ResumeAtReset => t.limit_resume_at_reset,
            ResumeAction::CancelAutoResume => t.limit_cancel_auto_resume,
            ResumeAction::ResumeNow => t.limit_resume_now,
        };
        let snooze = match recovery.snooze_action(now) {
            SnoozeAction::SnoozeUntilReset => t.limit_snooze_until_reset,
            SnoozeAction::WakeNow => t.limit_wake_now,
        };
        let snooze_disabled = recovery.snooze_disabled(now);
        let (on_resume, on_snooze) = (recovery.clone(), recovery.clone());
        let (resume_view, snooze_view) = (view.clone(), view.clone());
        h_flex()
            .flex_none()
            .flex_wrap()
            .gap_x_3()
            .gap_y_1()
            .px_1()
            .child(
                inline("limit-resume", resume, false).on_click(move |_, _, cx| {
                    let command = on_resume.toggle_resume();
                    let _ =
                        resume_view.update(cx, |view, cx| view.send_limit_recovery(command, cx));
                }),
            )
            .child(
                inline("limit-snooze", snooze, snooze_disabled).when(!snooze_disabled, |this| {
                    this.on_click(move |_, _, cx| {
                        let command = on_snooze.toggle_snooze(Timestamp::now());
                        let _ = snooze_view
                            .update(cx, |view, cx| view.send_limit_recovery(command, cx));
                    })
                }),
            )
    });
    // The composer card's own surface, tinted with the warning color as
    // upstream's warning banner: an 8% tint inside a 28% outline.
    let surface = if theme.is_dark() {
        theme.popover
    } else {
        theme.background
    };
    h_flex()
        .id("limit-banner")
        .mx(px(BANNER_INSET))
        .mb(px(-BANNER_TUCK))
        .pl_1()
        .pr_1()
        .pt(px(5.))
        .pb(px(BANNER_TUCK + 5.))
        .rounded_t(px(look::RADIUS_COMPOSER))
        .border_1()
        .border_color(theme.warning.opacity(0.28))
        .bg(surface.blend(theme.warning.opacity(0.08)))
        .overflow_hidden()
        .flex_wrap()
        .gap_x_1()
        .text_xs()
        .child(
            h_flex()
                .flex_none()
                .w(px(24.))
                .h(px(24.))
                .justify_center()
                .text_color(theme.muted_foreground)
                .child(Icon::new(Lucide::Gauge).size_3()),
        )
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .whitespace_nowrap()
                .child(
                    div()
                        .flex_none()
                        .font_medium()
                        .line_height(px(24.))
                        .child(t.limit_reached),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(theme.muted_foreground)
                        .child(description),
                ),
        )
        .children(actions)
        .into_any_element()
}
