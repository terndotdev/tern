//! The window's top bar, beside the traffic lights.

use tern_core::panel::{PanelTab, ToolTab};
use tern_ui::look::TOP_BAR_HEIGHT;

use crate::prefs::panels::{Dock, Surface};

use super::*;

/// Where the bar's content starts in full screen, from the window's left
/// edge: the sidebar toggle then lines up with the sidebar's search icon.
const FULL_SCREEN_START: f32 = 11.;

/// The room gpui-kit's title bar keeps before its leading region's content
/// in full screen on macOS (0.75rem), where the traffic lights hide. Other
/// times the bar keeps the room the window's edge needs itself: the traffic
/// lights, or the window controls on Linux and Windows.
const FULL_SCREEN_ROOM: f32 = 12.;

/// How wide the settings page's own column is, below the bar's left part.
const SETTINGS_COLUMN: f32 = 280.;

/// The size of the bar's text, the app's name and the breadcrumb: upstream's
/// `text-sm`.
const BAR_TEXT: Rems = Rems(0.875);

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
        // The column below draws its border inside its width, at the end of
        // the left part.
        let left_part = |sidebar_shown: bool, cx: &App| {
            h_flex().size_full().when(sidebar_shown, |this| {
                this.border_r_1().border_color(cx.theme().border)
            })
        };
        // The Linux close button otherwise removes the window without
        // asking the native close handler to flush pending file edits.
        let bar = TitleBar::new()
            .h(px(TOP_BAR_HEIGHT))
            .on_close_window(|_, window, cx| {
                if close_when_saved(cx) {
                    window.remove_window();
                }
            });
        // The settings page has a column of its own below, and no thread.
        // The left part stays empty, as wide as that column and with its
        // border, so the bar still lines up with it.
        if self.settings.is_some() {
            return bar
                .leading(px(SETTINGS_COLUMN), left_part(true, cx))
                .into_any_element();
        }
        // The bar's left part is as wide as the column below it, and
        // gpui-kit keeps the room for the traffic lights or the window
        // controls inside it. In full screen on macOS its first item moves to
        // where the sidebar's search icon is, from where gpui-kit starts it.
        // Only that item moves, so the part's border stays over the column's.
        let shift = if cfg!(target_os = "macos") && window.is_fullscreen() {
            px(FULL_SCREEN_START - FULL_SCREEN_ROOM)
        } else {
            px(0.)
        };
        // The name and the breadcrumb rise together, so they share a
        // baseline.
        let rise = letter_rise(window, cx);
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
        // Over the right panel, the bar's part as wide as the panel holds its
        // tabs, with the window controls that gpui-kit keeps at that end.
        let (middle_toggles, panel_part) = if let Some(width) = side_panel_width {
            let part = h_flex()
                .size_full()
                .pl_2()
                .pr_2()
                .gap_1()
                .border_l_1()
                .border_color(cx.theme().border)
                .child(tern_panel_view::tabs::strip(self, cx))
                .when(self.listing.is_none(), |this| {
                    this.child(self.render_dock_buttons(Surface::Tools, cx))
                })
                .child(panel_toggles);
            (None, Some((width, part)))
        } else {
            (Some(panel_toggles), None)
        };
        let crumbs = context.is_some() && title.is_some();
        let theme = cx.theme();
        // The left part lines up with the sidebar below it, or fits its
        // buttons while the sidebar is hidden.
        let sidebar_width = (!self.sidebar_hidden).then(|| px(self.sidebar_width(window, cx)));
        let left = left_part(!self.sidebar_hidden, cx)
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
                .ml(shift)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.sidebar_hidden = !this.sidebar_hidden;
                    cx.notify();
                })),
            )
            .child(
                div()
                    .relative()
                    .top(-rise)
                    .text_size(BAR_TEXT)
                    .font_semibold()
                    .child("tern"),
            )
            .child(div().flex_1());
        // Upstream's breadcrumb: the project's badge and name in muted text,
        // a slash, then the thread's title, all 14px; then 28px ghost icon
        // buttons for what acts on it and for the panels. Only its text rises
        // to the name's baseline; the badge stays centered as an icon.
        bar.leading(sidebar_width, left)
            .child(
                h_flex().size_full().child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .pl_3()
                        .pr_2()
                        .gap_2()
                        .justify_between()
                        .child(
                            h_flex()
                                .min_w_0()
                                .gap_3()
                                .text_size(BAR_TEXT)
                                .font_medium()
                                .children(context.map(|project| {
                                    h_flex()
                                        .flex_shrink(1.)
                                        .min_w_0()
                                        .gap_1p5()
                                        .text_color(theme.muted_foreground)
                                        .child(
                                            tern_sidebar_view::card::project_badge(&project, cx)
                                                .size(px(14.)),
                                        )
                                        .child(
                                            div()
                                                .relative()
                                                .top(-rise)
                                                .min_w_0()
                                                .truncate()
                                                .child(project),
                                        )
                                }))
                                .when(crumbs, |this| {
                                    this.child(
                                        div()
                                            .relative()
                                            .top(-rise)
                                            .flex_none()
                                            .font_weight(FontWeight::NORMAL)
                                            .text_color(theme.muted_foreground)
                                            .child("/"),
                                    )
                                })
                                .child(
                                    div()
                                        .relative()
                                        .top(-rise)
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
                ),
            )
            .when_some(panel_part, |this, (width, part)| this.trailing(width, part))
            .into_any_element()
    }

    /// The top bar's panel buttons: the Changes tab, as Cmd-D toggles it,
    /// and the right panel, put away or brought back with its tabs.
    fn render_panel_toggles(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let t = t(cx);
        let changes = PanelTab::Tool(ToolTab::Changes);
        let listing = self.listing.is_some();
        let (dock, panel_open) = if listing {
            (Dock::Right, self.listing_panel_shown())
        } else {
            (prefs::get(cx).panels.tools.dock, self.panel.tabs.is_shown())
        };
        let icon = match (dock, panel_open) {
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
        let toggle = look::icon_button("toggle-right-panel", icon, tooltip)
            .size(px(BAR_BUTTON))
            .selected(panel_open)
            .disabled(listing && self.panel.tabs.is_empty())
            .on_click(cx.listener(|this, _, window, cx| this.toggle_right_panel(window, cx)));
        let buttons = h_flex().flex_none().gap_1();
        if listing {
            return buttons.child(toggle);
        }
        buttons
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
                    .selected(self.panel.tabs.is_active(&changes))
                    .tooltip_with_action(git_text(cx).changes, &ToggleChanges, None)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_changes(cx))),
            )
            .child(toggle)
    }
}

