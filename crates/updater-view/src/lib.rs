//! The in-app updater's views, as upstream's desktop updater draws them: the
//! version row of the settings' About section, with a button that checks,
//! downloads, then restarts to install; the sidebar footer's round update
//! button, shown once there is a release to get; and the dialog before tern
//! restarts. The app keeps the updater's state and runs its steps
//! (`tern-updater`); these only draw it.

pub mod text;

use std::f32::consts::PI;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::plot::shape::{Arc, ArcData};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_ui::look::{Lucide, Spinner};
use tern_updater::{
    Action, CheckError, DownloadError, Failure, FetchError, InstallError, Phase, ReleaseError,
    Unavailable,
};

use crate::text::{Text, t};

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

/// What the version row says under its title: where the update stands.
pub fn version_help(phase: &Phase, cx: &App) -> String {
    status(phase, t(cx))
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
        Failure::Install { error, .. } => match error {
            InstallError::Changed => t.reason_changed_download.into(),
            InstallError::Unpack(_) => t.reason_unpack.into(),
            InstallError::Contents => t.reason_contents.into(),
            InstallError::Version { found, .. } => (t.reason_version)(found),
            InstallError::Signature => t.reason_signature.into(),
            InstallError::Unchecked(_) => t.reason_unchecked.into(),
            InstallError::Replace { message, .. } => (t.reason_replace)(message),
            InstallError::Relaunch(_) => t.reason_relaunch.into(),
            InstallError::Unavailable => t.reason_unavailable.into(),
        },
    }
}

/// The version row's button, an outline one as upstream's. Its label
/// follows the step it takes, or the step under way while it is disabled.
/// While a release downloads, the arc beside it fills. `act` runs on a click.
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
    // A download has its spinner in the arc.
    let busy = matches!(phase, Phase::Checking | Phase::Installing { .. });
    h_flex()
        .gap_3()
        .children(
            phase.progress().map(|share| {
                download_gauge("updater-version-progress", share, status(phase, t), cx)
            }),
        )
        .child(
            Button::new("updater-version")
                .outline()
                .small()
                .label(label)
                .loading(busy)
                .disabled(phase.action() == Action::None)
                .on_click(move |_, window, cx| act(window, cx)),
        )
        .into_any_element()
}

/// The sidebar footer's update button, as upstream's `SidebarUpdatePill`: a
/// 32px round button with the step's icon, shown only once there is a
/// release to get. While the release downloads, an arc that fills is
/// in its place. `act` runs on a click.
pub fn sidebar_button(
    phase: &Phase,
    cx: &App,
    act: impl Fn(&mut Window, &mut App) + 'static,
) -> Option<AnyElement> {
    let release = phase.release()?;
    let t = t(cx);
    let version = release.version.to_string();
    let (icon, tooltip) = match phase {
        Phase::Downloading { .. } => {
            return Some(download_gauge(
                "updater-sidebar-progress",
                phase.progress().unwrap_or(0.),
                (t.tip_downloading)(&version, percent(phase)),
                cx,
            ));
        }
        Phase::Ready { .. } | Phase::Installing { .. } | Phase::Installed { .. } => {
            (Lucide::RefreshCw, (t.tip_ready)(&version))
        }
        // Nothing to click when only restarting failed: say what to do.
        Phase::Failed(_) if phase.action() == Action::None => {
            (Lucide::TriangleAlert, status(phase, t))
        }
        Phase::Failed(_) => (Lucide::TriangleAlert, t.tip_failed.to_owned()),
        _ => (Lucide::Download, (t.tip_available)(&version)),
    };
    Some(
        Button::new("updater-sidebar")
            .ghost()
            .small()
            .rounded(px(16.))
            .size(px(32.))
            .icon(icon)
            .tooltip(tooltip)
            .loading(matches!(phase, Phase::Installing { .. }))
            .disabled(phase.action() == Action::None)
            .on_click(move |_, window, cx| act(window, cx))
            .into_any_element(),
    )
}

/// A download under way: a spinner inside an arc that fills with `share`
/// (0 to 1). Upstream's `DesktopUpdateDownloadingIcon` draws a full circle;
/// the arc is open at the bottom, as the maintainer asked, so where it
/// starts and ends shows. There is nothing to click, so it is no button.
fn download_gauge(id: &'static str, share: f32, tooltip: String, cx: &App) -> AnyElement {
    /// Upstream's circle, in a 32px square.
    const RADIUS: f32 = 14.;
    const LINE: f32 = 2.;
    /// Three quarters of a turn, from the lower left over the top to the
    /// lower right. An angle of 0 points up.
    const SWEEP: f32 = 1.5 * PI;
    let color = cx.theme().foreground;
    let label = SharedString::from(tooltip.clone());
    let arc = canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let arc = Arc::new()
                .inner_radius(RADIUS - LINE / 2.)
                .outer_radius(RADIUS + LINE / 2.);
            for (index, share, color) in [(0, 1., color.opacity(0.22)), (1, share, color)] {
                if share > 0. {
                    let start = -SWEEP / 2.;
                    let data = ArcData::new(&(), index, share, start, start + share * SWEEP);
                    arc.paint(&data, color, &bounds, window);
                }
            }
        },
    )
    .absolute()
    .size_full();
    gpui_kit::base::Progress::new(id)
        .value(share * 100.)
        .accessibility_label(label)
        .child(
            div()
                .id("arc")
                .relative()
                .size(px(32.))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
                .child(arc)
                .child(Spinner::new().small().color(color)),
        )
        .into_any_element()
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
    let restart = Rc::new(restart);
    let (later_focus, restart_focus) = (cx.focus_handle(), cx.focus_handle());
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let t = t(cx);
        let (on_enter, on_click) = (restart.clone(), restart.clone());
        let (later_focus, restart_focus) = (later_focus.clone(), restart_focus.clone());
        tern_ui::surfaces::alert(alert, cx)
            .title(title.clone())
            .description(t.confirm_body)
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

    use gpui_kit::component::{Root, WindowExt as _};
    use gpui_kit::{
        AppContext as _, Context, IntoElement, Modifiers, Render, TestAppContext,
        VisualTestContext, Window, div, point, px,
    };

    use super::{Asked, confirm_install, reason, status, text};
    use tern_updater::{
        CheckError, DownloadError, Failure, FetchError, InstallError, Phase, Release, ReleaseError,
        Unavailable, Version,
    };

    fn release() -> Release {
        Release {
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
}
