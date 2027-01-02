//! The application menus on desktops where GPUI stores them without
//! drawing them. Show one level at a time so a submenu fits a narrow window.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::OwnedMenuItem as Item;
use gpui_kit::base::Popup;
use gpui_kit::base::actions::{SelectDown, SelectLeft, SelectRight, SelectUp};

use super::thread_commands::is_for_thread;
use super::*;
use crate::ToggleAppMenu;

enum Pick {
    Click(usize),
    Enter,
    Right,
}

pub(crate) struct Open {
    focus: FocusHandle,
    previous: FocusHandle,
    _blur: Subscription,
    trigger: Rc<Cell<Bounds<Pixels>>>,
    path: Vec<usize>,
    selected: Option<usize>,
    scroll: ScrollHandle,
}

/// Read back the menus installed by `set_menus`, including changes to
/// language, checks and availability made while the menu was open. The
/// commands for the thread on screen are off while that is `covered`.
pub(super) fn page(path: &[usize], covered: bool, cx: &App) -> Option<OwnedMenu> {
    let mut menu = OwnedMenu {
        name: t(cx).app_menu.into(),
        items: cx.get_menus()?.into_iter().map(Item::Submenu).collect(),
        disabled: false,
    };
    for &index in path {
        let Item::Submenu(child) = menu.items.into_iter().nth(index)? else {
            return None;
        };
        if child.disabled {
            return None;
        }
        menu = child;
    }
    for item in &mut menu.items {
        if let Item::Action {
            action, disabled, ..
        } = item
        {
            *disabled |= covered && is_for_thread(action.as_ref());
        }
    }
    Some(menu)
}

fn enabled(item: &Item) -> bool {
    match item {
        Item::Action { disabled, .. } => !disabled,
        Item::Submenu(menu) => !menu.disabled,
        Item::Separator | Item::SystemMenu(_) => false,
    }
}

impl Open {
    fn step(&mut self, down: bool, covered: bool, cx: &App) {
        let Some(menu) = page(&self.path, covered, cx) else {
            return;
        };
        let mut choices = menu
            .items
            .iter()
            .enumerate()
            .filter_map(|(index, item)| enabled(item).then_some(index));
        self.selected = if down {
            let first = choices.clone().next();
            choices
                .find(|&index| self.selected.is_none_or(|old| index > old))
                .or(first)
        } else {
            let last = choices.clone().next_back();
            choices
                .rfind(|&index| self.selected.is_none_or(|old| index < old))
                .or(last)
        };
        if let Some(index) = self.selected {
            self.scroll.scroll_to_item(index);
        }
    }

    fn shortcut(&self, action: &dyn Action, window: &Window) -> Option<String> {
        let binding = window.highest_precedence_binding_for_action_in(action, &self.previous)?;
        let key = binding.keystrokes().first()?;
        Some(tern_ui::shortcut::named_label(*key.modifiers(), key.key()))
    }
}

impl Workspace {
    pub(super) fn toggle_app_menu(
        &mut self,
        _: &ToggleAppMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.stage.chrome.app_menu.is_some() {
            self.close_app_menu(window, cx);
            return;
        }
        if self.state.open_picker().is_some()
            || self.state.is_open(Layer::Usage)
            || window.has_active_dialog(cx)
            || window.has_active_sheet(cx)
            || window.has_active_prompt()
        {
            return;
        }
        let focus = cx.focus_handle();
        let previous = window
            .focused(cx)
            .unwrap_or_else(|| self.stage.chrome.focus_handle.clone());
        let blur = cx.on_blur(&focus, window, |this, _, cx| {
            this.stage.chrome.app_menu = None;
            cx.notify();
        });
        focus.focus(window, cx);
        let mut open = Open {
            focus,
            previous,
            _blur: blur,
            trigger: Rc::default(),
            path: Vec::new(),
            selected: None,
            scroll: ScrollHandle::new(),
        };
        open.step(true, self.covers_thread(), cx);
        self.stage.chrome.app_menu = Some(open);
        cx.notify();
    }

