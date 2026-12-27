//! The in-app updater's views, as upstream's desktop updater draws them: the
//! version row of the settings' About section, with a button that checks,
//! downloads, then restarts to install; the sidebar footer's round update
//! button, shown once there is a release to get, and the [`callout()`] over it;
//! and the dialog before tern restarts. [`updater`] keeps where the update
//! stands while tern runs and takes its steps (`tern-updater`).

mod callout;
pub mod text;
pub mod updater;

use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_ui::look::{DownloadArc, Lucide};
use tern_updater::{
    Action, CheckError, DownloadError, Failure, FetchError, InstallError, Phase, ReleaseError,
    Unavailable,
};

use crate::text::{Text, t};

pub use callout::callout;

/// The version row's title, as upstream's `AboutVersionTitle`: "Version",
/// then the running version in a small code chip that copies it.
pub fn version_title(running: &'static str, cx: &App) -> impl IntoElement + use<> {
    let t = t(cx);
    let theme = cx.theme();
    let (muted, foreground) = (theme.muted_foreground, theme.foreground);
    let tooltip = t.copy_version;
    h_flex().items_baseline().gap_2().child(t.version).child(
        div()
            .id("updater-copy-version")
            .font_family(theme.mono_font_family.clone())
            .text_size(px(11.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(muted)
            .cursor_pointer()
            .hover(move |style| style.text_color(foreground))
            .tooltip(move |window, cx| Tooltip::new(tooltip).build(window, cx))
            .on_click(move |_, window, cx| {
                tern_ui::copy_feedback::copy_from_menu(
                    ClipboardItem::new_string(running.to_owned()),
                    window,
                    cx,
                );
            })
            .child(running),
    )
}

/// What the version row says under its title: where the update stands. A
/// download's percentage is in it, so counting dots show that it runs.
pub fn version_help(phase: &Phase, cx: &App) -> AnyElement {
    let status = status(phase, t(cx));
    match phase {
        Phase::Downloading { .. } => {
            RunningText::new("updater-version-status", status).into_any_element()
        }
        _ => status.into_any_element(),
    }
}

/// Text that ends in dots counting ".", "..", "..." while something runs, for
/// a line that already says how far it is and needs no spinner or arc. The
/// dots stand still for a person who asked for less motion.
#[derive(IntoElement)]
struct RunningText {
    id: ElementId,
    text: SharedString,
}

impl RunningText {
    /// `text` comes without dots of its own.
    fn new(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            text: text.into(),
        }
    }
}

/// How many dots a [`RunningText`] shows, counted while it is on screen.
struct Dots {
    shown: usize,
    _count: Task<()>,
}

impl RenderOnce for RunningText {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        const STEP: Duration = Duration::from_millis(500);
        const MOST: usize = 3;
        let shown = if cx.reduce_motion() {
            MOST
        } else {
            let dots = window.use_keyed_state(self.id, cx, |_, cx| Dots {
                shown: 1,
                _count: cx.spawn(async move |dots, cx| {
                    loop {
                        cx.background_executor().timer(STEP).await;
                        let counted = dots.update(cx, |dots: &mut Dots, cx| {
                            dots.shown = dots.shown % MOST + 1;
                            cx.notify();
                        });
                        if counted.is_err() {
                            return;
                        }
                    }
                }),
            });
            dots.read(cx).shown
        };
        SharedString::from(format!("{}{}", self.text, ".".repeat(shown)))
    }
}

