//! The device's controls as buttons: on the rail beside its screen in the panel, and on the
//! remote beside its card while it floats, whose longer ones are in its menu. Which there
//! are, where and whether each takes a press, `tern_devices::controls` says for both.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_devices::apart::CardAct;
use tern_devices::controls::{Control, Part, Remote};
use tern_devices::device::{
    AndroidButton, Fold, ScreenConfig, android_button_message, hinge_message,
};
use tern_protocol::device::{DeviceAction, DeviceAppearance, DeviceTextSize, HostKind};
use tern_ui::look::Lucide;

use super::{CloseDevicePanel, DevicePanel, PowerOffDevice, RAIL_BUTTON, ShowDevices, simulator};
use crate::place::{Float, OpenWindow};
use crate::prefs;
use crate::remote::OfCard;

/// A fold button, upstream's `icon`.
const FOLD_BUTTON: f32 = 32.;

const ON: Control = Control { enabled: true };

/// A rail button: ghost, 28px, pressed while `selected`, as upstream's
/// `RailButton`.
pub(crate) fn rail_button(
    id: &'static str,
    icon: Lucide,
    tooltip: &'static str,
    control: Control,
) -> Button {
    Button::new(id)
        .debug_selector(|| id.into())
        .ghost()
        .small()
        .size(px(RAIL_BUTTON))
        .icon(icon)
        .tooltip(tooltip)
        .disabled(!control.enabled)
}

/// The thin line between the rail's groups.
pub(crate) fn rail_divider(cx: &App) -> Div {
    div()
        .my_1()
        .h(px(1.))
        .w_5()
        .flex_none()
        .bg(cx.theme().border.opacity(0.7))
}

/// The rounded pill the rail's buttons sit on. Upstream's is the page at
/// 80% over the page; GPUI draws a shadow under a fill, so it is opaque.
pub(crate) fn rail_pill(cx: &App) -> Div {
    let theme = cx.theme();
    v_flex()
        .flex_none()
        .items_center()
        .gap_1()
        .rounded_full()
        .border_1()
        .border_color(theme.border.opacity(0.5))
        .bg(theme.background)
        .shadow_sm()
}

impl DevicePanel {
    /// The controls rail beside the device's right edge, top to bottom: the
    /// device's buttons, its settings, a screenshot and more, and the view.
    pub(super) fn render_rail(&self, cx: &mut Context<Self>) -> Div {
        let rail = self.rail_input(cx).rail();
        let mut pill = rail_pill(cx).p_2();
        let mut folding = None;
        let mut has_settings = false;
        for (part, control) in rail.parts() {
            match part {
                Part::Appearance | Part::TextSize | Part::Tools if !has_settings => {
                    has_settings = true;
                    pill = pill.child(rail_divider(cx));
                }
                Part::Frame => pill = pill.child(self.render_more(cx)).child(rail_divider(cx)),
                // A device that folds gets its fold controls under the rail, as
                // upstream's.
                Part::Fold => {
                    folding = self.render_fold(control, cx);
                    continue;
                }
                _ => {}
            }
            pill = pill.child(self.part_button(part, control, None, cx));
        }
        v_flex()
            .flex_none()
            .items_center()
            .gap_2()
            .child(pill)
            .children(folding)
    }