    pub(super) fn close_app_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(open) = self.stage.chrome.app_menu.take() {
            if open.previous.is_rendered(window) {
                open.previous.focus(window, cx);
            } else {
                self.stage.chrome.focus_handle.focus(window, cx);
            }
            cx.notify();
        }
    }

    fn step_app_menu(&mut self, down: bool, cx: &mut Context<Self>) {
        let covered = self.covers_thread();
        if let Some(open) = &mut self.stage.chrome.app_menu {
            open.step(down, covered, cx);
            cx.notify();
        }
    }

    fn parent_menu(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.stage.chrome.app_menu
            && let Some(index) = open.path.pop()
        {
            open.selected = Some(index);
            open.scroll = ScrollHandle::new();
            open.scroll.scroll_to_item(index);
            cx.notify();
        }
    }

    fn choose_menu_item(&mut self, pick: Pick, window: &mut Window, cx: &mut Context<Self>) {
        let covered = self.covers_thread();
        let Some(open) = &mut self.stage.chrome.app_menu else {
            return;
        };
        let index = match pick {
            Pick::Click(index) => index,
            Pick::Enter | Pick::Right => {
                let Some(index) = open.selected else { return };
                index
            }
        };
        let Some(item) =
            page(&open.path, covered, cx).and_then(|menu| menu.items.into_iter().nth(index))
        else {
            return;
        };
        if !enabled(&item) {
            return;
        }
        match item {
            Item::Submenu(_) => {
                open.path.push(index);
                open.scroll = ScrollHandle::new();
                open.selected = None;
                open.step(true, covered, cx);
                cx.notify();
            }
            Item::Action { action, .. } if !matches!(pick, Pick::Right) => {
                // GPUI dispatches from the focused element. Restore it before
                // dispatch so Find, for example, searches the original surface.
                self.close_app_menu(window, cx);
                window.dispatch_action(action, cx);
            }
            _ => {}
        }
    }

    pub(super) fn render_app_menu(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let label = t(cx).app_menu;
        let button = look::icon_button("application-menu", Lucide::Menu, label)
            .debug_selector(|| "application-menu".into())
            .accessibility_label(label)
            .aria_expanded(self.stage.chrome.app_menu.is_some())
            .selected(self.stage.chrome.app_menu.is_some())
            .tooltip_with_action(label, &ToggleAppMenu, None)
            .on_click(
                cx.listener(|this, _, window, cx| this.toggle_app_menu(&ToggleAppMenu, window, cx)),
            );
        // Keep the Windows caption behind the button, as for the sidebar toggle.
        let popup = Popup::new(
            "app-menu",
            h_flex()
                .when(cfg!(windows), |el| el.occlude())
                .child(button),
        )
        .offset(px(6.));
        let Some(open) = &self.stage.chrome.app_menu else {
            return popup.into_any_element();
        };
        let Some(menu) = page(&open.path, self.covers_thread(), cx) else {
            return popup.into_any_element();
        };
        let trigger = open.trigger.clone();
        let theme = cx.theme();
        let back = (!open.path.is_empty()).then(|| {
            h_flex()
                .id("menu-back")
                .role(Role::MenuItem)
                .aria_label(sidebar_text(cx).back)
                .cursor_pointer()
                .gap_2()
                .px_2()
                .h_8()
                .flex_none()
                .rounded_sm()
                .hover(|el| el.bg(theme.accent))
                .child(Icon::new(Lucide::ChevronLeft).size_4())
                .child(menu.name.clone())
                .font_semibold()
                .on_click(cx.listener(|this, _, _, cx| this.parent_menu(cx)))
        });
        let rows = menu
            .items
            .into_iter()
            .enumerate()
            .map(|(index, item)| open.row(index, item, window, cx))
            .collect::<Vec<_>>();
        let content = v_flex()
            .id("app-menu-content")
            .debug_selector(|| "app-menu-content".into())
            .role(Role::Menu)
            .aria_label(menu.name)
            .key_context("PopupMenu")
            .track_focus(&open.focus)
            .w(px(if back.is_some() { 340. } else { 208. })
                .min(window.viewport_size().width - px(16.)))
            .p_1()
            .text_sm()
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .border_1()
            .border_color(theme.border)
            .rounded(px(look::RADIUS_LG))
            .shadow_lg()
            .on_action(cx.listener(|this, _: &SelectDown, _, cx| this.step_app_menu(true, cx)))
            .on_action(cx.listener(|this, _: &SelectUp, _, cx| this.step_app_menu(false, cx)))
            .on_action(cx.listener(|this, _: &SelectLeft, _, cx| this.parent_menu(cx)))
            .on_action(cx.listener(|this, _: &SelectRight, window, cx| {
                this.choose_menu_item(Pick::Right, window, cx)
            }))
            .on_action(cx.listener(|this, _: &Confirm, window, cx| {
                this.choose_menu_item(Pick::Enter, window, cx)
            }))
            .on_action(cx.listener(|this, _: &Cancel, window, cx| this.close_app_menu(window, cx)))
            .on_mouse_down_out(cx.listener(|this, event: &MouseDownEvent, window, cx| {
                if let Some(open) = &this.stage.chrome.app_menu
                    && !open.trigger.get().contains(&event.position)
                {
                    this.close_app_menu(window, cx);
                }
            }))
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .children(back)
            .child(
                v_flex()
                    .id("app-menu-rows")
                    .overflow_y_scroll()
                    .max_h(
                        (window.viewport_size().height - px(look::TOP_BAR_HEIGHT + 64.))
                            .max(px(28.)),
                    )
                    .track_scroll(&open.scroll)
                    .children(rows),
            );
        popup
            .on_position(move |_, bounds| trigger.set(bounds))
            .content(content)
            .into_any_element()
    }
}

