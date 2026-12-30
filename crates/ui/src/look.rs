//! tern's look, as `docs/ui.md` records it: the shared controls and the
//! sizes the screens agree on. The colors are the theme's, T3 Code's, in
//! `crates/ui/themes/tern.json`.

use std::f32::consts::PI;
use std::ops::Range;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonRounded, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::plot::shape::{Arc, ArcData};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, IconNamed as _, Sizable, Size,
    StyledExt as _, h_flex, resolve_icon_path, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::live_tooltip::LiveTooltip as _;

/// The top bar's height, upstream's `--workspace-topbar-height`.
pub const TOP_BAR_HEIGHT: f32 = 52.;

/// The Lucide icon catalog bundled with gpui-component.
pub use gpui_kit::assets::IconName as Lucide;

/// The fill of a hovered or open row: `accent`, as T3 Code's ghost
/// buttons and menu rows (`hover:bg-accent`).
pub fn hover_fill(cx: &App) -> Hsla {
    cx.theme().accent
}

/// A row or tab picked from a list, drawn as the thread sidebar's row
/// (upstream's `SidebarThreadRow`), so the sidebars and the right panel pick
/// alike: 6px corners and a 1px border that always keeps its room, so
/// picking never moves the text. The picked one is `sidebar_accent` with
/// `sidebar_accent_foreground` text, ringed with `sidebar_border` at 70% in
/// light (upstream's `light:ring-sidebar-border/70`) and with no ring in
/// dark; the rest fill with `sidebar_accent` at 50% under the pointer.
pub fn picked<E: Styled + InteractiveElement>(element: E, picked: bool, cx: &App) -> E {
    picked_with_hover(element, picked, |style| style, cx)
}

/// [`picked`], with more to change under the pointer than the fill of a
/// row that is not picked, such as its text color.
pub fn picked_with_hover<E: Styled + InteractiveElement>(
    element: E,
    picked: bool,
    hover: impl FnOnce(StyleRefinement) -> StyleRefinement,
    cx: &App,
) -> E {
    let theme = cx.theme();
    let element = element
        .rounded(px(RADIUS_MD))
        .border_1()
        .border_color(transparent_black());
    if !picked {
        let fill = theme.sidebar_accent.opacity(0.5);
        return element.hover(move |style| hover(style.bg(fill)));
    }
    let element = element
        .bg(theme.sidebar_accent)
        .text_color(theme.sidebar_accent_foreground);
    if theme.is_dark() {
        element
    } else {
        element.border_color(theme.sidebar_border.opacity(0.7))
    }
}

/// The surface of code and command output, as T3 Code's chat code blocks
/// (`MarkdownCodeBlock`): `secondary` in light, `input` at 32% in dark,
/// laid on the page so it stays opaque for command output's colors.
pub fn code_surface(cx: &App) -> Hsla {
    let theme = cx.theme();
    if theme.is_dark() {
        theme.background.blend(theme.input.opacity(0.32))
    } else {
        theme.secondary
    }
}

/// The border of [`code_surface`]: `border` at 70% in light, none in dark,
/// as upstream's `border-border/70 dark:border-transparent`.
pub fn code_border(cx: &App) -> Hsla {
    let theme = cx.theme();
    if theme.is_dark() {
        transparent_black()
    } else {
        theme.border.opacity(0.7)
    }
}

/// The fill of the user's message, T3 Code's `--message-surface`.
pub fn message_surface(cx: &App) -> Hsla {
    crate::theme::message_surface(cx)
}

/// Over the foot of what is cut short on `surface`, which it fades out into.
/// The caller says how much of it.
pub fn foot_fade(surface: Hsla) -> Div {
    div()
        .absolute()
        .bottom_0()
        .left_0()
        .right_0()
        .bg(linear_gradient(
            180.,
            linear_color_stop(surface.opacity(0.), 0.),
            linear_color_stop(surface, 1.),
        ))
}

/// The marks find leaves on its matches in the conversation.
pub fn find_match(cx: &App) -> crate::theme::FindMatch {
    crate::theme::find_match(cx)
}

/// Sidebar rows, tabs and option rows, upstream's `rounded-md`
/// (`--radius` less 2px).
pub const RADIUS_MD: f32 = 6.;
/// Code blocks, popovers and cards inside a page, upstream's `rounded-lg`
/// (`--radius`, 0.5rem). Buttons and fields take the theme's `radius`, the
/// same 8px, upstream's `--control-radius`.
pub const RADIUS_LG: f32 = 8.;
/// Cards over the page and the question banner's header, upstream's
/// `rounded-xl` (`--radius` and 4px).
pub const RADIUS_XL: f32 = 12.;
/// The user's message, upstream's `rounded-2xl` (`--radius` and 8px).
pub const RADIUS_2XL: f32 = 16.;
/// The composer card, a little rounder than other cards, as chat apps draw it.
pub const RADIUS_COMPOSER: f32 = 16.;