/// Where the update stands, in a sentence or two.
pub fn status(phase: &Phase, t: &Text) -> String {
    let version = |phase: &Phase| {
        phase
            .release()
            .map(|release| release.version.to_string())
            .unwrap_or_default()
    };
    match phase {
        Phase::Restarted(Ok(version)) => (t.updated)(&version.to_string()),
        Phase::Restarted(Err(error)) => install_reason(error, t),
        Phase::Idle => t.idle.into(),
        Phase::Checking => t.checking.into(),
        Phase::UpToDate { .. } => t.up_to_date.into(),
        Phase::Available(release) => (t.available)(&release.version.to_string()),
        Phase::Downloading { release, .. } => {
            (t.downloading)(&release.version.to_string(), percent(phase))
        }
        Phase::Ready { release, .. } => (t.ready)(&release.version.to_string()),
        Phase::Installing { release } => (t.installing)(&release.version.to_string()),
        Phase::Installed { release } => (t.installed)(&release.version.to_string()),
        // The new version is in place, so no headline says it is not.
        Phase::Failed(
            failure @ Failure::Install {
                error: InstallError::Relaunch(_),
                ..
            },
        ) => reason(failure, t),
        Phase::Failed(failure) => {
            let headline = match failure {
                Failure::Check(_) => t.check_failed.to_owned(),
                Failure::Download { .. } => (t.download_failed)(&version(phase)),
                Failure::Install { .. } => (t.install_failed)(&version(phase)),
            };
            format!("{headline} {}", reason(failure, t))
        }
        Phase::Unavailable(why) => unavailable(why, t),
    }
}

fn percent(phase: &Phase) -> u32 {
    phase
        .progress()
        .map(|share| (share * 100.0).floor() as u32)
        .unwrap_or(0)
}

/// Why this tern does not update itself.
pub fn unavailable(why: &Unavailable, t: &Text) -> String {
    match why {
        Unavailable::Authorization => t.no_authorization.into(),
        Unavailable::Platform => t.unavailable_platform.into(),
        Unavailable::NotBundled => t.unavailable_not_bundled.into(),
        Unavailable::NotReleased => t.unavailable_not_released.into(),
        Unavailable::Unchecked(_) => t.unavailable_unchecked.into(),
        Unavailable::ReadOnly(folder) => (t.unavailable_read_only)(&folder.display().to_string()),
    }
}

/// What went wrong, and what to do about it.
pub fn reason(failure: &Failure, t: &Text) -> String {
    let fetch = |error: &FetchError| match error {
        FetchError::Unreachable(_) => t.reason_unreachable.to_owned(),
        FetchError::Status { status: 404, .. } => t.reason_missing.to_owned(),
        FetchError::Status { status, .. } => (t.reason_status)(*status),
        FetchError::TooLarge(_) => t.reason_too_large.to_owned(),
        FetchError::Disk(message) => (t.reason_disk)(message),
    };
    match failure {
        Failure::Check(CheckError::Fetch(error)) => fetch(error),
        Failure::Check(CheckError::Release(error)) => match error {
            ReleaseError::Manifest(_) => t.reason_manifest.into(),
            ReleaseError::Changed { .. } => t.reason_changed_release.into(),
            ReleaseError::Signature(_)
            | ReleaseError::Checksums
            | ReleaseError::NotListed(_)
            | ReleaseError::Digest(_) => t.reason_untrusted.into(),
        },
        Failure::Download { error, .. } => match error {
            DownloadError::Fetch(error) => fetch(error),
            DownloadError::Digest => t.reason_digest.into(),
            DownloadError::Disk { message, .. } => (t.reason_disk)(message),
        },
        Failure::Install { error, .. } => install_reason(error, t),
    }
}

fn install_reason(error: &InstallError, t: &Text) -> String {
    match error {
        InstallError::Authorization => t.denied.into(),
        InstallError::Cancelled => t.cancelled.into(),
        InstallError::Busy => t.busy.into(),
        InstallError::Package => t.package_failed.into(),
        InstallError::Installer => t.installer.into(),
        InstallError::Unconfirmed => t.unconfirmed.into(),
        InstallError::Incomplete => t.incomplete.into(),
        InstallError::TimedOut => t.timed_out.into(),
        InstallError::Unsaved => t.unsaved.into(),
        InstallError::Changed => t.reason_changed_download.into(),
        InstallError::Unpack(_) => t.reason_unpack.into(),
        InstallError::Contents => t.reason_contents.into(),
        InstallError::Version { found, .. } => (t.reason_version)(found),
        InstallError::Signature => t.reason_signature.into(),
        InstallError::Unchecked(_) => t.reason_unchecked.into(),
        InstallError::Replace { message, .. } => (t.reason_replace)(message),
        InstallError::Relaunch(_) => t.reason_relaunch.into(),
        InstallError::Unavailable => t.reason_unavailable.into(),
    }
}

