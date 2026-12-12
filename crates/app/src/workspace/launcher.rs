//! The panel's launcher: what shows in the panel with no tab open, and the
//! menu of the "+" after its tabs, as upstream's `RightPanelEmptyState` and
//! add-surface menu (`apps/web/src/components/RightPanelTabs.tsx`). Each
//! surface the panel can open here, with its letter, which opens it while
//! the launcher has focus. One that cannot open says why in a tooltip.

use tern_core::panel::ToolTab;
use tern_core::panel::launcher::{self, Highlight, Offer, Surface, Unavailable};
use tern_ui::look::{Lucide, TOP_BAR_HEIGHT};

use super::*;

pub(super) const CONTEXT: &str = "PanelLauncher";

/// How the launcher is drawn.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Style {
    /// Centered in the empty panel, under a title.
    Empty,
    /// The rows of the "+" menu.
    Menu,
}

/// The surface the user picked.
pub(super) struct Open(pub Surface);

pub(super) struct Launcher {
    style: Style,
    focus: FocusHandle,
    offers: Vec<Offer>,
    highlight: Highlight,
}

impl EventEmitter<Open> for Launcher {}

impl Focusable for Launcher {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Launcher {
    pub(super) fn new(style: Style, cx: &mut Context<Self>) -> Self {
        Self {
            style,
            focus: cx.focus_handle(),
            offers: Vec::new(),
            highlight: Highlight::default(),
        }
    }

    /// What it lists now. The workspace sets it as it draws.
    pub(super) fn set_offers(&mut self, offers: Vec<Offer>) {
        self.offers = offers;
    }

    /// Starts with no row highlighted, as each time the menu opens.
    pub(super) fn reset(&mut self) {
        self.highlight = Highlight::default();
    }

    /// The surfaces that can open, by their place in `offers`.
    fn available(&self) -> Vec<usize> {
        (0..self.offers.len())
            .filter(|index| self.offers[*index].available())
            .collect()
    }

    fn key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        let modified = modifiers.platform || modifiers.control || modifiers.alt;
        let available = self.available();
        let count = available.len();
        if !modified {
            match keystroke.key.as_str() {
                "down" | "right" => self.highlight.next(count),
                "up" | "left" => self.highlight.previous(count),
                "enter" => match self.highlight.get(count) {
                    Some(place) => cx.emit(Open(self.offers[available[place]].surface)),
                    None => return,
                },
                _ => {
                    if let Some(surface) = launcher::for_key(&self.offers, &keystroke.key, false) {
                        cx.stop_propagation();
                        cx.emit(Open(surface));
                    }
                    return;
                }
            }
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn row(&self, index: usize, place: Option<usize>, cx: &mut Context<Self>) -> AnyElement {
        let offer = self.offers[index];
        let theme = cx.theme();
        let highlighted = place.is_some() && place == self.highlight.get(self.available().len());
        let menu = self.style == Style::Menu;
        let shortcut = div()
            .flex_none()
            .text_xs()
            .font_medium()
            .text_color(theme.muted_foreground)
            .child(offer.surface.shortcut().to_string())
            .map(|key| match menu {
                // Upstream's `MenuShortcut`.
                true => key.ml_auto(),
                // Upstream's `Kbd`.
                false => key
                    .h_5()
                    .min_w_5()
                    .px_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .bg(theme.foreground.opacity(0.07)),
            });
        let icon = Icon::new(icon(offer.surface)).size_4().when(menu, |icon| {
            icon.text_color(theme.muted_foreground.opacity(0.8))
        });
        let row = h_flex()
            .id(("panel-launcher-row", index))
            .w_full()
            .items_center()
            .text_sm()
            .text_color(theme.foreground)
            .map(|row| match menu {
                // Upstream's `MenuItem`.
                true => row
                    .min_h(px(28.))
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded(px(4.))
                    .when(highlighted, |row| row.bg(theme.accent)),
                // Upstream's empty state rows.
                false => row
                    .h_8()
                    .gap(px(10.))
                    .px(px(10.))
                    .rounded(theme.radius)
                    .when(highlighted, |row| row.bg(theme.accent.opacity(0.6))),
            })
            .child(icon)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(label(offer.surface, cx)),
            )
            .child(shortcut);
        match (place, offer.unavailable) {
            (Some(place), None) => {
                let surface = offer.surface;
                row.cursor_pointer()
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        match hovered {
                            true => this.highlight.set(Some(place)),
                            false => this.highlight.leave(place),
                        }
                        cx.notify();
                    }))
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(Open(surface))))
                    .into_any_element()
            }
            (_, reason) => {
                let reason: SharedString = reason
                    .map(|reason| why(reason, cx))
                    .unwrap_or_default()
                    .into();
                row.cursor_default()
                    .opacity(if menu { 0.64 } else { 0.5 })
                    .tooltip(move |window, cx| Tooltip::new(reason.clone()).build(window, cx))
                    .into_any_element()
            }
        }
    }
}