/// A ghost button showing only `icon`, 24px square, with `tooltip` naming
/// what it does, as upstream's `icon-xs` buttons.
pub fn icon_button(
    id: impl Into<ElementId>,
    icon: impl Into<Icon>,
    tooltip: impl Into<SharedString>,
) -> Button {
    Button::new(id).ghost().small().icon(icon).tooltip(tooltip)
}

/// A sidebar's search field over `state`: borderless, led by a muted search
/// icon and cleared by its × button. The thread sidebar and the Settings
/// sidebar both use it, so the two read and behave alike.
pub fn search_input(state: &Entity<InputState>, cx: &App) -> Input {
    Input::new(state)
        .appearance(false)
        .prefix(
            Icon::new(IconName::Search)
                .small()
                .text_color(cx.theme().muted_foreground)
                .mr_1(),
        )
        .cleanable(true)
}

/// The side of a [`viewer_button`], upstream's `size="icon"`.
pub const VIEWER_BUTTON: f32 = 32.;

/// A control of what shows over the whole window, such as an image: on its own
/// surface, so it can be read over any backdrop. It takes its own presses and
/// shows a tooltip.
pub fn viewer_button(
    id: &'static str,
    icon: Lucide,
    label: &'static str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    let hover = theme.popover.blend(theme.accent);
    let hover_foreground = theme.accent_foreground;
    let size = match icon {
        Lucide::X => px(16.),
        _ => px(20.),
    };
    div()
        .id(id)
        .flex()
        .flex_none()
        .size(px(VIEWER_BUTTON))
        .items_center()
        .justify_center()
        .rounded(px(8.))
        .cursor_pointer()
        .bg(theme.popover)
        .text_color(theme.popover_foreground)
        .border_1()
        .border_color(theme.border)
        .shadow_sm()
        .hover(move |style| style.bg(hover).text_color(hover_foreground))
        .child(Icon::new(icon).size(size))
        .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(on_click)
}

/// A smaller [`icon_button`], 20px square, for actions inside a row or a
/// message, as upstream's `icon-micro` buttons.
pub fn row_icon_button(
    id: impl Into<ElementId>,
    icon: impl Into<Icon>,
    tooltip: impl Into<SharedString>,
) -> Button {
    Button::new(id).ghost().xsmall().icon(icon).tooltip(tooltip)
}

/// The 32px round button that stops a run. Its danger tint deepens on hover.
/// While `stopping` it fades and takes no clicks.
pub fn stop_button(
    id: impl Into<ElementId>,
    tooltip: impl Into<SharedString>,
    stopping: bool,
    cx: &App,
) -> Button {
    // The palette's red is darker in light mode and lighter in dark mode,
    // keeping the small square legible against the danger tint.
    let mark = cx.theme().red.opacity(if stopping { 0.8 } else { 1. });
    let tooltip = tooltip.into();
    Button::new(id)
        .danger()
        .accessibility_label(tooltip.clone())
        .tooltip(tooltip)
        .disabled(stopping)
        .size_8()
        .p_0()
        .rounded(ButtonRounded::Size(px(16.)))
        .child(div().flex_none().size_2().rounded(px(1.5)).bg(mark))
}

/// A small outline button with `icon` and `label`, as tall as a step row's
/// text, for the one action a row of the conversation offers.
pub fn row_button(
    id: impl Into<ElementId>,
    icon: impl Into<Icon>,
    label: impl Into<SharedString>,
) -> Button {
    Button::new(id).outline().xsmall().icon(icon).label(label)
}

/// The row along the top of a right panel tab, under the tab strip: one
/// line, 40px high, with a border under it. What the tab already names,
/// such as a device's or a file's name, stays out of it.
pub fn panel_header(cx: &App) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .flex_none()
        .h(px(PANEL_HEADER_HEIGHT))
        .px_3()
        .gap_1()
        .border_b_1()
        .border_color(cx.theme().border)
}

/// The height of [`panel_header`].
pub const PANEL_HEADER_HEIGHT: f32 = 40.;

/// A row of the thread panel's card, upstream's panel row: 32px, `lead` in
/// its 16px icon column, then its label in 13px medium text at 80%.
/// Whatever follows sits at its end. The usage limits draw their agents'
/// headings with it too.
pub fn thread_panel_row(lead: AnyElement, label: impl IntoElement, cx: &App) -> Div {
    h_flex()
        .min_h(px(THREAD_PANEL_ROW_HEIGHT))
        .px(px(10.))
        .gap(px(10.))
        .rounded(px(RADIUS_LG))
        .text_size(px(13.))
        .font_medium()
        .text_color(cx.theme().foreground.opacity(0.8))
        .child(lead)
        .child(div().flex_1().min_w_0().truncate().child(label))
}

/// The height of [`thread_panel_row`], upstream's `h-8`.
pub const THREAD_PANEL_ROW_HEIGHT: f32 = 32.;

