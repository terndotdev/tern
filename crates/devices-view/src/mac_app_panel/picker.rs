//! What the tab lists with nothing mirrored: the Mac apps the thread's Xcode
//! project builds with the last build's log, the windows of the apps that
//! run, and the apps launched lately.

use gpui_kit::component::button::Button;

use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_devices::mac_app::apps;
use tern_devices::mac_app::windows::{AppGroup, AppWindow};
use tern_devices::mac_app::xcode_build::MacScheme;
use tern_ui::look::{self, Lucide, SkeletonShape, Spinner};
use tern_ui::pictures::cover;

use super::build::{BuildState, Xcode, container_name};
use super::{ICON, IconKey, MacAppPanel, is_launchable};

/// How many of the log's last lines the picker draws.
const LOG_SHOWN: usize = 400;

impl MacAppPanel {
    pub(super) fn render_picker(&self, cx: &mut Context<Self>) -> AnyElement {
        let strings = crate::text::t(cx).mac_app;
        let theme = cx.theme();
        let header = h_flex()
            .flex_none()
            .h_10()
            .px_3()
            .gap_1()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .font_medium()
                    .truncate()
                    .child(strings.tab),
            )
            .child(
                look::icon_button("mac-app-refresh", Lucide::RefreshCw, strings.refresh)
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            )
            .child(
                Button::new("mac-app-open")
                    .outline()
                    .xsmall()
                    .label(strings.open_app)
                    .on_click(cx.listener(|this, _, window, cx| this.pick_app(window, cx))),
            );
        let hint = div()
            .px(px(10.))
            .pb_1()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(strings.hint);
        let windows = self.render_windows(cx);
        let recent = self.render_recent(cx);
        let xcode = self.render_xcode(cx);
        v_flex()
            .size_full()
            .child(header)
            .child(
                v_flex()
                    .id("mac-app-picker")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_2()
                    .gap_1()
                    .child(hint)
                    .children(xcode)
                    .child(windows)
                    .children(recent),
            )
            .into_any_element()
    }

    fn render_windows(&self, cx: &mut Context<Self>) -> Div {
        let strings = crate::text::t(cx).mac_app;
        let theme = cx.theme();
        let mut list = v_flex().gap_0p5().child(heading(strings.windows, cx));
        if self.groups.is_empty() {
            list = list.child(
                div()
                    .px(px(10.))
                    .py_1()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(strings.no_windows),
            );
        }
        for group in &self.groups {
            list = list.child(self.render_group(group, cx));
        }
        list
    }

    /// An app's windows: one row for an app with one window, else the app
    /// over a row per window.
    fn render_group(&self, group: &AppGroup, cx: &mut Context<Self>) -> AnyElement {
        let strings = crate::text::t(cx).mac_app;
        let icon = app_icon(self.icon(&IconKey::App(group.pid)), cx);
        let title = |window: &AppWindow| -> SharedString {
            match window.title.is_empty() {
                true => strings.untitled.into(),
                false => window.title.clone().into(),
            }
        };
        if let [window] = group.windows.as_slice() {
            let picked = window.clone();
            return row(("mac-app-window", window.id as usize), cx)
                .child(icon)
                .child(
                    div()
                        .flex_none()
                        .max_w(relative(0.5))
                        .truncate()
                        .child(group.app.clone()),
                )
                .child(muted(title(window), cx))
                .on_click(cx.listener(move |this, _, _, cx| this.pick(picked.clone(), cx)))
                .into_any_element();
        }
        let theme = cx.theme();
        v_flex()
            .child(
                h_flex()
                    .h_8()
                    .gap(px(10.))
                    .px(px(10.))
                    .text_sm()
                    .text_color(theme.foreground)
                    .child(icon)
                    .child(div().flex_1().min_w_0().truncate().child(group.app.clone())),
            )
            .children(group.windows.iter().map(|window| {
                let picked = window.clone();
                row(("mac-app-window", window.id as usize), cx)
                    .pl(px(10. + ICON + 10.))
                    .child(div().flex_1().min_w_0().truncate().child(title(window)))
                    .on_click(cx.listener(move |this, _, _, cx| this.pick(picked.clone(), cx)))
            }))
            .into_any_element()
    }

    fn render_recent(&self, cx: &mut Context<Self>) -> Option<Div> {
        let recent: Vec<_> = self
            .recent
            .list()
            .iter()
            .filter(|app| is_launchable(app))
            .cloned()
            .collect();
        if recent.is_empty() {
            return None;
        }
        let strings = crate::text::t(cx).mac_app;
        let rows: Vec<AnyElement> = recent
            .into_iter()
            .enumerate()
            .map(|(index, app)| {
                let icon = app_icon(self.icon(&IconKey::File(app.clone())), cx);
                let folder: SharedString = app
                    .parent()
                    .map(|parent| parent.to_string_lossy().into_owned())
                    .unwrap_or_default()
                    .into();
                let (launched, forgotten) = (app.clone(), app.clone());
                let panel = cx.weak_entity();
                row(("mac-app-recent", index), cx)
                    .child(icon)
                    .child(div().flex_none().child(apps::app_name(&app)))
                    .child(muted(folder, cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.launch(launched.clone(), Vec::new(), cx)
                    }))
                    .context_menu(move |menu, _, cx| {
                        let panel = panel.clone();
                        let forgotten = forgotten.clone();
                        menu.item(
                            PopupMenuItem::new(crate::text::t(cx).mac_app.forget).on_click(
                                move |_, _, cx| {
                                    let _ = panel.update(cx, |this, cx| {
                                        this.recent.forget(&forgotten);
                                        cx.notify();
                                    });
                                },
                            ),
                        )
                    })
                    .into_any_element()
            })
            .collect();
        Some(
            v_flex()
                .gap_0p5()
                .pt_2()
                .child(heading(strings.recent, cx))
                .children(rows),
        )
    }

    /// The Mac apps the thread's Xcode project builds, each with "Build and
    /// Run", and the last build's state and log.
    fn render_xcode(&self, cx: &mut Context<Self>) -> Option<Div> {
        let strings = crate::text::t(cx).mac_app;
        let theme = cx.theme();
        let section = v_flex()
            .gap_0p5()
            .pb_2()
            .child(heading(strings.xcode_project, cx));
        let section = match &self.xcode {
            Xcode::None => return None,
            Xcode::Reading => section.child(scheme_skeleton(strings.xcode_reading, cx)),
            Xcode::Missing => section.child(
                h_flex()
                    .min_h_8()
                    .gap_2()
                    .px(px(10.))
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(div().flex_1().child(strings.xcode_missing))
                    .child(
                        Button::new("mac-app-choose-xcode")
                            .outline()
                            .xsmall()
                            .label(crate::text::t(cx).choose_xcode)
                            .on_click(|_, _, cx| crate::xcode::choose(cx)),
                    ),
            ),
            Xcode::Found(schemes) => {
                let rows: Vec<AnyElement> = schemes
                    .iter()
                    .enumerate()
                    .map(|(index, scheme)| self.render_scheme(index, scheme, cx))
                    .collect();
                section.children(rows)
            }
        };
        Some(section.children(self.render_build(cx)))
    }

    fn render_scheme(
        &self,
        index: usize,
        scheme: &MacScheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let strings = crate::text::t(cx).mac_app;
        let theme = cx.theme();
        let building = self.build.as_ref().is_some_and(|build| build.running());
        let this_one = building
            && self
                .build
                .as_ref()
                .is_some_and(|build| &build.scheme == scheme);
        let built = scheme.clone();
        let action = match this_one {
            true => Button::new(("mac-app-stop-build", index))
                .outline()
                .xsmall()
                .label(strings.stop)
                .on_click(cx.listener(|this, _, _, cx| this.stop_build(cx))),
            false => Button::new(("mac-app-build", index))
                .outline()
                .xsmall()
                .icon(Icon::new(Lucide::Hammer).size_3())
                .label(strings.build_and_run)
                .disabled(building)
                .on_click(cx.listener(move |this, _, _, cx| this.build(built.clone(), cx))),
        };
        h_flex()
            .h_8()
            .gap(px(10.))
            .px(px(10.))
            .text_sm()
            .text_color(theme.foreground)
            .child(
                Icon::new(Lucide::AppWindowMac)
                    .size(px(ICON))
                    .text_color(theme.muted_foreground),
            )
            .child(div().flex_none().child(scheme.scheme.clone()))
            .child(muted(container_name(scheme).into(), cx))
            .child(action)
            .into_any_element()
    }

    /// The last build: whether it runs, built or failed, its first error,
    /// and its log, which opens and closes.
    fn render_build(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let build = self.build.as_ref()?;
        let strings = crate::text::t(cx).mac_app;
        let theme = cx.theme();
        let (state, color) = match build.state {
            BuildState::Running => (
                Spinner::new().small().into_any_element(),
                theme.muted_foreground,
            ),
            BuildState::Succeeded => (
                Icon::new(IconName::CircleCheck)
                    .size_3p5()
                    .text_color(theme.success)
                    .into_any_element(),
                theme.foreground,
            ),
            BuildState::Failed => (
                Icon::new(IconName::CircleX)
                    .size_3p5()
                    .text_color(theme.danger)
                    .into_any_element(),
                theme.danger,
            ),
        };
        let label = match build.state {
            BuildState::Running => strings.building,
            BuildState::Succeeded => strings.build_succeeded,
            BuildState::Failed => strings.build_failed,
        };
        let open = self.log_open;
        let header = h_flex()
            .id("mac-app-build-header")
            .h_8()
            .gap_2()
            .px(px(10.))
            .text_sm()
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| {
                this.log_open = !this.log_open;
                if this.log_open {
                    this.log_scroll.scroll_to_bottom();
                }
                cx.notify();
            }))
            .child(state)
            .child(div().flex_none().text_sm().text_color(color).child(label))
            .child(muted(build.scheme.scheme.clone().into(), cx))
            .child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(if open {
                        strings.hide_log
                    } else {
                        strings.show_log
                    }),
            )
            .child(
                Icon::new(if open {
                    IconName::ChevronUp
                } else {
                    IconName::ChevronDown
                })
                .size_3p5()
                .text_color(theme.muted_foreground),
            );
        let first_error = (build.state == BuildState::Failed)
            .then(|| build.log.errors().first())
            .flatten()
            .map(|error| {
                let error = tern_devices::mac_app::xcode_build::short_error(error).to_owned();
                div()
                    .px(px(10.))
                    .pb_2()
                    .text_xs()
                    .text_color(theme.danger)
                    .child(error)
            });
        let log = open.then(|| {
            let skipped = build.log.lines().len().saturating_sub(LOG_SHOWN);
            let lines: Vec<AnyElement> = build
                .log
                .lines()
                .skip(skipped)
                .map(|line| {
                    let error = tern_devices::mac_app::xcode_build::is_error(line);
                    div()
                        .text_color(if error {
                            theme.danger
                        } else {
                            theme.muted_foreground
                        })
                        .child(line.clone())
                        .into_any_element()
                })
                .collect();
            div()
                .id("mac-app-build-log")
                .max_h(px(240.))
                .overflow_y_scroll()
                .track_scroll(&self.log_scroll)
                .border_t_1()
                .border_color(theme.border)
                .px(px(10.))
                .py_1p5()
                .font_family(theme.mono_font_family.clone())
                .text_xs()
                .children(lines)
        });
        Some(
            v_flex()
                .mt_1()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.border)
                .bg(theme.muted.opacity(0.4))
                .child(header)
                .children(first_error)
                .children(log)
                .into_any_element(),
        )
    }
}