/// The version row's button, an outline one as upstream's. Its label
/// follows the step it takes, or the step under way while it is disabled.
/// A download has no spinner, as [`version_help`] says how far it is. `act`
/// runs on a click.
pub fn version_control(
    phase: &Phase,
    cx: &App,
    act: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let t = t(cx);
    let failed = matches!(phase, Phase::Failed(_));
    let label = match (phase.action(), phase) {
        (_, Phase::Checking) => t.checking_button,
        (_, Phase::Downloading { .. }) => t.downloading_button,
        (_, Phase::Installing { .. }) => t.installing_button,
        (Action::Check | Action::Download, _) if failed => t.retry,
        (Action::Check, _) => t.check,
        (Action::Download, _) => t.download,
        (Action::Install, _) => t.restart,
        (Action::None, _) => t.check,
    };
    Button::new("updater-version")
        .outline()
        .small()
        .label(label)
        .loading(matches!(phase, Phase::Checking | Phase::Installing { .. }))
        .disabled(phase.action() == Action::None)
        .on_click(move |_, window, cx| act(window, cx))
        .into_any_element()
}

/// The sidebar footer's update button, as upstream's `SidebarUpdatePill`: a
/// 32px round button with the step's icon, shown only once there is a
/// release to get. While the release downloads, an arc that fills is
/// in its place. `act` runs on a click. Under a [`callout()`] (`called_out`) it
/// has no tooltip, which would cover what the callout says.
pub fn sidebar_button(
    phase: &Phase,
    called_out: bool,
    cx: &App,
    act: impl Fn(&mut Window, &mut App) + 'static,
) -> Option<AnyElement> {
    if !phase.in_sidebar() {
        return None;
    }
    let t = t(cx);
    let version = phase
        .release()
        .map(|release| release.version.to_string())
        .unwrap_or_default();
    let (icon, tooltip) = match phase {
        Phase::Downloading { .. } => {
            let share = phase.progress().unwrap_or(0.);
            let tooltip = (t.tip_downloading)(&version, percent(phase));
            // The button's square, so the footer keeps its shape.
            let id = "updater-sidebar-progress";
            let arc = DownloadArc::new(id, share, tooltip).side(32.);
            return Some(arc.into_any_element());
        }
        Phase::Ready { .. } | Phase::Installing { .. } | Phase::Installed { .. } => {
            (Lucide::RefreshCw, (t.tip_ready)(&version))
        }
        // Nothing to click when only restarting failed: say what to do.
        Phase::Restarted(Err(_)) => (Lucide::TriangleAlert, status(phase, t)),
        Phase::Failed(_) if phase.action() == Action::None => {
            (Lucide::TriangleAlert, status(phase, t))
        }
        Phase::Failed(_) => (Lucide::TriangleAlert, t.tip_failed.to_owned()),
        _ => (Lucide::Download, (t.tip_available)(&version)),
    };
    Some(
        // An open tooltip keeps the text it opened with, so a new text takes a
        // new button, which closes the old one's.
        Button::new(SharedString::from(format!("updater-sidebar-{tooltip}")))
            .ghost()
            .small()
            .rounded(px(16.))
            .size(px(32.))
            .icon(icon)
            .accessibility_label(tooltip.clone())
            .when(!called_out, |button| button.tooltip(tooltip))
            .loading(matches!(phase, Phase::Installing { .. }))
            .disabled(phase.action() == Action::None)
            .on_click(move |_, window, cx| act(window, cx))
            .into_any_element(),
    )
}

/// Who opened the dialog before restarting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asked {
    /// The person, with the restart button.
    ByPerson,
    /// tern, as a download the person started finished. They may be typing.
    ByItself,
}

