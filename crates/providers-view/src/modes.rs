//! The controls of a thread's modes: the top bar's plan toggle, and the
//! permission mode's menu, which opens from the composer's shield and from
//! the model picker's bar. The caller says which mode the thread is in and
//! changes it.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_l10n::Locale;
use tern_providers_interface::modes::{self, RuntimeMode};
use tern_ui::look::{self, Lucide};

use crate::text::t;

/// How much the agent may do alone in a thread or a new one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Runtime {
    /// The id of the mode it is in.
    pub current: String,
    /// The modes its provider supports.
    pub offered: Vec<RuntimeMode>,
}

/// What the composer's control needs when a shortcut opens its menu too.
pub struct Shortcut {
    /// Focused by the shortcut, then opened as a key press would.
    pub focus: FocusHandle,
    /// Hears that the menu opened or closed.
    pub open_changed: OpenChanged,
}

type OpenChanged = Box<dyn Fn(&bool, &mut Window, &mut App)>;

/// The plan toggle, as an icon that stays filled while the plan mode is on.
/// `pick` gets the interaction mode a click changes to.
pub fn plan_toggle(
    plan: bool,
    pick: impl Fn(&'static str, &mut App) + 'static,
    cx: &App,
) -> Button {
    look::icon_button("plan-toggle", Lucide::ListTodo, t(cx).plan_tooltip)
        .selected(plan)
        .on_click(move |_, _, cx| {
            let next = if plan {
                modes::DEFAULT_INTERACTION_MODE
            } else {
                modes::PLAN_INTERACTION_MODE
            };
            pick(next, cx)
        })
}

/// The permission mode control in the composer: a shield that says how
/// much the agent may do alone, opening the menu of the modes. It is off
/// while `runtime` is not known.
pub fn composer_control(
    runtime: Option<Runtime>,
    shortcut: Option<Shortcut>,
    pick: impl Fn(&'static str, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let locale = tern_ui::text::locale(cx);
    let current = runtime.as_ref().map(|runtime| runtime.current.as_str());
    let label = modes::runtime_mode_label(current.unwrap_or_default(), locale).to_owned();
    let control =
        look::icon_button("mode-picker", mark(current), label).disabled(runtime.is_none());
    let menu = menu(runtime, locale, pick);
    match shortcut {
        Some(shortcut) => control
            .track_focus(&shortcut.focus)
            .dropdown_menu_with_anchor(Anchor::BottomLeft, menu)
            .on_open_change(shortcut.open_changed)
            .into_any_element(),
        None => control
            .dropdown_menu_with_anchor(Anchor::BottomLeft, menu)
            .into_any_element(),
    }
}

/// The permission mode in the model picker's bar: its mark, its name and
/// a chevron, opening the same menu as the composer's shield.
pub fn picker_control(
    runtime: Runtime,
    pick: impl Fn(&'static str, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let locale = tern_ui::text::locale(cx);
    let label = modes::runtime_mode_label(&runtime.current, locale).to_owned();
    let muted = cx.theme().muted_foreground;
    Button::new("picker-mode")
        .ghost()
        .small()
        .tooltip((t(cx).permissions_mode)(&label))
        .child(
            h_flex()
                .gap_1p5()
                .text_xs()
                .text_color(muted)
                .child(Icon::new(mark(Some(&runtime.current))).size_3p5())
                .child(label)
                .child(Icon::new(Lucide::ChevronUp).size_3()),
        )
        .dropdown_menu_with_anchor(Anchor::BottomRight, menu(Some(runtime), locale, pick))
        .into_any_element()
}

/// The permission mode menu: each mode the provider supports, the current
/// one checked.
fn menu(
    runtime: Option<Runtime>,
    locale: Locale,
    pick: impl Fn(&'static str, &mut App) + 'static,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
    let pick = Rc::new(pick);
    move |menu, _, _| {
        let Some(runtime) = &runtime else {
            return menu;
        };
        runtime.offered.iter().fold(menu, |menu, mode| {
            let (pick, id) = (pick.clone(), mode.id);
            menu.item(
                PopupMenuItem::new(mode.label(locale))
                    .checked(mode.id == runtime.current)
                    .on_click(move |_, _, cx| pick(id, cx)),
            )
        })
    }
}

/// The mark of runtime mode `id`.
fn mark(id: Option<&str>) -> Lucide {
    match id {
        Some("approval-required") => Lucide::ShieldCheck,
        Some("full-access") => Lucide::ShieldAlert,
        _ => Lucide::Shield,
    }
}