    /// The button of `part`, on the rail or, with the card it is of, on the remote.
    fn part_button(
        &self,
        part: Part,
        control: Control,
        card: Option<&OfCard>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let r = crate::text::t(cx).rail;
        let button = |id, icon, label| rail_button(id, icon, label, control);
        let panel = cx.weak_entity();
        let button = match part {
            Part::Home => button("device-home", Lucide::House, r.home)
                .on_click(cx.listener(|this, _, _, cx| this.press_home(cx))),
            Part::AppSwitcher => {
                let icon = Lucide::GalleryHorizontalEnd;
                button("device-app-switcher", icon, r.app_switcher)
                    .on_click(cx.listener(|this, _, _, cx| this.press_app_switcher(cx)))
            }
            Part::Back => {
                let back = android_button_message(AndroidButton::Back);
                button("device-back", Lucide::ChevronLeft, r.back).on_click(
                    cx.listener(move |this, _, _, cx| this.android_send(back.clone(), cx)),
                )
            }
            Part::Recents => {
                // On the remote it stands where a simulator has its app switcher, and
                // looks like that.
                let icon = match card {
                    Some(_) => Lucide::GalleryHorizontalEnd,
                    None => Lucide::Square,
                };
                let recents = android_button_message(AndroidButton::Recents);
                button("device-recents", icon, r.recents).on_click(
                    cx.listener(move |this, _, _, cx| this.android_send(recents.clone(), cx)),
                )
            }
            Part::Rotate => button("device-rotate", Lucide::RotateCcw, r.rotate)
                .on_click(cx.listener(|this, _, _, cx| this.turn(cx))),
            Part::Appearance => {
                let (value, icon, label) = self.next_appearance(cx);
                button("device-appearance", icon, label).on_click(cx.listener(
                    move |this, _, _, cx| this.act(DeviceAction::SetAppearance { value }, cx),
                ))
            }
            Part::TextSize => {
                return button("device-text-size", Lucide::Type, r.text_size)
                    .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, window, cx| {
                        text_size_menu(menu, &panel, window, cx)
                    })
                    .into_any_element();
            }
            Part::Keyboard => {
                let label = if self.rail_input(cx).rail().keyboard_unread {
                    r.keyboard_unread
                } else {
                    r.keyboard
                };
                let opened = panel.clone();
                return button("device-keyboard", Lucide::Keyboard, label)
                    .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, window, cx| {
                        simulator::keyboard_menu(menu, &panel, window, cx)
                    })
                    .on_open_change(move |open, _, cx| {
                        if *open {
                            let _ = opened.update(cx, |this, cx| this.read_settings(cx));
                        }
                    })
                    .into_any_element();
            }
            Part::Tools => {
                let button = button("device-tools", Lucide::SlidersHorizontal, r.tools);
                match card {
                    Some(card) => button
                        .selected(card.tools_open)
                        .on_click(card.on_click(CardAct::ToggleTools)),
                    None => button
                        .selected(self.tools.is_some())
                        .on_click(cx.listener(|this, _, window, cx| this.toggle_tools(window, cx))),
                }
            }
            Part::Screenshot => {
                let label = if self.screenshot_pending {
                    r.capturing
                } else {
                    r.screenshot
                };
                button("device-screenshot", Lucide::Camera, label)
                    .on_click(cx.listener(|this, _, _, cx| this.save_screenshot(cx)))
            }
            // One toggle for the frame: upstream's second button switched to its
            // flat 2D view, which tern draws only as the frame turned off.
            Part::Frame => {
                let framed = prefs::get(cx).device_frame;
                button("device-framed", Lucide::Smartphone, r.framed_view)
                    .selected(framed)
                    .on_click(move |_, _, cx| prefs::set_device_frame(!framed, cx))
            }
            Part::Restore => button("device-restore", Lucide::Maximize, r.restore_view)
                .on_click(cx.listener(|this, _, _, cx| this.restore_view(cx))),
            Part::Fold => {
                let (wanted, icon, label) = self.next_fold(cx);
                button("device-fold-toggle", icon, label)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_fold(wanted, cx)))
            }
        };
        button.into_any_element()
    }

    /// The look that a press of the appearance button gives the device, with the button's
    /// icon and name.
    fn next_appearance(&self, cx: &App) -> (DeviceAppearance, Lucide, &'static str) {
        let r = crate::text::t(cx).rail;
        match self.rail_input(cx).rail().next_appearance {
            DeviceAppearance::Light => (DeviceAppearance::Light, Lucide::Sun, r.light_mode),
            DeviceAppearance::Dark => (DeviceAppearance::Dark, Lucide::Moon, r.dark_mode),
        }
    }

    /// What one press does to a device that folds, with its icon and name.
    fn next_fold(&self, cx: &App) -> (Fold, Lucide, &'static str) {
        let r = crate::text::t(cx).rail;
        match self.screen.as_ref().and_then(ScreenConfig::fold) {
            Some(Fold::Closed) => (Fold::Open, Lucide::UnfoldHorizontal, r.unfold),
            Some(Fold::Open) | None => (Fold::Closed, Lucide::FoldHorizontal, r.fold),
        }
    }

    /// The panel's menu of more.
    fn render_more(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (panel, in_window) = (cx.weak_entity(), self.in_window);
        let more = crate::text::t(cx).rail.more;
        rail_button("device-more", Lucide::Ellipsis, more, ON).dropdown_menu_with_anchor(
            Anchor::TopRight,
            move |menu, _, cx| {
                let t = crate::text::t(cx);
                let menu = menu
                    .item(
                        PopupMenuItem::new(t.float)
                            .icon(Lucide::PictureInPicture2)
                            .on_click(emit(&panel, |cx| cx.emit(Float))),
                    )
                    .item(window_item(in_window, cx).on_click(emit(&panel, |cx| {
                        cx.emit(OpenWindow);
                    })))
                    .item(list_item(&panel, cx))
                    .item(
                        PopupMenuItem::new(t.rail.close_panel)
                            .icon(Lucide::X)
                            .on_click(emit(&panel, |cx| cx.emit(CloseDevicePanel))),
                    );
                menu.separator().item(power_off_item(&panel, cx))
            },
        )
    }

    /// The pill that folds and unfolds a device that does.
    fn render_fold(&self, control: Control, cx: &mut Context<Self>) -> Option<Div> {
        let fold = self.screen.as_ref().and_then(ScreenConfig::fold)?;
        let r = crate::text::t(cx).rail;
        let button = |id: &'static str, icon: Lucide, label: &'static str, sets: Fold| {
            Button::new(id)
                .ghost()
                .size(px(FOLD_BUTTON))
                .icon(icon)
                .tooltip(label)
                .selected(fold == sets)
                .disabled(!control.enabled)
                .on_click(cx.listener(move |this, _, _, cx| this.set_fold(sets, cx)))
        };
        let folds = button("device-fold", Lucide::FoldHorizontal, r.fold, Fold::Closed);
        let unfolds = button(
            "device-unfold",
            Lucide::UnfoldHorizontal,
            r.unfold,
            Fold::Open,
        );
        Some(rail_pill(cx).p_1().child(folds).child(unfolds))
    }

    /// Folds or unfolds a device that folds, unless it already is.
    fn set_fold(&mut self, wanted: Fold, cx: &mut Context<Self>) {
        if let Some(fold) = self.screen.as_ref().and_then(ScreenConfig::fold)
            && fold != wanted
        {
            self.send(hinge_message(fold.toggled_angle()), cx);
        }
    }

    /// Which of the device's controls its remote has now.
    fn on_remote(&self, cx: &App) -> Remote {
        self.rail_input(cx).rail().remote(self.waiting)
    }

    /// What the remote's buttons of the device look like now, to draw them again only as
    /// that changes: the device has a new picture many times a second.
    pub(crate) fn remote_look(&self, cx: &App) -> impl PartialEq + use<> {
        (self.on_remote(cx).buttons, self.screenshot_pending)
    }

    /// Whether a touch goes on that began on the device's screen.
    pub(crate) fn is_touched(&self) -> bool {
        self.touching
    }

    /// How many buttons of the device its remote has, which its platform and its host say.
    pub(crate) fn remote_len(&self, cx: &App) -> usize {
        self.on_remote(cx).buttons.len()
    }

    /// The remote's buttons of the device, from top to bottom.
    pub(crate) fn remote_buttons(&self, card: &OfCard, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let buttons = self.on_remote(cx).buttons.into_iter();
        buttons
            .map(|(part, control)| self.part_button(part, control, Some(card), cx))
            .collect()
    }

    /// Reads the device's settings again as the remote's menu opens, which shows them.
    pub(crate) fn remote_menu_opened(&mut self, cx: &mut Context<Self>) {
        self.read_settings(cx);
    }
}