/// How far the bar's text rises from the middle of its line, so that its
/// lowercase letters, not its line box, look centered with the window buttons
/// and the sidebar toggle beside it.
///
/// A line places its text by the font's ascent and descent, which leaves the
/// middle of the x-height `(ascent - descent - x-height) / 2` below the
/// middle of the line: about 1.6px for the 14px system font on macOS, and a
/// different amount for each platform's UI font, so it is read from the font
/// rather than written down. A font that gives no x-height keeps its line
/// centered.
fn letter_rise(window: &Window, cx: &App) -> Pixels {
    let text = window.text_system();
    let size = BAR_TEXT.to_pixels(window.rem_size());
    let name = text.resolve_font(&Font {
        weight: FontWeight::SEMIBOLD,
        ..font(cx.theme().font_family.clone())
    });
    let x_height = text.x_height(name, size);
    if x_height <= px(0.) {
        return px(0.);
    }
    // Platforms give the descent as a distance below the baseline, negative.
    let descent = text.descent(name, size).abs();
    // gpui-kit centers the bar's content above the bar's bottom border, so
    // half a border higher than the traffic lights, which sit in the middle
    // of the whole bar. Rising half a border less puts the letters between
    // the two, within a device pixel of both on a 2x screen.
    (text.ascent(name, size) - descent - x_height - px(BAR_BORDER)) / 2.
}

/// Where macOS draws the traffic lights in the window, as upstream's
/// desktop app places them: 16px in, centered in the top bar (the buttons
/// are 14px across).
pub const TRAFFIC_LIGHT_POSITION: (f32, f32) = (16., TOP_BAR_HEIGHT / 2. - 7.);

/// The bottom border gpui-kit's title bar draws inside its height.
const BAR_BORDER: f32 = 1.;

/// The top bar's icon buttons, upstream's `size-7`.
pub(super) const BAR_BUTTON: f32 = 28.;

/// The widest the thread's title gets, leaving room for where it is.
const TITLE_WIDTH: f32 = 420.;