impl Render for Launcher {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut available = 0;
        let rows: Vec<AnyElement> = (0..self.offers.len())
            .map(|index| {
                let place = self.offers[index].available().then(|| {
                    available += 1;
                    available - 1
                });
                self.row(index, place, cx)
            })
            .collect();
        let root = div()
            .id("panel-launcher")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event, _, cx| this.key_down(event, cx)));
        match self.style {
            Style::Menu => root.min_w(px(200.)).child(v_flex().children(rows)),
            Style::Empty => {
                let theme = cx.theme();
                root.size_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .overflow_y_scroll()
                    .px_6()
                    // Centered in the panel with its tabs' row above it.
                    .pb(px(TOP_BAR_HEIGHT))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| window.focus(&this.focus, cx)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .my_auto()
                            .w_full()
                            .max_w(px(320.))
                            .py_6()
                            .child(
                                div()
                                    .mb_3()
                                    .text_center()
                                    .text_sm()
                                    .font_medium()
                                    .text_color(theme.foreground)
                                    .child(t(cx).open_a_surface),
                            )
                            .child(v_flex().gap_0p5().children(rows)),
                    )
            }
        }
    }
}

/// The surface's icon: upstream's where upstream has it, else the one its
/// tab shows.
fn icon(surface: Surface) -> Lucide {
    match surface {
        Surface::Browser => Lucide::Globe,
        Surface::Terminal => Lucide::SquareTerminal,
        Surface::Tool(ToolTab::Explorer) => Lucide::Files,
        Surface::Tool(ToolTab::Search) => Lucide::Search,
        Surface::Tool(ToolTab::Changes) => Lucide::FileDiff,
        Surface::Tool(ToolTab::SourceControl) => Lucide::GitBranch,
        Surface::Tool(ToolTab::PullRequest) => Lucide::GitPullRequest,
        Surface::Tool(ToolTab::Device) => Lucide::Smartphone,
        Surface::Tool(ToolTab::Docker) => Lucide::Container,
        Surface::Tool(ToolTab::WorkBoard) => Lucide::ListTodo,
        Surface::MacApp => Lucide::AppWindowMac,
    }
}

/// The surface's name: upstream's where upstream has it, else the name of
/// its tab.
fn label(surface: Surface, cx: &App) -> &'static str {
    let t = t(cx);
    match surface {
        Surface::Browser => tern_preview_view::text::t(cx).browser,
        Surface::Terminal => tern_terminal_view::text::t(cx).terminal,
        Surface::Tool(ToolTab::Explorer) => t.surface_files,
        Surface::Tool(ToolTab::Search) => tern_search_view::text::t(cx).search,
        Surface::Tool(ToolTab::Changes) => t.surface_diff,
        Surface::Tool(ToolTab::SourceControl) => git_text(cx).source_control,
        Surface::Tool(ToolTab::PullRequest) => t.surface_pull_request,
        Surface::Tool(ToolTab::Device) => t.surface_emulator,
        Surface::Tool(ToolTab::Docker) => tern_docker_view::text::t(cx).docker,
        Surface::Tool(ToolTab::WorkBoard) => tern_work_board_view::text::t(cx).title,
        Surface::MacApp => tern_devices_view::text::t(cx).mac_app.tab,
    }
}

/// Why a surface cannot open here.
fn why(reason: Unavailable, cx: &App) -> &'static str {
    let t = t(cx);
    match reason {
        Unavailable::NoThread => t.surface_needs_thread,
        Unavailable::NoProject => t.surface_needs_project,
        Unavailable::NotGit => t.surface_needs_git,
        Unavailable::NoPullRequest => t.surface_needs_pull_request,
        Unavailable::NotThisMac => t.surface_needs_this_mac,
    }
}