/// Fills the remote's menu: where else the device of `panel` can show, its settings, and
/// the list of devices.
pub(crate) fn remote_menu(
    menu: PopupMenu,
    panel: &WeakEntity<DevicePanel>,
    card: &OfCard,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let card = card.clone();
    // What its items say and do. The menus under it follow what they show themselves.
    let says = |panel: &DevicePanel, cx: &App| {
        let (appearance, ..) = panel.next_appearance(cx);
        let (fold, ..) = panel.next_fold(cx);
        (panel.on_remote(cx).menu, panel.waiting, appearance, fold)
    };
    following(
        menu,
        panel,
        says,
        window,
        cx,
        move |menu, open, window, cx| {
            // The check of the frame stands at the end, as its icon is at the front.
            let mut menu = card.places(menu.check_side(Side::Right), cx).separator();
            let (parts, away) = {
                let device = open.read(cx);
                (device.on_remote(cx).menu, device.waiting)
            };
            for (part, control) in parts {
                menu = part_item(menu, part, control, open, window, cx);
            }
            let panel = open.downgrade();
            menu.separator()
                .item(list_item(&panel, cx).disabled(away))
                .item(power_off_item(&panel, cx).disabled(away))
        },
    )
}

/// Has `fill` fill a menu from `panel`, and again as what it `says` of that changes while it
/// is open: its settings are read anew then, and an agent can change them.
pub(super) fn following<S: PartialEq + 'static>(
    menu: PopupMenu,
    panel: &WeakEntity<DevicePanel>,
    says: impl Fn(&DevicePanel, &App) -> S + 'static,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
    fill: impl Fn(PopupMenu, &Entity<DevicePanel>, &mut Window, &mut Context<PopupMenu>) -> PopupMenu
    + 'static,
) -> PopupMenu {
    let Some(open) = panel.upgrade() else {
        return menu;
    };
    let mut said = says(open.read(cx), cx);
    let menu = fill(menu, &open, window, cx);
    let changes = cx.observe_in(&open, window, move |menu, open, window, cx| {
        let now = says(open.read(cx), cx);
        if now != said {
            said = now;
            menu.rebuild(window, cx, |menu, window, cx| fill(menu, &open, window, cx));
        }
    });
    cx.on_release(move |_, _| drop(changes)).detach();
    menu
}

