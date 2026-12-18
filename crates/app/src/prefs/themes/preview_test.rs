use gpui_kit::component::{ActiveTheme as _, ThemeMode};
use gpui_kit::{App, Context, Hsla, IntoElement, Render, Styled as _, TestAppContext, Window, div};
use tern_ui::theme::{
    self,
    custom::{Color, Palette, role},
};

use crate::prefs::{self, Appearance, Prefs};

#[derive(Default)]
struct Probe {
    colors: Option<(Hsla, Hsla, [u8; 3])>,
}

fn colors(cx: &App) -> (Hsla, Hsla, [u8; 3]) {
    (
        cx.theme().background,
        theme::message_surface(cx),
        theme::terminal_ansi(cx)[2],
    )
}

impl Render for Probe {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.colors = Some(colors(cx));
        div().size_full().bg(cx.theme().background)
    }
}

#[gpui_kit::test]
fn draft_redraws_both_windows_and_clear_restores_saved_appearance(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(Prefs {
            appearance: Appearance::Light,
            ..Prefs::default()
        });
        prefs::apply_appearance(None, cx);
    });
    let (first, _) = cx.add_window_view(|_, _| Probe::default());
    let (second, _) = cx.add_window_view(|_, _| Probe::default());
    let before = first.read_with(cx, |view, _| view.colors.unwrap());
    assert_eq!(second.read_with(cx, |view, _| view.colors), Some(before));

    let mut draft = Palette::default();
    let mut set = |key, hex| {
        draft
            .set(role(key).unwrap(), Color::parse(hex).unwrap())
            .unwrap()
    };
    set("ui.background", "#173152");
    set("surface.message", "#425365");
    set("terminal.green", "#19a051");
    cx.update(|cx| super::preview(first.entity_id(), ThemeMode::Dark, draft, cx));
    cx.run_until_parked();
    let preview = (
        Color::parse("#173152").unwrap().to_hsla(),
        Color::parse("#425365").unwrap().to_hsla(),
        [0x19, 0xa0, 0x51],
    );
    assert_ne!(preview, before);
    for view in [&first, &second] {
        assert_eq!(
            view.read_with(cx, |view, cx| (view.colors, cx.theme().mode)),
            (Some(preview), ThemeMode::Dark)
        );
    }

    cx.update(|cx| super::clear_preview(second.entity_id(), cx));
    assert_eq!(first.read_with(cx, |_, cx| colors(cx)), preview);
    cx.update(|cx| super::clear_preview(first.entity_id(), cx));
    cx.run_until_parked();
    for view in [&first, &second] {
        assert_eq!(
            view.read_with(cx, |view, cx| (view.colors, cx.theme().mode)),
            (Some(before), ThemeMode::Light)
        );
    }
}
