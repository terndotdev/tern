//! What the launch after a crash shows: a notice above the sidebar's footer,
//! and the dialog it opens with the report, to read, copy or take to a GitHub
//! issue. Both show what `tern-crash-reports` kept, and nothing is sent.

pub mod text;

use std::path::PathBuf;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::notification::{Notification, NotificationDelivery};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::text::TextView;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_core::{dirs, timestamps};
use tern_crash_reports::{Cause, Report, SystemReports, complete, mark_read, unread};
use tern_ui::copy_feedback::copy_from_menu;
use tern_ui::look::{self, Lucide};

use crate::text::{Text, t};

/// The reports nobody read yet, the latest first, the folder they are in and
/// where the system keeps its own.
struct Unread {
    folder: PathBuf,
    system: SystemReports,
    reports: Vec<Report>,
}

impl Global for Unread {}

/// Reads the reports kept in `folder`. Call it at launch, before the window
/// opens. `system` tells more of the ones the user opens.
pub fn install(folder: PathBuf, system: SystemReports, cx: &mut App) {
    cx.set_global(Unread {
        reports: unread(&folder),
        folder,
        system,
    });
}

/// Takes the reports to show or put away. The notice goes with them.
fn take(cx: &mut App) -> Option<Unread> {
    if !cx.has_global::<Unread>() {
        return None;
    }
    let unread = cx.global_mut::<Unread>();
    let taken = Unread {
        folder: unread.folder.clone(),
        system: unread.system.clone(),
        reports: std::mem::take(&mut unread.reports),
    };
    if taken.reports.is_empty() {
        return None;
    }
    cx.refresh_windows();
    Some(taken)
}

/// Puts the reports away, so the next launch does not bring them up again.
fn dismiss(cx: &mut App) {
    let Some(Unread {
        folder, reports, ..
    }) = take(cx)
    else {
        return;
    };
    let ids: Vec<_> = reports.into_iter().map(|report| report.id).collect();
    cx.background_executor()
        .spawn(async move { say_unmarked(mark_read(&folder, &ids)) })
        .detach();
}

/// Opens the reports, once what the system wrote about them is read. The next
/// launch does not bring them up again.
fn view(window: &mut Window, cx: &mut App) {
    let Some(Unread {
        folder,
        system,
        mut reports,
    }) = take(cx)
    else {
        return;
    };
    let reading = cx.background_executor().spawn({
        let folder = folder.clone();
        async move {
            say_unmarked(complete(&folder, &system, &mut reports));
            reports
        }
    });
    window
        .spawn(cx, async move |cx| {
            let reports = reading.await;
            // It fails when the window closed meanwhile.
            let _ = cx.update(|window, cx| open(folder, reports, window, cx));
        })
        .detach();
}

fn say_unmarked(marked: std::io::Result<()>) {
    if let Err(error) = marked {
        eprintln!("tern could not mark a crash report as read: {error}");
    }
}

/// The card above the sidebar's footer while there is a report nobody read. A
/// click opens the report, and its × puts the report away.
pub fn notice(cx: &App) -> Option<AnyElement> {
    let unread = cx.try_global::<Unread>()?;
    if unread.reports.is_empty() {
        return None;
    }
    let (t, theme) = (t(cx), cx.theme());
    let card = h_flex()
        .id("crash-report-notice")
        .debug_selector(|| "crash-report-notice".into())
        .m_2()
        .gap_2()
        .p_2()
        .items_start()
        .rounded_md()
        .cursor_pointer()
        .bg(theme.warning.opacity(0.12))
        .text_color(theme.sidebar_foreground)
        .child(
            Icon::new(Lucide::TriangleAlert)
                .size(px(16.))
                .flex_none()
                .text_color(theme.warning),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .text_xs()
                .child(div().font_medium().child(t.title))
                .child(div().text_color(theme.muted_foreground).child(t.view)),
        )
        .child(
            look::row_icon_button("crash-report-dismiss", Lucide::X, t.dismiss)
                .accessibility_label(t.dismiss)
                .debug_selector(|| "crash-report-dismiss".into())
                .on_click(|_, _, cx| {
                    cx.stop_propagation();
                    dismiss(cx);
                }),
        )
        .on_click(|_, window, cx| view(window, cx));
    Some(card.into_any_element())
}

/// The reports a dialog shows, one at a time.
struct Shown {
    folder: SharedString,
    reports: Vec<Report>,
    index: usize,
    scroll: ScrollHandle,
}

impl Shown {
    fn report(&self) -> Option<&Report> {
        self.reports.get(self.index)
    }

    fn step(&mut self, index: usize, cx: &mut Context<Self>) {
        self.index = index;
        self.scroll.set_offset(Point::default());
        cx.notify();
    }
}