/// Adds `part` to the remote's menu.
fn part_item(
    menu: PopupMenu,
    part: Part,
    control: Control,
    open: &Entity<DevicePanel>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let panel = open.downgrade();
    let r = crate::text::t(cx).rail;
    let item = |icon: Lucide, label: &'static str| {
        PopupMenuItem::new(label)
            .icon(icon)
            .disabled(!control.enabled)
    };
    match part {
        Part::Appearance => {
            let (value, icon, label) = open.read(cx).next_appearance(cx);
            menu.item(item(icon, label).on_click(move |_, _, cx| {
                let _ = panel.update(cx, |this, cx| {
                    this.act(DeviceAction::SetAppearance { value }, cx);
                });
            }))
        }
        Part::TextSize if control.enabled => {
            let icon = Some(Lucide::Type.into());
            menu.submenu_with_icon(icon, r.text_size, window, cx, move |menu, window, cx| {
                text_size_menu(menu, &panel, window, cx)
            })
        }
        Part::TextSize => menu.item(item(Lucide::Type, r.text_size)),
        Part::Keyboard if control.enabled => {
            let icon = Some(Lucide::Keyboard.into());
            menu.submenu_with_icon(icon, r.keyboard, window, cx, move |menu, window, cx| {
                simulator::keyboard_menu(menu, &panel, window, cx)
            })
        }
        Part::Keyboard => menu.item(item(Lucide::Keyboard, r.keyboard)),
        Part::Frame => {
            let framed = prefs::get(cx).device_frame;
            let frame = item(Lucide::Smartphone, r.framed_view).checked(framed);
            menu.item(frame.on_click(move |_, _, cx| prefs::set_device_frame(!framed, cx)))
        }
        Part::Fold => {
            let (wanted, icon, label) = open.read(cx).next_fold(cx);
            menu.item(item(icon, label).on_click(move |_, _, cx| {
                let _ = panel.update(cx, |this, cx| this.set_fold(wanted, cx));
            }))
        }
        // These are buttons of the remote, or of the panel alone.
        Part::Home
        | Part::AppSwitcher
        | Part::Back
        | Part::Recents
        | Part::Rotate
        | Part::Tools
        | Part::Screenshot
        | Part::Restore => menu,
    }
}