impl Open {
    fn row(
        &self,
        index: usize,
        item: Item,
        window: &Window,
        cx: &Context<Workspace>,
    ) -> AnyElement {
        let theme = cx.theme();
        let active = enabled(&item);
        let (label, checked, shortcut, submenu) = match item {
            Item::Action {
                name,
                action,
                checked,
                ..
            } => (
                SharedString::from(name),
                checked,
                self.shortcut(action.as_ref(), window),
                false,
            ),
            Item::Submenu(child) => (child.name, false, None, true),
            Item::Separator => {
                return div()
                    .flex_none()
                    .my_1()
                    .h_px()
                    .bg(theme.border)
                    .into_any_element();
            }
            Item::SystemMenu(_) => return div().into_any_element(),
        };
        let selected = active && self.selected == Some(index);
        h_flex()
            .id(("application-menu-row", index))
            .debug_selector(move || format!("application-menu-row-{index}"))
            .role(Role::MenuItem)
            .aria_label(label.clone())
            .aria_selected(selected)
            .when(checked, |row| row.aria_toggled(accesskit::Toggled::True))
            .when(submenu, |row| row.aria_expanded(false))
            .flex_none()
            .w_full()
            .min_h(px(28.))
            .px_2()
            .py_1()
            .gap_2()
            .rounded_sm()
            .when(selected, |row| {
                row.aria_active_descendant()
                    .bg(theme.accent)
                    .text_color(theme.accent_foreground)
            })
            .when(!active, |row| row.opacity(0.5))
            .when(active, |row| {
                row.cursor_pointer()
                    .on_mouse_move(cx.listener(move |this, _, _, cx| {
                        if let Some(open) = &mut this.stage.chrome.app_menu
                            && open.selected != Some(index)
                        {
                            open.selected = Some(index);
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.choose_menu_item(Pick::Click(index), window, cx)
                    }))
            })
            .when(!self.path.is_empty(), |row| {
                row.child(
                    div()
                        .size_4()
                        .flex_none()
                        .when(checked, |el| el.child(Icon::new(Lucide::Check).size_4())),
                )
            })
            .child(div().min_w_0().flex_1().child(label))
            .when(submenu, |row| {
                row.child(
                    Icon::new(Lucide::ChevronRight)
                        .size_4()
                        .text_color(theme.muted_foreground),
                )
            })
            .when_some(shortcut, |row, key| {
                row.aria_keyshortcuts(key.clone()).child(
                    div()
                        .text_xs()
                        .flex_none()
                        .text_color(theme.muted_foreground)
                        .child(key),
                )
            })
            .into_any_element()
    }
}