/// Asks before tern restarts to install `version`, since the restart stops
/// running agents, as upstream asks. `restart` runs on the answer. In a
/// dialog that opened by itself, Enter does nothing until a button has the
/// focus: it may have been meant for the text the person was typing. Esc
/// and "Later" keep the download, and the restart button asks again.
pub fn confirm_install(
    version: &str,
    asked: Asked,
    window: &mut Window,
    cx: &mut App,
    restart: impl Fn(&mut Window, &mut App) + 'static,
) {
    let title = (t(cx).confirm_title)(version);
    let mut body = (t(cx).confirm_body)(updater::running());
    if matches!(
        updater::phase(cx).release().map(|release| release.asset),
        Some(tern_updater::Asset::Deb | tern_updater::Asset::Arch)
    ) {
        body.push(' ');
        body.push_str(t(cx).authorize_package);
    }
    let restart = Rc::new(restart);
    let (later_focus, restart_focus) = (cx.focus_handle(), cx.focus_handle());
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let t = t(cx);
        let (on_enter, on_click) = (restart.clone(), restart.clone());
        let (later_focus, restart_focus) = (later_focus.clone(), restart_focus.clone());
        tern_ui::surfaces::alert(alert, cx)
            .title(title.clone())
            .description(body.clone())
            .footer(
                DialogFooter::new()
                    .child(tern_ui::surfaces::dialog_cancel(t.later).track_focus(&later_focus))
                    .child(
                        Button::new("updater-restart")
                            .primary()
                            .label(t.confirm_ok)
                            .track_focus(&restart_focus)
                            .on_click(move |_, window, cx| {
                                window.close_dialog(cx);
                                on_click(window, cx);
                            }),
                    ),
            )
            // Enter, wherever the focus is in the dialog.
            .on_ok(move |_, window, cx| {
                if later_focus.is_focused(window) {
                    return true;
                }
                let answers = asked == Asked::ByPerson || restart_focus.is_focused(window);
                if answers {
                    on_enter(window, cx);
                }
                answers
            })
    });
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::path::PathBuf;
    use std::rc::Rc;
    use std::time::Duration;

    use gpui_kit::component::{ActiveTheme as _, Root, Theme, WindowExt as _};
    use gpui_kit::test::TestQueryExt as _;
    use gpui_kit::{
        AppContext as _, Background, Context, Entity, IntoElement, Modifiers, ParentElement as _,
        Render, Role, Styled as _, TestAppContext, VisualTestContext, Window, div, point, px,
    };

    use super::{Asked, confirm_install, reason, sidebar_button, status, text};
    use tern_updater::{
        CheckError, DownloadError, Failure, FetchError, InstallError, Phase, Release, ReleaseError,
        Unavailable, Version,
    };

    fn release() -> Release {
        Release {
            asset: tern_updater::Asset::Mac,
            version: Version::parse("1.20261226.0").unwrap(),
            sha256: "a".repeat(64),
            size: 400,
        }
    }

    #[test]
    fn each_language_says_where_the_update_stands() {
        for t in [&text::EN, &text::KO] {
            let downloading = Phase::Downloading {
                release: release(),
                received: 100,
            };
            assert!(status(&downloading, t).contains("1.20261226.0"));
            assert!(status(&downloading, t).contains("25%"));
            let failed = Phase::Failed(Failure::Download {
                release: release(),
                error: DownloadError::Digest,
            });
            assert_eq!(
                status(&failed, t),
                format!(
                    "{} {}",
                    (t.download_failed)("1.20261226.0"),
                    t.reason_digest
                )
            );
            let read_only =
                Phase::Unavailable(Unavailable::ReadOnly(PathBuf::from("/Volumes/tern")));
            assert!(status(&read_only, t).contains("/Volumes/tern"));
        }
    }

    #[test]
    fn an_update_that_only_failed_to_restart_does_not_read_as_uninstalled() {
        for t in [&text::EN, &text::KO] {
            let phase = Phase::Failed(Failure::Install {
                release: release(),
                archive: PathBuf::new(),
                error: InstallError::Relaunch("no shell".into()),
            });
            assert_eq!(status(&phase, t), t.reason_relaunch);
        }
    }

    #[test]
    fn a_missing_release_file_reads_as_not_out_yet() {
        let failure = Failure::Check(CheckError::Fetch(FetchError::Status {
            status: 404,
            url: "https://github.com".into(),
        }));
        assert_eq!(reason(&failure, &text::EN), text::EN.reason_missing);
        let untrusted = Failure::Check(CheckError::Release(ReleaseError::Checksums));
        assert_eq!(reason(&untrusted, &text::KO), text::KO.reason_untrusted);
    }

    #[test]
    fn restart_results_offer_a_fresh_check_without_claiming_success_on_failure() {
        for t in [&text::EN, &text::KO] {
            let version = release().version;
            let updated = Phase::Restarted(Ok(version));
            assert_eq!(status(&updated, t), (t.updated)(&version.to_string()));
            for (error, words) in [
                (InstallError::Cancelled, t.cancelled),
                (InstallError::Unconfirmed, t.unconfirmed),
                (InstallError::Busy, t.busy),
                (InstallError::Installer, t.installer),
                (InstallError::Package, t.package_failed),
                (InstallError::Authorization, t.denied),
                (InstallError::TimedOut, t.timed_out),
                (InstallError::Incomplete, t.incomplete),
            ] {
                let phase = Phase::Restarted(Err(error));
                assert_eq!(status(&phase, t), words);
                assert_eq!(phase.action(), tern_updater::Action::Check);
                assert!(phase.in_sidebar());
            }
        }
    }

    struct Blank;

    impl Render for Blank {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    /// A window with the restart dialog open, and whether it restarted.
    fn dialog(asked: Asked, cx: &mut TestAppContext) -> (Rc<Cell<bool>>, &mut VisualTestContext) {
        cx.update(gpui_kit::component::init);
        let (_, cx) = cx.add_window_view(|window, cx| Root::new(cx.new(|_| Blank), window, cx));
        let restarted = Rc::new(Cell::new(false));
        let answer = restarted.clone();
        cx.update(|window, cx| {
            confirm_install("1.20261226.0", asked, window, cx, move |_, _| {
                answer.set(true)
            });
        });
        cx.run_until_parked();
        assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
        (restarted, cx)
    }

    #[gpui_kit::test]
    fn enter_answers_the_dialog_the_person_opened(cx: &mut TestAppContext) {
        let (restarted, cx) = dialog(Asked::ByPerson, cx);
        cx.simulate_keystrokes("enter");
        assert!(restarted.get());
    }

    #[gpui_kit::test]
    fn typing_never_restarts_from_a_dialog_that_opened_by_itself(cx: &mut TestAppContext) {
        let (restarted, cx) = dialog(Asked::ByItself, cx);
        cx.simulate_keystrokes("a space enter");
        cx.run_until_parked();
        assert!(!restarted.get());
        assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!restarted.get());
        assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
    }

    #[gpui_kit::test]
    fn enter_takes_the_button_that_has_the_focus(cx: &mut TestAppContext) {
        for (keys, expected) in [("tab enter", false), ("tab tab enter", true)] {
            let (restarted, cx) = dialog(Asked::ByItself, cx);
            cx.simulate_keystrokes(keys);
            cx.run_until_parked();
            assert_eq!(restarted.get(), expected, "{keys}");
            assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
        }
    }

    #[gpui_kit::test]
    fn a_click_restarts_from_a_dialog_that_opened_by_itself(cx: &mut TestAppContext) {
        let (restarted, cx) = dialog(Asked::ByItself, cx);
        // A key pressed before the click does not stop it.
        cx.simulate_keystrokes("a");
        let surface = cx.debug_bounds("dialog-0").unwrap();
        let button = surface.bottom_right() - point(px(40.), px(36.));
        cx.simulate_click(button, Modifiers::default());
        assert!(restarted.get());
    }

    /// The sidebar's button in a phase, at the window's top left corner, and
    /// whether a callout is over it.
    struct Sidebar {
        phase: Phase,
        called_out: bool,
    }

    impl Render for Sidebar {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().flex().items_start().children(sidebar_button(
                &self.phase,
                self.called_out,
                cx,
                |_, _| {},
            ))
        }
    }

    fn sidebar(
        called_out: bool,
        cx: &mut TestAppContext,
    ) -> (Entity<Sidebar>, &mut VisualTestContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            // A color nothing else here is painted in marks the tooltip.
            let theme = Theme::global_mut(cx);
            theme.tokens.popover = theme.magenta.into();
        });
        let sidebar = cx.new(|_| Sidebar {
            phase: Phase::Available(release()),
            called_out,
        });
        let content = sidebar.clone();
        let (_, cx) = cx.add_window_view(|window, cx| Root::new(content, window, cx));
        assert!(!shows_tooltip(cx));
        (sidebar, cx)
    }

    fn shows_tooltip(cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let color = Background::from(cx.theme().magenta);
            let quads = window.painted_quads();
            quads.iter().any(|quad| quad.background == color)
        })
    }

    /// Moves the pointer to `x` and rests it there for `millis`.
    fn rest_at(x: f32, millis: u64, cx: &mut VisualTestContext) {
        cx.simulate_mouse_move(point(px(x), px(16.)), None, Modifiers::default());
        cx.executor().advance_clock(Duration::from_millis(millis));
    }

    fn call_out(sidebar: &Entity<Sidebar>, called_out: bool, cx: &mut VisualTestContext) {
        sidebar.update(cx, |sidebar, cx| {
            sidebar.called_out = called_out;
            cx.notify();
        });
    }

    #[gpui_kit::test]
    fn the_sidebar_buttons_tooltip_closes_when_its_text_changes(cx: &mut TestAppContext) {
        let (sidebar, cx) = sidebar(false, cx);
        rest_at(16., 1000, cx);
        assert!(shows_tooltip(cx));

        // A timed check finds a newer release while the pointer rests there.
        let mut newer = release();
        newer.version = Version::parse("1.20261226.1").unwrap();
        sidebar.update(cx, |sidebar, cx| {
            sidebar.phase = Phase::Available(newer);
            cx.notify();
        });
        assert!(!shows_tooltip(cx));
    }

    #[gpui_kit::test]
    fn the_sidebar_button_has_no_tooltip_under_a_callout(cx: &mut TestAppContext) {
        let (sidebar, cx) = sidebar(true, cx);
        let name = |cx: &mut VisualTestContext| {
            cx.update(|window, _| {
                let button = window.find_all_by_role(Role::Button).remove(0);
                button.label().map(str::to_owned)
            })
        };
        let called_out = name(cx);
        rest_at(16., 1000, cx);
        assert!(!shows_tooltip(cx));

        // It is back once the callout is closed and the pointer comes again,
        // and the button has kept its name.
        rest_at(200., 1000, cx);
        call_out(&sidebar, false, cx);
        assert!(!shows_tooltip(cx));
        rest_at(16., 1000, cx);
        assert!(shows_tooltip(cx));
        assert!(called_out.is_some());
        assert_eq!(name(cx), called_out);

        // A callout that comes closes the one that is open.
        call_out(&sidebar, true, cx);
        assert!(!shows_tooltip(cx));

        // And the one the pointer still waits for.
        rest_at(200., 1000, cx);
        call_out(&sidebar, false, cx);
        assert!(!shows_tooltip(cx));
        rest_at(16., 300, cx);
        assert!(!shows_tooltip(cx));
        call_out(&sidebar, true, cx);
        assert!(!shows_tooltip(cx));
        cx.executor().advance_clock(Duration::from_secs(1));
        assert!(!shows_tooltip(cx));
    }
}