/// A [`thread_panel_row`] with `icon` in its icon column: 16px, in its own
/// color, such as a pull request's state's, or in muted text when it has
/// none. The features draw their sections of the thread panel with it.
pub fn thread_panel_icon_row(icon: Icon, label: impl IntoElement, cx: &App) -> Div {
    // The column carries the muted color: an icon without a color takes the
    // text's around it, while a color set on the icon would replace its own.
    let lead = div()
        .flex_none()
        .text_color(cx.theme().muted_foreground)
        .child(icon.size_4())
        .into_any_element();
    thread_panel_row(lead, label, cx)
}

/// Muted text at a [`thread_panel_row`]'s end.
pub fn thread_panel_end_text(text: SharedString, color: Hsla) -> impl IntoElement {
    div()
        .flex_none()
        .max_w(px(150.))
        .truncate()
        .text_xs()
        .font_weight(FontWeight::NORMAL)
        .text_color(color)
        .child(text)
}

/// What heads a section of the settings page: its title over its help, with
/// `add`, the small button that adds to the section's list, against the right
/// edge beside the help.
///
/// The help's first line keeps the height of that button, so the buttons of
/// all sections stand at one height however many lines each help takes.
pub fn section_heading(
    title: &'static str,
    help: &'static str,
    add: Option<Button>,
    cx: &App,
) -> Div {
    v_flex()
        .w_full()
        .gap_1()
        .child(div().text_sm().font_semibold().child(title))
        .child(
            h_flex()
                .w_full()
                .items_start()
                .gap_3()
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .when(add.is_some(), |help| help.min_h_6())
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(div().flex_1().min_w_0().child(help)),
                )
                .children(add.map(|add| add.flex_none())),
        )
}

/// One setting of the settings page: its label and what it does on the
/// left, its control against the right edge, and a line under it, as
/// Orca's settings rows. The settings page and the sections the features
/// draw for it share it.
pub fn setting_row(
    label: &'static str,
    help: Option<StyledText>,
    control: AnyElement,
    cx: &App,
) -> AnyElement {
    setting_row_titled(label, help.map(IntoElement::into_any_element), control, cx)
}

/// A [`setting_row`] whose label or help is more than text, such as a label
/// with a value beside it.
pub fn setting_row_titled(
    title: impl IntoElement,
    help: Option<AnyElement>,
    control: AnyElement,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .w_full()
        .min_h(px(if help.is_some() {
            SETTING_ROW_HEIGHT
        } else {
            SETTING_SHORT_ROW_HEIGHT
        }))
        .gap_6()
        .py_2()
        .border_b_1()
        .border_color(theme.border)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(div().text_sm().font_medium().child(title))
                .children(help.map(|help| {
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(help)
                })),
        )
        .child(div().flex_none().child(control))
        .into_any_element()
}

/// The least height of a [`setting_row`] with what it does under its label,
/// so rows keep one height whichever control they hold.
pub const SETTING_ROW_HEIGHT: f32 = 64.;

/// The least height of a [`setting_row`] with a label alone, as a shortcut.
pub const SETTING_SHORT_ROW_HEIGHT: f32 = 44.;

/// A loading spinner, drawn as gpui-component's: its loader icon turning
/// once every 0.8s, easing in and out. The window turns it between frames,
/// so a spinner on screen does not render the views around it again on
/// every frame, as an element animation does.
#[derive(IntoElement)]
pub struct Spinner {
    size: Size,
    color: Option<Hsla>,
}

impl Default for Spinner {
    fn default() -> Self {
        Self::new()
    }
}

impl Spinner {
    pub fn new() -> Self {
        Self {
            size: Size::Medium,
            color: None,
        }
    }

    pub fn color(mut self, color: Hsla) -> Self {
        self.color = Some(color);
        self
    }
}

impl Sizable for Spinner {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.size = size.into();
        self
    }
}

impl RenderOnce for Spinner {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        const TURN: Duration = Duration::from_millis(800);
        let color = self.color.unwrap_or(window.text_style().color);
        let icon = svg()
            .flex_shrink_0()
            .text_color(color)
            .path(resolve_icon_path(IconName::Loader.path(), cx))
            .with_timed_transformation(
                TimedTransformation::rotation(TURN, Transformation::default())
                    .with_rotation_easing(Easing::EaseInOut),
            );
        div().child(match self.size {
            Size::Size(size) => icon.size(size),
            Size::XSmall => icon.size_3(),
            Size::Small => icon.size_3p5(),
            Size::Medium => icon.size_4(),
            Size::Large => icon.size_6(),
        })
    }
}

/// The diameter of a [`DownloadArc`], a small [`Spinner`]'s size.
const DOWNLOAD_ARC_SIZE: f32 = 14.;

