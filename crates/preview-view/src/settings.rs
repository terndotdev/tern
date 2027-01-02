//! Where web links open and what the browser tabs keep.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_preview::links::OpenLinksWith;
use tern_preview::profiles::{LIMIT, Profile};
use tern_protocol::limits::{HIDDEN_TAB_MINUTES, Limit};
use tern_ui::look;
use tern_ui::number_setting::NumberSetting;
use tern_ui::rename_dialog::{self, Words};

use crate::prefs::Prefs;
use crate::profiles::{self, Book, Life};
use crate::text::t;
use crate::{data, host};

/// The row's label, what it does, and words it is also found by.
pub fn texts(cx: &App) -> [&'static str; 3] {
    let t = t(cx);
    [
        t.setting_open_links,
        t.setting_open_links_help,
        t.setting_open_links_keywords,
    ]
}

/// The row, showing `current`, which `choose` sets and saves.
pub fn row(current: OpenLinksWith, choose: fn(OpenLinksWith, &mut App), cx: &App) -> AnyElement {
    let t = t(cx);
    let [label, help, _] = texts(cx);
    let control = look::picker(
        "open-links",
        OpenLinksWith::ALL
            .map(|place| {
                let label = match place {
                    OpenLinksWith::Tern => t.open_links_in_tern,
                    OpenLinksWith::Browser => t.open_links_in_default_browser,
                };
                (place, label.into())
            })
            .to_vec(),
        current,
        choose,
    );
    look::setting_row(label, Some(look::with_code(help, cx)), control, cx)
}

/// The label of [`unload_row`], what it does, and words it is also found by.
pub fn unload_texts(cx: &App) -> [&'static str; 3] {
    t(cx).setting_unload
}

/// After how long a tab that does not show is unloaded, which can be never.
pub fn unload_row(cx: &App) -> AnyElement {
    let prefs = cx.global::<Prefs>();
    let save = prefs.save_unload_after;
    let [label, help, _] = unload_texts(cx);
    let Limit { range, default } = HIDDEN_TAB_MINUTES;
    NumberSetting {
        id: "unload-hidden-tabs".into(),
        label,
        help,
        value: prefs.unload_after_minutes,
        range,
        default,
        step: 1,
        unit: Some(t(cx).minutes),
        can_be_off: true,
        save: Rc::new(move |minutes, cx| {
            save(minutes, cx);
            Task::ready(Ok(()))
        }),
    }
    .into_any_element()
}

/// The browser data row and its search terms.
pub fn data_texts(cx: &App) -> [&'static str; 3] {
    let t = t(cx);
    [t.setting_data, t.setting_data_help, t.setting_data_keywords]
}

/// Load only at app startup. Tests and examples can use the built-ins without
/// ever consulting a person's settings.
pub fn init(cx: &mut App) {
    profiles::init(cx);
}

pub fn chosen(cx: &App) -> Profile {
    profiles::list(cx).chosen()
}

fn edit(id: Option<Profile>, window: &mut Window, cx: &mut App) {
    let existing = id
        .map(|id| profiles::label(id, cx).to_owned())
        .unwrap_or_default();
    let t = t(cx);
    let words = Words {
        heading: if id.is_some() {
            t.rename
        } else {
            t.new_profile
        },
        help: Some(t.name_help),
        save: t.save,
        cancel: t.dismiss,
        placeholder: SharedString::default(),
    };
    rename_dialog::open(
        words,
        existing.into(),
        false,
        window,
        cx,
        move |name, window, cx| {
            let mut list = profiles::list(cx).clone();
            let key = id.unwrap_or_else(|| Profile::Named(uuid::Uuid::new_v4().into_bytes()));
            if !list.name_profile(key, name, id.is_none()) {
                data::error(t.name_help, window, cx);
                return false;
            }
            if !profiles::save(list, cx) {
                data::error(t.save_failed, window, cx);
                return false;
            }
            true
        },
    );
}

