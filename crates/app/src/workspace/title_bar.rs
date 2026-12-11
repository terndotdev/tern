//! The window's top bar, beside the traffic lights.

use tern_core::panel::{PanelTab, ToolTab};
use tern_ui::look::TOP_BAR_HEIGHT;

use crate::prefs::panels::{Dock, Surface};

use super::*;

/// The width of the border between the sidebar and the main area.
const DIVIDER: f32 = 1.;

/// The padding gpui-component's title bar gives its content in full screen
/// (0.75rem), on top of the padding tern sets.
const FULL_SCREEN_PADDING: f32 = 12.;

/// Where the bar's content starts in full screen, from the window's left
/// edge: the sidebar toggle then lines up with the sidebar's search icon.
const FULL_SCREEN_START: f32 = 11.;

/// Room for the traffic lights, where the bar's content starts otherwise.
const TRAFFIC_LIGHTS: f32 = 80.;

impl Workspace {
    /// The window's top bar, in place of the system title bar: the app and
    /// its sidebar controls beside the traffic lights, then what the main
    /// view shows, with its settings.
    ///
    /// While the right panel shows, the bar's part over it holds the
    /// panel's tabs and the panel buttons, as upstream's right panel tab bar
    /// sits in the top bar's row.
    pub(super) fn render_title_bar(
        &self,
        side_panel_width: Option<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = t(cx);
        // Where the bar's content starts. Full screen hides the traffic
        // lights, and gpui-component then pads the content itself, so tern
        // sets no padding and moves the content by what is left over.
        let (inset, padding, shift) = if window.is_fullscreen() {
            (
                FULL_SCREEN_START,
                0.,
                FULL_SCREEN_START - FULL_SCREEN_PADDING,
            )
        } else {
            (TRAFFIC_LIGHTS, TRAFFIC_LIGHTS, 0.)
        };
        let (padding, shift) = (px(padding), px(shift));
        // The settings page has a column of its own below, and no thread.
        if self.settings.is_some() {
            return TitleBar::new()
                .h(px(TOP_BAR_HEIGHT))
                .pl(padding)
                .child(
                    h_flex()
                        .size_full()
                        .child(
                            h_flex()
                                .flex_none()
                                .ml(shift)
                                .w(px(280. - inset - DIVIDER))
                                .child(div().text_sm().font_semibold().child("tern")),
                        )
                        .child(
                            h_flex()
                                .flex_1()
                                .h_full()
                                .border_l_1()
                                .border_color(cx.theme().border),
                        ),
                )
                .into_any_element();
        }
        let (title, context, settings) = match (self.draft.as_ref(), self.selected_thread()) {
            (Some(draft), _) => {
                let project = self
                    .shell()
                    .projects
                    .iter()
                    .find(|project| &project.id == draft);
                (
                    Some(SharedString::from(t.new_thread)),
                    project.map(|project| SharedString::from(project.title.clone())),
                    project.map(|project| {
                        self.render_settings(Target::Draft(project.id.clone()), cx)
                            .into_any_element()
                    }),
                )
            }
            (None, Some(thread)) => {
                let project = self
                    .shell()
                    .projects
                    .iter()
                    .find(|project| project.id == thread.project_id)
                    .map(|project| SharedString::from(project.title.clone()));
                (
                    Some(SharedString::from(thread.title.clone())),
                    project,
                    Some(
                        self.render_settings(Target::Thread(thread.id.clone()), cx)
                            .into_any_element(),
                    ),
                )
            }
            (None, None) => (self.opened_subagent_title.clone(), None, None),
        };
        let panel_toggles = self.render_panel_toggles(cx);
        let (middle_toggles, panel_part) = if let Some(width) = side_panel_width {
            let part = h_flex()
                .flex_none()
                .w(width)
                .h_full()
                .pl_2()
                .pr_2()
                .gap_1()
                .border_l_1()
                .border_color(cx.theme().border)
                .child(self.render_panel_tabs(cx))
                .child(self.render_dock_buttons(Surface::Tools, cx))
                .child(panel_toggles);
            (None, Some(part))
        } else {
            (Some(panel_toggles), None)
        };
        let crumbs = context.is_some() && title.is_some();
        let theme = cx.theme();
        // The left part lines up with the sidebar below it, past the traffic
        // lights the title bar leaves room for. The sidebar draws its border
        // inside its width, so the divider here starts one border earlier.
        let left = h_flex()
            .flex_none()
            .ml(shift)
            .when(!self.sidebar_hidden, |this| {
                this.w(px(self.sidebar_width(window, cx) - inset - DIVIDER))
            })
            .gap_1()
            .pr_2()
            .child(
                tern_ui::look::icon_button(
                    "toggle-sidebar",
                    if self.sidebar_hidden {
                        tern_ui::look::Lucide::PanelLeftOpen
                    } else {
                        tern_ui::look::Lucide::PanelLeftClose
                    },
                    sidebar_text(cx).toggle_sidebar,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.sidebar_hidden = !this.sidebar_hidden;
                    cx.notify();
                })),
            )
            .child(div().text_sm().font_semibold().child("tern"))
            .child(div().flex_1());
        // Upstream's breadcrumb: the project's badge and name in muted text,
        // a slash, then the thread's title, all 14px; then 28px ghost icon
        // buttons for what acts on it and for the panels.
        TitleBar::new()
            .h(px(TOP_BAR_HEIGHT))
            .pl(padding)
            .child(
                h_flex()
                    .size_full()
                    .child(left)
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .pl_3()
                            .pr_2()
                            .gap_2()
                            .justify_between()
                            .when(!self.sidebar_hidden, |this| {
                                this.border_l_1().border_color(theme.border)
                            })
                            .child(
                                h_flex()
                                    .min_w_0()
                                    .gap_3()
                                    .text_sm()
                                    .font_medium()
                                    .children(context.map(|project| {
                                        h_flex()
                                            .flex_shrink(1.)
                                            .min_w_0()
                                            .gap_1p5()
                                            .text_color(theme.muted_foreground)
                                            .child(
                                                tern_sidebar_view::card::project_badge(
                                                    &project, cx,
                                                )
                                                .size(px(14.)),
                                            )
                                            .child(div().min_w_0().truncate().child(project))
                                    }))
                                    .when(crumbs, |this| {
                                        this.child(
                                            div()
                                                .flex_none()
                                                .font_weight(FontWeight::NORMAL)
                                                .text_color(theme.muted_foreground)
                                                .child("/"),
                                        )
                                    })
                                    .child(
                                        div()
                                            .min_w_0()
                                            .max_w(px(TITLE_WIDTH))
                                            .truncate()
                                            .children(title),
                                    )
                                    .children(
                                        self.draft
                                            .is_none()
                                            .then(|| self.render_pull_request_mark(cx))
                                            .flatten(),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .flex_none()
                                    .gap_1()
                                    .children(settings)
                                    .children(middle_toggles),
                            ),
                    )
                    .children(panel_part),
            )
            .into_any_element()
    }

    /// The top bar's panel buttons: the Changes tab, as Cmd-D toggles it,
    /// and the right panel, put away or brought back with its tabs.
    fn render_panel_toggles(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let t = t(cx);
        let changes = PanelTab::Tool(ToolTab::Changes);
        let panel_open = self.panel_tabs.is_shown();
        let icon = match (prefs::get(cx).panels.tools.dock, panel_open) {
            (Dock::Right, false) => Lucide::PanelRightOpen,
            (Dock::Right, true) => Lucide::PanelRightClose,
            (Dock::Bottom, _) => Lucide::PanelBottom,
        };
        let tooltip = if panel_open {
            t.hide_right_panel
        } else {
            t.show_right_panel
        };
        let terminal_open = self.drawer_is_open();
        h_flex()
            .flex_none()
            .gap_1()
            .child(self.render_thread_panel_button(cx))
            .child(
                Button::new("toggle-terminal")
                    .ghost()
                    .small()
                    .size(px(BAR_BUTTON))
                    .icon(Lucide::SquareTerminal)
                    .selected(terminal_open)
                    .disabled(self.draft.is_some() || self.thread_folder().is_none())
                    .tooltip_with_action(
                        tern_terminal_view::text::t(cx).terminal,
                        &ToggleTerminal,
                        None,
                    )
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_terminal(window, cx))),
            )
            .child(
                Button::new("toggle-changes")
                    .ghost()
                    .small()
                    .size(px(BAR_BUTTON))
                    .icon(Lucide::FileDiff)
                    .selected(self.panel_tabs.is_active(&changes))
                    .tooltip_with_action(git_text(cx).changes, &ToggleChanges, None)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_changes(cx))),
            )
            .child(
                look::icon_button("toggle-right-panel", icon, tooltip)
                    .size(px(BAR_BUTTON))
                    .selected(panel_open)
                    .on_click(
                        cx.listener(|this, _, window, cx| this.toggle_right_panel(window, cx)),
                    ),
            )
    }
}

/// Where macOS draws the traffic lights in the window, as upstream's
/// desktop app places them: 16px in, centered in the top bar (the buttons
/// are 14px across).
pub const TRAFFIC_LIGHT_POSITION: (f32, f32) = (16., TOP_BAR_HEIGHT / 2. - 7.);

/// The top bar's icon buttons, upstream's `size-7`.
pub(super) const BAR_BUTTON: f32 = 28.;

/// The widest the thread's title gets, leaving room for where it is.
const TITLE_WIDTH: f32 = 420.;
