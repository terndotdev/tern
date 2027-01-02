//! The controls rail beside the mirrored window, in the device rail's look:
//! bring the app to the front, its appearance, a screenshot and more, then
//! how big the picture is drawn. The remote beside its card has what of that is
//! about the app. How big it is drawn is the panel's own.

use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_devices::apart::CardAct;
use tern_devices::controls::Control;
use tern_devices::mac_app::apps::{self, AppearanceChange};
use tern_devices::mac_app::zoom::Zoom;
use tern_ui::look::Lucide;

pub(super) use crate::device_panel::{RAIL_GAP, RAIL_PILL};
use crate::device_panel::{rail_button, rail_divider, rail_pill, window_item};
use crate::place::{Float, OpenWindow};
use crate::remote::OfCard;

use super::{CloseMacApp, MacAppPanel, Mirror};

const ON: Control = Control { enabled: true };

impl MacAppPanel {
    pub(super) fn render_rail(&self, mirror: &Mirror, cx: &mut Context<Self>) -> Div {
        let r = crate::text::t(cx).mac_app;
        let panel = cx.weak_entity();
        let pid = mirror.app.pid;

        let change = mirror.appearance_change(cx);
        let appearance_icon = if mirror.shows_light(cx) {
            Lucide::Sun
        } else {
            Lucide::Moon
        };
        let appearance_label = match change {
            Some(_) => r.appearance,
            None => r.appearance_unavailable,
        };
        let appearance = rail_button(
            "mac-app-appearance",
            appearance_icon,
            appearance_label,
            Control {
                enabled: change.is_some(),
            },
        );
        let appearance = match change {
            Some(change) => {
                let panel = panel.clone();
                appearance
                    .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                        appearance_items(menu.min_w(px(220.)), change, &panel, cx)
                    })
                    .into_any_element()
            }
            None => appearance.into_any_element(),
        };

        let in_window = self.in_window;
        let bundle = mirror.app.bundle.clone();
        let more = rail_button("mac-app-more", Lucide::Ellipsis, r.more, ON)
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                let t = crate::text::t(cx);
                let r = t.mac_app;
                let act = |action| does(&panel, action);
                let menu = menu
                    .item(
                        PopupMenuItem::new(r.float)
                            .icon(Lucide::PictureInPicture2)
                            .on_click(act(|_, cx| cx.emit(Float))),
                    )
                    .item(window_item(in_window, cx).on_click(act(|_, cx| cx.emit(OpenWindow))))
                    .item(
                        PopupMenuItem::new(r.other_window)
                            .icon(Lucide::List)
                            .on_click(act(|this, cx| this.stop(cx))),
                    );
                let menu = finder_item(menu, bundle.clone(), cx);
                menu.item(
                    PopupMenuItem::new(r.close_panel)
                        .icon(Lucide::X)
                        .on_click(act(|_, cx| cx.emit(CloseMacApp))),
                )
                .separator()
                .item(quit_item(pid, cx))
            });

        let zoom = self.zoom;
        rail_pill(cx)
            .p_2()
            .child(self.front_button(cx))
            .child(rail_divider(cx))
            .child(appearance)
            .child(self.screenshot_button(cx))
            .child(more)
            .child(rail_divider(cx))
            .child(
                rail_button("mac-app-fit", Lucide::Shrink, r.fit, ON)
                    .selected(zoom == Zoom::Fit)
                    .on_click(cx.listener(|this, _, _, cx| this.set_zoom(Zoom::Fit, cx))),
            )
            .child(
                rail_button("mac-app-actual", Lucide::Expand, r.actual_size, ON)
                    .selected(zoom == Zoom::Actual)
                    .on_click(cx.listener(|this, _, _, cx| this.set_zoom(Zoom::Actual, cx))),
            )
            .child(
                rail_button("mac-app-reset", Lucide::Maximize, r.reset_view, ON)
                    .on_click(cx.listener(|this, _, _, cx| this.reset_view(cx))),
            )
    }
    fn front_button(&self, cx: &App) -> Button {
        let pid = self.mirror.as_ref().map(|mirror| mirror.app.pid);
        let label = crate::text::t(cx).mac_app.bring_to_front;
        let control = Control {
            enabled: pid.is_some(),
        };
        rail_button("mac-app-front", Lucide::MonitorUp, label, control).on_click(move |_, _, _| {
            if let Some(pid) = pid {
                crate::mac_app::bring_to_front(pid);
            }
        })
    }

    fn screenshot_button(&self, cx: &mut Context<Self>) -> Button {
        let r = crate::text::t(cx).mac_app;
        let label = if self.screenshot_pending {
            r.capturing
        } else {
            r.screenshot
        };
        let control = Control {
            enabled: self.mirror.is_some() && !self.screenshot_pending,
        };
        rail_button("mac-app-screenshot", Lucide::Camera, label, control)
            .on_click(cx.listener(|this, _, _, cx| this.screenshot(cx)))
    }

    /// How many buttons of the window its remote has.
    pub(crate) const REMOTE_LEN: usize = 2;

    /// The remote's buttons of the window, from top to bottom.
    pub(crate) fn remote_buttons(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let buttons: [Button; Self::REMOTE_LEN] =
            [self.front_button(cx), self.screenshot_button(cx)];
        buttons.map(IntoElement::into_any_element).into()
    }

    /// What those look like now, as the device's `remote_look`.
    pub(crate) fn remote_look(&self) -> impl PartialEq + use<> {
        let pid = self.mirror.as_ref().map(|mirror| mirror.app.pid);
        (pid, self.screenshot_pending)
    }

    /// Whether a button is held that was pressed on the picture.
    pub(crate) fn is_pressed(&self) -> bool {
        self.pressed.is_some()
    }
}