/// Has the workspace hear of an event of `panel`.
fn emit(
    panel: &WeakEntity<DevicePanel>,
    event: fn(&mut Context<DevicePanel>),
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let panel = panel.clone();
    move |_, _, cx| {
        let _ = panel.update(cx, |_, cx| event(cx));
    }
}

/// Opens the screen in a window of its own, or closes that.
pub(crate) fn window_item(in_window: bool, cx: &App) -> PopupMenuItem {
    let t = crate::text::t(cx);
    let label = if in_window {
        t.close_window
    } else {
        t.open_in_window
    };
    PopupMenuItem::new(label).icon(Lucide::AppWindow)
}

fn list_item(panel: &WeakEntity<DevicePanel>, cx: &App) -> PopupMenuItem {
    PopupMenuItem::new(crate::text::t(cx).devices.device_list)
        .icon(Lucide::List)
        .on_click(emit(panel, |cx| cx.emit(ShowDevices)))
}

/// Turns the device off, or gives one that a Simlock host lends back.
fn power_off_item(panel: &WeakEntity<DevicePanel>, cx: &App) -> PopupMenuItem {
    let r = crate::text::t(cx).rail;
    let host = panel.upgrade().and_then(|panel| panel.read(cx).host_kind);
    let label = match host {
        Some(HostKind::Simlock) => r.return_to_pool,
        Some(HostKind::Local | HostKind::Ssh | HostKind::Eas) | None => r.power_off,
    };
    PopupMenuItem::new(label)
        .icon(Lucide::Power)
        .on_click(emit(panel, |cx| cx.emit(PowerOffDevice)))
}

/// The text sizes, with a check on the device's.
fn text_size_menu(
    menu: PopupMenu,
    panel: &WeakEntity<DevicePanel>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let size = |panel: &DevicePanel, _: &App| panel.detail.as_ref()?.settings.text_size;
    following(menu, panel, size, window, cx, move |menu, open, _, cx| {
        let current = size(open.read(cx), cx);
        fill_text_size_menu(menu, current, &open.downgrade(), cx)
    })
}

fn fill_text_size_menu(
    menu: PopupMenu,
    current: Option<DeviceTextSize>,
    panel: &WeakEntity<DevicePanel>,
    cx: &App,
) -> PopupMenu {
    let r = crate::text::t(cx).rail;
    [
        (DeviceTextSize::Small, r.text_small),
        (DeviceTextSize::Default, r.text_default),
        (DeviceTextSize::Large, r.text_large),
        (DeviceTextSize::ExtraLarge, r.text_extra_large),
    ]
    .into_iter()
    .fold(menu.min_w(px(160.)), |menu, (value, label)| {
        let panel = panel.clone();
        menu.item(
            PopupMenuItem::new(label)
                .checked(current == Some(value))
                .on_click(move |_, _, cx| {
                    let _ = panel.update(cx, |this, cx| {
                        this.act(DeviceAction::SetTextSize { value }, cx);
                    });
                }),
        )
    })
}