/// How far a download is: an arc of a small spinner's size that fills with
/// `share` (0 to 1), with `label` as its tooltip and accessible name. It
/// stands in for a spinner where tern knows a download's size and no text
/// beside it gives the percentage.
/// Upstream's `DesktopUpdateDownloadingIcon` draws a full circle around an
/// icon; the arc is empty and open at the top, as the maintainer asked, so
/// where it starts and ends shows.
#[derive(IntoElement)]
pub struct DownloadArc {
    id: ElementId,
    side: f32,
    share: f32,
    label: SharedString,
}

impl DownloadArc {
    pub fn new(id: impl Into<ElementId>, share: f32, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            side: DOWNLOAD_ARC_SIZE,
            share: share.clamp(0., 1.),
            label: label.into(),
        }
    }

    /// Puts the arc in the center of a square `side` wide, such as the one
    /// of the button it stands in for.
    pub fn side(mut self, side: f32) -> Self {
        self.side = side;
        self
    }
}

impl RenderOnce for DownloadArc {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        const LINE: f32 = 2.;
        /// An eighth of a turn stays open, centered at the top. The arc runs
        /// clockwise from its right end, and an angle of 0 points up.
        const OPEN: f32 = 0.25 * PI;
        const START: f32 = OPEN / 2.;
        const SWEEP: f32 = 2. * PI - OPEN;
        let Self {
            id,
            side,
            share,
            label,
        } = self;
        let color = cx.theme().foreground;
        let arc = canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let arc = Arc::new()
                    .inner_radius(DOWNLOAD_ARC_SIZE / 2. - LINE)
                    .outer_radius(DOWNLOAD_ARC_SIZE / 2.);
                for (index, share, color) in [(0, 1., color.opacity(0.22)), (1, share, color)] {
                    if share > 0. {
                        let data = ArcData::new(&(), index, share, START, START + share * SWEEP);
                        arc.paint(&data, color, &bounds, window);
                    }
                }
            },
        )
        .size_full();
        gpui_kit::base::Progress::new(id)
            .value(share * 100.)
            .accessibility_label(label.clone())
            .child(
                div()
                    .id("arc")
                    .flex_none()
                    .size(px(side))
                    .live_tooltip(label)
                    .child(arc),
            )
    }
}

/// The outline a piece of content leaves while its first read is under way.
#[derive(Clone, Copy)]
pub enum SkeletonShape {
    Line,
    Pill,
    Card,
}

/// A static placeholder sized by the caller to match the content it replaces.
pub fn skeleton(shape: SkeletonShape, cx: &App) -> Div {
    let mark = div().bg(cx.theme().muted_foreground.opacity(0.15));
    match shape {
        SkeletonShape::Line => mark.rounded(px(4.)),
        SkeletonShape::Pill => mark.rounded_full(),
        SkeletonShape::Card => mark.rounded(px(RADIUS_LG)),
    }
}

/// A centered spinner and status line for an operation in progress.
pub fn loading_state(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .gap_2()
        .px_6()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(Spinner::new().small())
        .child(text.into())
}

/// What a screen shows when it has nothing yet: an icon, a line saying so,
/// and an optional hint under it, centered.
pub fn empty_state(
    icon: impl Into<Icon>,
    title: impl Into<SharedString>,
    hint: Option<SharedString>,
    cx: &App,
) -> Div {
    let theme = cx.theme();
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_2()
        .px_6()
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .size_10()
                .rounded(theme.radius_lg)
                .bg(theme.muted)
                .text_color(theme.muted_foreground)
                .child(icon.into().size_5()),
        )
        .child(
            div()
                .text_sm()
                .font_medium()
                .text_color(theme.foreground)
                .child(title.into()),
        )
        .when_some(hint, |this, hint| {
            this.child(
                div()
                    // Grows with the text, so that a line holds about as much
                    // at every text size.
                    .max_w(rems(20.))
                    .text_xs()
                    .text_center()
                    .text_color(theme.muted_foreground)
                    .child(hint),
            )
        })
}

/// `text` as help text draws it: each part in backticks as code, as help
/// names a command, monospaced on the muted fill without the backticks; and
/// each name in ‘ ’ as an on-screen option or button, in `foreground` at
/// medium weight without the quotes.
pub fn with_code(text: &str, cx: &App) -> StyledText {
    with_code_after("", text, cx)
}

/// [`with_code`] after `lead`, which is drawn as written: a name such as a
/// project's title, whose backticks and quotes are its own, before a
/// message that marks its parts, such as a server's reason naming a
/// command.
pub fn with_code_after(lead: &str, text: &str, cx: &App) -> StyledText {
    let theme = cx.theme();
    let (plain, marks) = help_marks_after(lead, text);
    let code = HighlightStyle {
        color: Some(theme.foreground),
        background_color: Some(theme.muted),
        ..HighlightStyle::default()
    };
    let option = HighlightStyle {
        color: Some(theme.foreground),
        font_weight: Some(FontWeight::MEDIUM),
        ..HighlightStyle::default()
    };
    let fonts: Vec<_> = marks
        .iter()
        .filter(|(_, mark)| *mark == Mark::Code)
        .map(|(range, _)| (range.clone(), theme.mono_font_family.clone()))
        .collect();
    StyledText::new(plain)
        .with_highlights(marks.into_iter().map(|(range, mark)| {
            let style = match mark {
                Mark::Code => code,
                Mark::Option => option,
            };
            (range, style)
        }))
        .with_font_family_overrides(fonts)
}