/// A section's heading in the picker.
fn heading(text: &'static str, cx: &App) -> Div {
    div()
        .px(px(10.))
        .pt_2()
        .pb_1()
        .text_xs()
        .font_medium()
        .text_color(cx.theme().muted_foreground)
        .child(text)
}

/// A row to click in the picker, as the panel's empty state lists its
/// surfaces.
fn row(id: impl Into<ElementId>, cx: &App) -> Stateful<Div> {
    let theme = cx.theme();
    h_flex()
        .id(id)
        .h_8()
        .gap(px(10.))
        .px(px(10.))
        .rounded(theme.radius)
        .text_sm()
        .text_color(theme.foreground)
        .cursor_pointer()
        .hover(|row| row.bg(theme.accent.opacity(0.6)))
}

/// Muted text that takes the rest of a row.
fn muted(text: SharedString, cx: &App) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .truncate()
        .text_color(cx.theme().muted_foreground)
        .child(text)
}

/// An app's icon in a row, or a window's mark when it has none.
fn app_icon(image: Option<std::sync::Arc<Image>>, cx: &App) -> AnyElement {
    match image {
        Some(image) => img(cover(&image, size(px(ICON), px(ICON))))
            .flex_none()
            .size(px(ICON))
            .into_any_element(),
        None => Icon::new(Lucide::AppWindowMac)
            .size(px(ICON))
            .text_color(cx.theme().muted_foreground)
            .into_any_element(),
    }
}

/// The shape of the scheme rows while the folder's Xcode project is read the
/// first time: an icon, a name and a project, as [`MacAppPanel::render_scheme`]
/// lays them out. Their "Build and Run" buttons are left out, since nothing
/// can be built until the read ends.
fn scheme_skeleton(label: &'static str, cx: &App) -> Stateful<Div> {
    v_flex()
        .id("mac-app-xcode-loading")
        .role(Role::ProgressIndicator)
        .aria_label(label)
        .gap_0p5()
        .children([(20., 12.), (16., 20.)].map(|(name, project)| {
            h_flex()
                .h_8()
                .gap(px(10.))
                .px(px(10.))
                .child(
                    look::skeleton(SkeletonShape::Line, cx)
                        .size(px(ICON))
                        .flex_none(),
                )
                .child(
                    look::skeleton(SkeletonShape::Line, cx)
                        .w(rems(name / 4.))
                        .h_2p5(),
                )
                .child(
                    look::skeleton(SkeletonShape::Line, cx)
                        .w(rems(project / 4.))
                        .h_2(),
                )
        }))
}