/// Opens the dialog on the latest of `reports`, kept in `folder`.
fn open(folder: PathBuf, reports: Vec<Report>, window: &mut Window, cx: &mut App) {
    let shown = cx.new(|_| Shown {
        folder: dirs::shown(&folder).into(),
        reports,
        index: 0,
        scroll: ScrollHandle::new(),
    });
    window.open_dialog(cx, move |dialog, _, cx| {
        let t = t(cx);
        let (copied, filed) = (shown.clone(), shown.clone());
        tern_ui::surfaces::dialog(dialog, t.title, shown.clone(), cx)
            .w(px(600.))
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("crash-report-copy")
                            .outline()
                            .icon(Lucide::Copy)
                            .label(t.copy)
                            .debug_selector(|| "crash-report-copy".into())
                            .on_click(move |_, window, cx| {
                                if let Some(report) = copied.read(cx).report() {
                                    let text = ClipboardItem::new_string(report.details());
                                    copy_from_menu(text, window, cx);
                                }
                            }),
                    )
                    .child(
                        Button::new("crash-report-issue")
                            .primary()
                            .label(t.open_issue)
                            .debug_selector(|| "crash-report-issue".into())
                            .on_click(move |_, window, cx| {
                                if let Some(report) = filed.read(cx).report().cloned() {
                                    file(&report, window, cx);
                                }
                            }),
                    ),
            )
    });
}

/// Opens a new GitHub issue about `report` in the browser. Its address has no
/// room for the whole report, so that goes to the clipboard first, for the user
/// to paste where the issue asks for it.
fn file(report: &Report, window: &mut Window, cx: &mut App) {
    struct Filed;

    cx.write_to_clipboard(ClipboardItem::new_string(report.details()));
    let t = t(cx);
    let note = Notification::success(t.paste_into_issue)
        .title(t.copied)
        .id::<Filed>()
        .delivery(NotificationDelivery::InApp);
    window.push_notification(note, cx);
    cx.open_url(&report.issue_url());
}

/// Why the run ended, for the user.
fn reason(report: &Report, t: &Text) -> &'static str {
    match report.cause {
        Cause::Panic { .. } | Cause::Crash { .. } => t.failed,
        Cause::Abnormal | Cause::Restart if report.short_of_memory() => t.low_memory,
        Cause::Abnormal => t.stopped,
        Cause::Restart => t.restarted,
    }
}

impl Render for Shown {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, theme) = (t(cx), cx.theme());
        let Some(report) = self.report() else {
            return div();
        };
        let ended = report.ended_at().to_string();
        let ended = timestamps::day_aware_now(&ended, tern_ui::text::locale(cx));
        let (index, count) = (self.index, self.reports.len());
        // The latest report comes first, so an older one is a step forward.
        let step = |id: &'static str, icon, label, to: Option<usize>| {
            look::icon_button(id, icon, label)
                .debug_selector(move || id.into())
                .accessibility_label(label)
                .disabled(to.is_none())
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(to) = to {
                        this.step(to, cx);
                    }
                }))
        };
        let pager = (count > 1).then(|| {
            let older = Some(index + 1).filter(|older| *older < count);
            h_flex()
                .gap_1()
                .child(step(
                    "crash-report-newer",
                    Lucide::ChevronLeft,
                    t.newer,
                    index.checked_sub(1),
                ))
                .child(format!("{}/{count}", index + 1))
                .child(step(
                    "crash-report-older",
                    Lucide::ChevronRight,
                    t.older,
                    older,
                ))
        });
        let muted = |text: StyledText| div().text_color(theme.muted_foreground).child(text);
        v_flex()
            .gap_3()
            .text_sm()
            .child(reason(report, t))
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .h_6()
                            .justify_between()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(div().children(ended))
                            .children(pager),
                    )
                    .child(
                        // Over the scrolled area, so the scrollbar stays put.
                        div()
                            .relative()
                            .w_full()
                            .h(px(260.))
                            .rounded(theme.radius_lg)
                            .border_1()
                            .border_color(theme.border)
                            .child(
                                div()
                                    .id("crash-report-text")
                                    .size_full()
                                    .overflow_y_scroll()
                                    .track_scroll(&self.scroll)
                                    .p_3()
                                    .text_xs()
                                    .child(
                                        // A report's own id, so a selection does
                                        // not go on into the next one.
                                        TextView::markdown(
                                            SharedString::from(report.id.clone()),
                                            report.details(),
                                        )
                                        .selectable(true),
                                    ),
                            )
                            .vertical_scrollbar(&self.scroll),
                    ),
            )
            .child(
                v_flex()
                    .gap_1()
                    .text_xs()
                    .child(muted(StyledText::new(t.paste)))
                    .child(muted(look::with_code(&(t.kept_in)(&self.folder), cx))),
            )
    }
}

#[cfg(test)]
mod tests;