/// How [`with_code`] marks a part of help text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mark {
    /// A command, written in backticks.
    Code,
    /// An on-screen option or button, written in ‘ ’.
    Option,
}

/// `lead` as written, then [`help_marks`] of `text`, with each marked part
/// where it lies after `lead`.
fn help_marks_after(lead: &str, text: &str) -> (String, Vec<(Range<usize>, Mark)>) {
    let (rest, marks) = help_marks(text);
    let shift = lead.len();
    let marks = marks
        .into_iter()
        .map(|(range, mark)| (range.start + shift..range.end + shift, mark))
        .collect();
    (format!("{lead}{rest}"), marks)
}

/// `text` without the backticks and quotes that mark its parts, and where
/// each marked part lies in what is left. Quotes inside backticks stay as
/// written, as do a ‘ with no closing ’, a lone ’, and an empty ‘’.
fn help_marks(text: &str) -> (String, Vec<(Range<usize>, Mark)>) {
    let mut plain = String::with_capacity(text.len());
    let mut marks = Vec::new();
    for (index, part) in text.split('`').enumerate() {
        if index.is_multiple_of(2) {
            push_quoted(part, &mut plain, &mut marks);
        } else {
            let start = plain.len();
            plain.push_str(part);
            if !part.is_empty() {
                marks.push((start..plain.len(), Mark::Code));
            }
        }
    }
    (plain, marks)
}

/// Pushes `part`, text outside backticks, to `plain`, each name in ‘ ’
/// without its quotes and marked as an option.
fn push_quoted(part: &str, plain: &mut String, marks: &mut Vec<(Range<usize>, Mark)>) {
    let mut rest = part;
    while let Some(open) = rest.find('‘') {
        plain.push_str(&rest[..open]);
        let after = &rest[open + '‘'.len_utf8()..];
        match closing_quote(after) {
            Some(close) if close > 0 => {
                let start = plain.len();
                plain.push_str(&after[..close]);
                marks.push((start..plain.len(), Mark::Option));
                rest = &after[close + '’'.len_utf8()..];
            }
            _ => {
                plain.push('‘');
                rest = after;
            }
        }
    }
    plain.push_str(rest);
}

/// Where the ’ that closes a name opened just before `text` lies: the first
/// one not followed by a letter or digit, which would make it an apostrophe
/// (Claude’s). None when there is none, or when another ‘ opens first.
fn closing_quote(text: &str) -> Option<usize> {
    for (at, c) in text.char_indices() {
        match c {
            '‘' => return None,
            '’' if !text[at + c.len_utf8()..]
                .starts_with(|next: char| next.is_ascii_alphanumeric()) =>
            {
                return Some(at);
            }
            _ => {}
        }
    }
    None
}

/// The height of [`tab_strip`].
pub const TAB_STRIP_HEIGHT: f32 = 40.;

/// A row of [`pill_tab`]s, as upstream's `RightPanelTabs`: the tabs 4px
/// apart, scrolling sideways when they do not fit, then `suffix` against the
/// right edge, with a border under it.
pub fn tab_strip(
    id: impl Into<ElementId>,
    tabs: Vec<AnyElement>,
    suffix: Option<AnyElement>,
    cx: &App,
) -> Div {
    h_flex()
        .flex_none()
        .h(px(TAB_STRIP_HEIGHT))
        .pl_2()
        .pr_1()
        .gap_1()
        .border_b_1()
        .border_color(cx.theme().border)
        .child(
            h_flex()
                .id(id)
                .flex_1()
                .min_w_0()
                .h_full()
                .gap_1()
                .overflow_x_scroll()
                .children(tabs),
        )
        .children(suffix)
}

/// A tab of a [`tab_strip`], as upstream's: a 24px pill, `icon` and `label`
/// in `text_xs`, drawn as a picked row ([`picked`]) while it shows and muted
/// otherwise. While the pointer is on it, a close button takes the icon's
/// place.
pub fn pill_tab(
    id: impl Into<ElementId>,
    icon: impl Into<Icon>,
    label: SharedString,
    active: bool,
    close: Button,
    cx: &App,
) -> Stateful<Div> {
    pill_tab_marked(id, icon, label, active, false, close, cx)
}

/// [`pill_tab`] with a dot on its icon while `pending`, as upstream marks a
/// file tab whose edits are not saved yet.
pub fn pill_tab_marked(
    id: impl Into<ElementId>,
    icon: impl Into<Icon>,
    label: SharedString,
    active: bool,
    pending: bool,
    close: Button,
    cx: &App,
) -> Stateful<Div> {
    let icon = icon.into().size_3().into_any_element();
    pill_tab_with(id, icon, label, active, pending, close, cx)
}