impl Mirror {
    /// How the app can look another way: macOS can keep one light while it is dark, not the
    /// reverse.
    fn appearance_change(&self, cx: &App) -> Option<AppearanceChange> {
        self.app.bundle_id.as_ref()?;
        apps::appearance_change(is_dark(cx), self.kept_light?)
    }

    fn shows_light(&self, cx: &App) -> bool {
        self.kept_light.unwrap_or(false) || !is_dark(cx)
    }
}

/// Whether macOS is dark.
fn is_dark(cx: &App) -> bool {
    matches!(
        cx.window_appearance(),
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    )
}

/// Fills the menu of the remote beside the card of the window: where else it can show, and
/// what the rail and its menu do with the app.
pub(crate) fn remote_menu(
    menu: PopupMenu,
    panel: &Entity<MacAppPanel>,
    card: &OfCard,
    cx: &App,
) -> PopupMenu {
    let r = crate::text::t(cx).mac_app;
    let weak = panel.downgrade();
    let other_window = card.on_click(CardAct::ToPanel);
    let stop = does(&weak, |this, cx| this.stop(cx));
    let mut menu = card.places(menu, cx).item(
        // The windows to pick from are in the panel.
        PopupMenuItem::new(r.other_window)
            .icon(Lucide::List)
            .on_click(move |event, window, cx| {
                other_window(event, window, cx);
                stop(event, window, cx);
            }),
    );
    let Some(mirror) = &panel.read(cx).mirror else {
        return menu;
    };
    menu = finder_item(menu, mirror.app.bundle.clone(), cx);
    if let Some(change) = mirror.appearance_change(cx) {
        menu = appearance_items(menu.separator(), change, &weak, cx);
    }
    menu.separator().item(quit_item(mirror.app.pid, cx))
}

fn does(
    panel: &WeakEntity<MacAppPanel>,
    action: fn(&mut MacAppPanel, &mut Context<MacAppPanel>),
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let panel = panel.clone();
    move |_, _, cx| {
        let _ = panel.update(cx, action);
    }
}

/// Has the app look another way, which it does once it starts again.
fn appearance_items(
    menu: PopupMenu,
    change: AppearanceChange,
    panel: &WeakEntity<MacAppPanel>,
    cx: &App,
) -> PopupMenu {
    let r = crate::text::t(cx).mac_app;
    let (label, icon) = match change {
        AppearanceChange::KeepLight => (r.keep_light, Lucide::Sun),
        AppearanceChange::FollowSystem => (r.follow_system, Lucide::SunMoon),
    };
    let panel = panel.clone();
    menu.item(PopupMenuItem::new(r.relaunch_note).disabled(true))
        .separator()
        .item(
            PopupMenuItem::new(label)
                .icon(icon)
                .on_click(move |_, _, cx| {
                    let _ = panel.update(cx, |this, cx| this.change_appearance(change, cx));
                }),
        )
}

fn finder_item(menu: PopupMenu, bundle: Option<std::path::PathBuf>, cx: &App) -> PopupMenu {
    let Some(bundle) = bundle else {
        return menu;
    };
    menu.item(
        PopupMenuItem::new(crate::text::t(cx).mac_app.show_in_finder)
            .icon(Lucide::FolderOpen)
            .on_click(move |_, _, _| crate::mac_app::reveal_in_finder(&bundle)),
    )
}

fn quit_item(pid: i32, cx: &App) -> PopupMenuItem {
    PopupMenuItem::new(crate::text::t(cx).mac_app.quit_app)
        .icon(Lucide::Power)
        .on_click(move |_, _, _| {
            crate::mac_app::quit(pid);
        })
}