fn choose(id: Profile, window: &mut Window, cx: &mut App) {
    let mut list = profiles::list(cx).clone();
    if !list.choose(id) || !profiles::save(list, cx) {
        data::error(t(cx).save_failed, window, cx);
    }
}

/// Works before any tab opens and after the last one closes.
pub fn data_row(cx: &App) -> AnyElement {
    let t = t(cx);
    if profiles::failed(cx) {
        return div()
            .text_color(cx.theme().danger)
            .child(t.load_failed)
            .into_any_element();
    }
    let list = profiles::list(cx);
    let full = list.all().count() >= LIMIT + 2;
    let add = Button::new("add-profile")
        .outline()
        .small()
        .flex_none()
        .label(t.new_profile)
        .disabled(full || !host::supports_named())
        .on_click(|_, window, cx| edit(None, window, cx));
    // The button is centered on the title and its help, as a setting's control
    // is on its row.
    let header = h_flex()
        .w_full()
        .gap_6()
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_2()
                .child(div().font_medium().child(t.profiles))
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(t.pick_help),
                ),
        )
        .child(add);
    v_flex()
        .w_full()
        // As far under the line of the row above as a setting's row.
        .pt_2()
        .gap_2()
        .text_sm()
        .child(header)
        .when(!host::supports_named(), |row| row.child(t.old_mac))
        .when(full, |row| row.child(t.profile_limit))
        .children(list.all().enumerate().map(|(index, id)| {
            let busy = cx
                .try_global::<Book>()
                .is_some_and(|book| book.busy.contains(&id));
            let pending = !list.available(id);
            let active = list.chosen() == id;
            let named = matches!(id, Profile::Named(_));
            let enabled = profiles::available(id, cx);
            let empty = id == Profile::Incognito && Life::find(id).is_none();
            let label = profiles::label(id, cx).to_owned();
            h_flex()
                .w_full()
                .gap_2()
                .py_2()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(div().flex_1().min_w_0().truncate().child(label.clone()))
                .when(pending, |row| {
                    row.child(
                        Button::new(("retry-profile", index))
                            .outline()
                            .small()
                            .label(t.retry_remove)
                            .disabled(busy || !host::supports_named())
                            .on_click(move |_, window, cx| data::remove(id, window, cx)),
                    )
                })
                .when(!pending, |row| {
                    row.when(active, |row| {
                        row.child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().accent_foreground)
                                .child(t.chosen),
                        )
                    })
                    .when(!active, |row| {
                        row.child(
                            Button::new(("choose-profile", index))
                                .ghost()
                                .small()
                                .label(t.choose)
                                .disabled(!enabled || busy)
                                .on_click(move |_, window, cx| choose(id, window, cx)),
                        )
                    })
                    .child(
                        Button::new(("manage-profile", index))
                            .ghost()
                            .small()
                            .icon(Icon::new(IconName::Ellipsis).size_3p5())
                            .tooltip(t.more)
                            .accessibility_label(format!("{} · {}", t.more, label))
                            .disabled(busy || !enabled)
                            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                                menu.item(
                                    PopupMenuItem::new(t.clear_cookies)
                                        .disabled(empty)
                                        .on_click(move |_, window, cx| {
                                            data::cookies(id, window, cx)
                                        }),
                                )
                                .item(
                                    PopupMenuItem::new(t.clear_cache)
                                        .disabled(empty)
                                        .on_click(move |_, window, cx| data::cache(id, window, cx)),
                                )
                                .when(named, |menu| {
                                    menu.separator()
                                        .item(PopupMenuItem::new(t.rename).on_click(
                                            move |_, window, cx| edit(Some(id), window, cx),
                                        ))
                                        .item(PopupMenuItem::new(t.remove).on_click(
                                            move |_, window, cx| data::remove(id, window, cx),
                                        ))
                                })
                            }),
                    )
                })
        }))
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(t.setting_data_help),
        )
        .into_any_element()
}