/// [`pill_tab_marked`] with `icon` drawn as it is, for a mark that is not
/// an icon of the set, such as a provider's logo. It should be 12px, as
/// the set's icons are in a tab.
pub fn pill_tab_with(
    id: impl Into<ElementId>,
    icon: AnyElement,
    label: SharedString,
    active: bool,
    pending: bool,
    close: Button,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    let dot = if active {
        theme.foreground
    } else {
        theme.muted_foreground
    };
    let id = id.into();
    let group = SharedString::from(format!("pill-tab-{id:?}"));
    h_flex()
        .id(id)
        .group(group.clone())
        .flex_none()
        .h_6()
        .max_w(px(144.))
        // 6px and 8px in, the border's 1px included.
        .pl(px(5.))
        .pr(px(7.))
        .gap(px(2.))
        .text_xs()
        .cursor_pointer()
        .when(!active, |this| this.text_color(theme.muted_foreground))
        .map(|this| {
            let hover = theme.foreground;
            picked_with_hover(this, active, move |style| style.text_color(hover), cx)
        })
        .child(
            div()
                .relative()
                .flex_none()
                .size_4()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .relative()
                        .group_hover(group.clone(), |style| style.invisible())
                        .child(icon)
                        .when(pending, |this| {
                            this.child(
                                div()
                                    .absolute()
                                    .right(px(-2.))
                                    .bottom(px(-2.))
                                    .size(px(6.))
                                    .rounded_full()
                                    .bg(dot),
                            )
                        }),
                )
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .invisible()
                        .group_hover(group, |style| style.visible())
                        .child(close.xsmall().size(px(16.))),
                ),
        )
        .child(div().min_w_0().truncate().child(label))
}

/// A segmented control for `options`, as Orca's settings draw a choice of
/// a few: the chosen one filled, the rest muted, calling `choose` with the
/// one the user picks.
pub fn choices<T: Copy + PartialEq + 'static, const N: usize>(
    id: &'static str,
    options: [(T, &'static str); N],
    current: T,
    choose: fn(T, &mut App),
    cx: &App,
) -> AnyElement {
    choices_enabled(id, options, current, choose, true, cx)
}

/// [`choices`] that can be turned off, dimmed and taking no clicks, as a
/// switch is when a setting it depends on is off.
pub fn choices_enabled<T: Copy + PartialEq + 'static, const N: usize>(
    id: &'static str,
    options: [(T, &'static str); N],
    current: T,
    choose: fn(T, &mut App),
    enabled: bool,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .p_0p5()
        .gap_0p5()
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.border)
        .bg(theme.background.opacity(0.5))
        .when(!enabled, |this| this.opacity(0.5))
        .children(
            options
                .into_iter()
                .enumerate()
                .map(|(index, (value, label))| {
                    let chosen = value == current;
                    div()
                        .id((id, index))
                        .px_2p5()
                        .py_0p5()
                        .rounded_sm()
                        .text_xs()
                        .when(enabled, |this| this.cursor_pointer())
                        .map(|this| {
                            if chosen {
                                this.bg(theme.accent)
                                    .font_medium()
                                    .text_color(theme.accent_foreground)
                            } else if enabled {
                                this.text_color(theme.muted_foreground)
                                    .hover(|this| this.text_color(theme.foreground))
                            } else {
                                this.text_color(theme.muted_foreground)
                            }
                        })
                        .when(enabled, |this| {
                            this.on_click(move |_, _, cx| {
                                if !chosen {
                                    choose(value, cx);
                                }
                            })
                        })
                        .child(label)
                }),
        )
        .into_any_element()
}

/// A dropdown of `options`, showing `current`, that calls `choose` with the
/// one the user picks, as the settings draw a choice of many.
pub fn picker<T: Copy + PartialEq + 'static>(
    id: impl Into<ElementId>,
    options: Vec<(T, SharedString)>,
    current: T,
    choose: impl Fn(T, &mut App) + Clone + 'static,
) -> AnyElement {
    let label = options
        .iter()
        .find(|(value, _)| *value == current)
        .map(|(_, label)| label.clone())
        .unwrap_or_default();
    Button::new(id)
        .outline()
        .small()
        .label(label)
        .dropdown_caret(true)
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
            options.iter().fold(menu, |menu, (value, label)| {
                let (value, choose) = (*value, choose.clone());
                menu.item(
                    PopupMenuItem::new(label.clone())
                        .checked(value == current)
                        .on_click(move |_, _, cx| choose(value, cx)),
                )
            })
        })
        .into_any_element()
}

/// A setting that points tern at a tool: its path as typed, how to choose
/// it or go back to finding it, and what checking it found.
pub struct PathSetting<'a> {
    pub id: &'static str,
    pub label: &'static str,
    pub help: &'static str,
    pub input: &'a Entity<InputState>,
    /// Whether the user chose a path, which they can reset.
    pub chosen: bool,
    /// The words on the button that chooses a path, and what it does.
    pub choose: (&'static str, fn(&mut App)),
    /// The words on the button that goes back to finding the tool, and what
    /// it does.
    pub reset: (&'static str, fn(&mut App)),
    pub status: (SharedString, Hsla),
}

/// A tool's path setting: the label and help over a field, a picker and a
/// reset, with what checking it found under them.
pub fn path_setting(setting: PathSetting, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let PathSetting {
        id,
        label,
        help,
        input,
        chosen,
        choose: (choose_label, choose),
        reset: (reset_label, reset),
        status: (status, color),
    } = setting;
    v_flex()
        .w_full()
        .gap_2()
        .py_3()
        .border_b_1()
        .border_color(theme.border)
        .child(
            v_flex()
                .gap_0p5()
                .child(div().text_sm().font_medium().child(label))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(with_code(help, cx)),
                ),
        )
        .child(
            h_flex()
                .gap_2()
                .child(div().flex_1().min_w_0().child(Input::new(input).small()))
                .child(
                    Button::new(SharedString::from(format!("choose-{id}")))
                        .outline()
                        .small()
                        .label(choose_label)
                        .on_click(move |_, _, cx| choose(cx)),
                )
                .child(
                    Button::new(SharedString::from(format!("reset-{id}")))
                        .ghost()
                        .small()
                        .label(reset_label)
                        .disabled(!chosen)
                        .on_click(move |_, _, cx| reset(cx)),
                ),
        )
        .child(div().text_xs().text_color(color).child(status))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::Arc;
    use std::time::Duration;

    use gpui_kit::component::{ActiveTheme as _, Icon};
    use gpui_kit::{
        AppContext as _, Context, DevicePixels, HeadlessAppContext, HeadlessAtlas, Hsla,
        IntoElement, NoopTextSystem, ParentElement as _, PlatformAtlas, PlatformHeadlessRenderer,
        Render, Result, Scene, Size, Styled as _, TestAppContext, Window, div, point, px, size,
    };
    use image::RgbaImage;

    use super::{
        DownloadArc, Lucide, Mark, help_marks, help_marks_after, stop_button, thread_panel_icon_row,
    };

    #[gpui_kit::test]
    fn an_open_tooltip_follows_the_download(cx: &mut TestAppContext) {
        struct Download(Option<u32>);

        impl Render for Download {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().flex().items_start().children(self.0.map(|percent| {
                    DownloadArc::new("download", percent as f32 / 100., format!("{percent}%"))
                }))
            }
        }

        cx.update(gpui_kit::component::init);
        let (download, cx) = cx.add_window_view(|_, _| Download(Some(10)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_mouse_move(point(px(7.), px(7.)), None, Default::default());
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("10%").is_some());

        // The pointer stays where it is from here on.
        download.update(cx, |download, cx| {
            download.0 = Some(60);
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("10%").is_none());
        assert!(cx.debug_bounds("60%").is_some());

        download.update(cx, |download, cx| {
            download.0 = None;
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("60%").is_none());
    }

    #[gpui_kit::test]
    fn stop_button_takes_no_second_click_while_stopping(cx: &mut TestAppContext) {
        #[derive(Default)]
        struct Composer {
            stops: usize,
        }

        impl Render for Composer {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div().flex().items_start().child(
                    stop_button("stop", "Stop", self.stops > 0, cx).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.stops += 1;
                            cx.notify();
                        },
                    )),
                )
            }
        }

        cx.update(gpui_kit::component::init);
        let (composer, cx) = cx.add_window_view(|_, _| Composer::default());
        let button_center = point(px(16.), px(16.));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_click(button_center, Default::default());
        assert_eq!(composer.read_with(cx, |composer, _| composer.stops), 1);

        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_click(button_center, Default::default());
        assert_eq!(composer.read_with(cx, |composer, _| composer.stops), 1);
    }

    /// Stands in for the GPU, and keeps the color of each icon a frame paints.
    struct IconColors(Rc<RefCell<Vec<Hsla>>>);

    impl PlatformHeadlessRenderer for IconColors {
        fn render_scene_to_image(
            &mut self,
            scene: &Scene,
            size: Size<DevicePixels>,
        ) -> Result<RgbaImage> {
            self.render_scene(scene, size)?;
            Ok(RgbaImage::default())
        }

        fn render_scene(&mut self, scene: &Scene, _: Size<DevicePixels>) -> Result<()> {
            *self.0.borrow_mut() = scene
                .monochrome_sprites
                .iter()
                .map(|sprite| sprite.color)
                .collect();
            Ok(())
        }

        fn sprite_atlas(&self) -> Arc<dyn PlatformAtlas> {
            Arc::new(HeadlessAtlas::default())
        }
    }

    #[test]
    fn a_thread_panel_icon_is_muted_unless_it_has_a_color() {
        struct Rows;

        impl Render for Rows {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let warning = Icon::new(Lucide::CircleAlert).text_color(cx.theme().warning);
                // Labels without text, so that only the icons paint sprites.
                div()
                    .child(thread_panel_icon_row(Lucide::GitBranch.into(), div(), cx))
                    .child(thread_panel_icon_row(warning, div(), cx))
            }
        }

        let painted = Rc::new(RefCell::default());
        let colors = painted.clone();
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(NoopTextSystem::new()),
            Arc::new(crate::assets::AppAssets),
            move || Ok(Some(Box::new(IconColors(colors.clone())))),
        );
        let (muted, warning) = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install(cx);
            (cx.theme().muted_foreground, cx.theme().warning)
        });
        let window = cx
            .open_window(size(px(300.), px(100.)), |_, cx| cx.new(|_| Rows))
            .unwrap();
        cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
        cx.capture_screenshot(window.into()).unwrap();

        assert_eq!(*painted.borrow(), [muted, warning]);
    }

    /// The marked parts of `text` as (part, mark), with what is left.
    fn parts(text: &str) -> (String, Vec<(String, Mark)>) {
        let (plain, marks) = help_marks(text);
        let parts = marks
            .into_iter()
            .map(|(range, mark)| (plain[range].to_owned(), mark))
            .collect();
        (plain, parts)
    }

    #[test]
    fn a_lead_stays_as_written_before_a_message_that_marks_code() {
        let (plain, marks) = help_marks_after(
            "tern, `demo`: ",
            "GitHub CLI is not signed in. Run `gh auth login`, then check again.",
        );
        assert_eq!(
            plain,
            "tern, `demo`: GitHub CLI is not signed in. Run gh auth login, then check again."
        );
        let [(code, Mark::Code)] = marks.as_slice() else {
            panic!("one code part, got {marks:?}");
        };
        assert_eq!(&plain[code.clone()], "gh auth login");
        assert_eq!(
            &plain[..code.start],
            "tern, `demo`: GitHub CLI is not signed in. Run "
        );
        assert_eq!(&plain[code.end..], ", then check again.");
    }

    #[test]
    fn backticks_mark_code() {
        assert_eq!(
            parts("Run `t3 pair` and paste ``the link."),
            (
                "Run t3 pair and paste the link.".to_owned(),
                vec![("t3 pair".to_owned(), Mark::Code)],
            ),
        );
    }

    #[test]
    fn curly_quotes_mark_an_option() {
        assert_eq!(
            parts("‘Switch Now’ uses the account."),
            (
                "Switch Now uses the account.".to_owned(),
                vec![("Switch Now".to_owned(), Mark::Option)],
            ),
        );
    }

    #[test]
    fn code_and_options_share_a_sentence() {
        assert_eq!(
            parts("‘지금 전환’은 `claude`를 바꾸고 ‘나중에’는 그대로 둬요."),
            (
                "지금 전환은 claude를 바꾸고 나중에는 그대로 둬요.".to_owned(),
                vec![
                    ("지금 전환".to_owned(), Mark::Option),
                    ("claude".to_owned(), Mark::Code),
                    ("나중에".to_owned(), Mark::Option),
                ],
            ),
        );
        assert_eq!(
            parts("Under ‘Local server’, `t3 serve` runs."),
            (
                "Under Local server, t3 serve runs.".to_owned(),
                vec![
                    ("Local server".to_owned(), Mark::Option),
                    ("t3 serve".to_owned(), Mark::Code),
                ],
            ),
        );
    }

    #[test]
    fn unpaired_quotes_stay() {
        assert_eq!(parts("a ‘b c").0, "a ‘b c");
        assert_eq!(
            parts("a ‘b ‘c’ d"),
            ("a ‘b c d".to_owned(), vec![("c".to_owned(), Mark::Option)])
        );
        assert_eq!(parts("a b’ c"), ("a b’ c".to_owned(), vec![]));
        assert_eq!(
            parts("an empty ‘’ pair"),
            ("an empty ‘’ pair".to_owned(), vec![])
        );
    }

    #[test]
    fn apostrophes_do_not_close_a_name() {
        assert_eq!(
            parts("Claude’s limit"),
            ("Claude’s limit".to_owned(), vec![])
        );
        assert_eq!(
            parts("‘Claude’s limit’ is near"),
            (
                "Claude’s limit is near".to_owned(),
                vec![("Claude’s limit".to_owned(), Mark::Option)],
            ),
        );
    }

    #[test]
    fn quotes_inside_backticks_stay() {
        assert_eq!(
            parts("Run `echo ‘hi’`."),
            (
                "Run echo ‘hi’.".to_owned(),
                vec![("echo ‘hi’".to_owned(), Mark::Code)]
            ),
        );
    }

    #[test]
    fn empty_text_has_no_marks() {
        assert_eq!(parts(""), (String::new(), vec![]));
    }
}
