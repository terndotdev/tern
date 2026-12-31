//! What the picker asks for by its keys, and what it goes by as it is given another thread.

use gpui_kit::component::Root;
use gpui_kit::{
    Anchor, AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _,
    TestAppContext, VisualTestContext, Window, div,
};
use serde_json::json;
use tern_protocol::server::ServerConfig;
use tern_protocol::shell::ModelSelection;
use tern_providers::controls::Runtime;
use tern_providers::model_picker::ModelPickerState;
use tern_providers::models::Models;
use tern_ui::Sends;

use super::{Asks, ModelPicker, Opened, Pick, SetMode, SetOption, Star};

/// Whoever holds the picker, with what it asked for.
struct Holder {
    picker: Entity<ModelPicker>,
    asked: Vec<String>,
}

impl Render for Holder {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let control = self.picker.read(cx).render_control(self.picker.clone(), cx);
        div().size_full().children(control)
    }
}

/// Models `one`, starred, and `two`, which has an option, with `two` picked.
fn state() -> ModelPickerState {
    let config = json!({
        "providers": [{
            "instanceId": "codex", "driver": "codex", "enabled": true, "installed": true,
            "status": "ready", "models": [
                { "slug": "one", "name": "one" },
                { "slug": "two", "name": "two", "capabilities": { "optionDescriptors": [{
                    "id": "effort", "label": "Effort", "type": "select",
                    "options": [{ "id": "low", "label": "Low" }, { "id": "high", "label": "High" }],
                }] } },
            ],
        }],
        "settings": { "favorites": [{ "provider": "codex", "model": "one" }] },
    });
    let config: ServerConfig = serde_json::from_value(config).unwrap();
    let picked = ModelSelection(json!({ "instanceId": "codex", "model": "two" }));
    ModelPickerState {
        runtime: Some(Runtime {
            current: "auto".into(),
            offered: Vec::new(),
        }),
        ..Models::of(&config).picker(Some(picked))
    }
}

/// Notes what is asked as `said` puts it.
fn sends<T: 'static>(said: fn(T) -> String, window: &Window, cx: &Context<Holder>) -> Sends<T> {
    let note = |this: &mut Holder, said: String, _: &mut Window, _: &mut Context<Holder>| {
        this.asked.push(said);
    };
    Sends::new(cx.weak_entity(), window.window_handle(), said, note)
}

/// A picker that shows [`state`].
fn picker(cx: &mut TestAppContext) -> (Entity<Holder>, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_global(tern_ui::text::SystemLocale(tern_l10n::Locale::English));
        cx.set_global(tern_ui::text::ChosenLocale(None));
        super::init(cx);
    });
    let mut made = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        tern_ui::theme::install(cx);
        let holder = cx.new(|cx| Holder {
            picker: cx.new(|cx| ModelPicker::new(Anchor::TopLeft, window, cx)),
            asked: Vec::new(),
        });
        made = Some(holder.clone());
        Root::new(holder, window, cx)
    });
    let holder = made.unwrap();
    cx.update(|window, _| window.activate_window());
    show(&holder, Some(state()), cx);
    (holder, cx)
}

fn show(holder: &Entity<Holder>, state: Option<ModelPickerState>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        holder.update(cx, |this, cx| {
            let asks = Asks {
                pick: sends(|Pick(choice)| format!("pick {}", choice.slug), window, cx),
                star: sends(
                    |Star { choice, starred }| format!("star {} {starred}", choice.slug),
                    window,
                    cx,
                ),
                set_option: sends(
                    |SetOption { id, value }| format!("set {id} {value:?}"),
                    window,
                    cx,
                ),
                set_mode: sends(|SetMode(mode)| format!("run {mode}"), window, cx),
                opened: Some(sends(|Opened(open)| format!("open {open}"), window, cx)),
            };
            let shown = state.map(|state| (state, asks));
            this.picker.update(cx, |picker, cx| picker.show(shown, cx));
            cx.notify();
        });
    });
    draw(cx);
}

fn draw(cx: &mut VisualTestContext) {
    for _ in 0..2 {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
    cx.run_until_parked();
}

fn press(keys: &str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(keys);
    draw(cx);
}

/// Has whoever holds the picker open or close it, and says whether that did.
fn set_open(holder: &Entity<Holder>, open: bool, cx: &mut VisualTestContext) -> bool {
    let picker = holder.read_with(cx, |this, _| this.picker.clone());
    let changed =
        cx.update(|window, cx| picker.update(cx, |picker, cx| picker.set_open(open, window, cx)));
    draw(cx);
    changed
}

fn asked(holder: &Entity<Holder>, cx: &mut VisualTestContext) -> Vec<String> {
    holder.update(cx, |this, _| std::mem::take(&mut this.asked))
}

#[gpui_kit::test]
fn the_keys_ask_for_a_model_and_its_options_and_say_that_the_picker_closed(
    cx: &mut TestAppContext,
) {
    let (holder, cx) = picker(cx);
    assert!(set_open(&holder, true, cx));
    assert!(!set_open(&holder, true, cx), "it is open");
    // Whoever opens it knows.
    assert!(asked(&holder, cx).is_empty());

    cx.simulate_input("one");
    draw(cx);
    press("enter", cx);
    assert_eq!(asked(&holder, cx), ["pick one"]);
    // It shows what is picked only once it is given that, so these are the options of the
    // other, which the keys work on next.
    press("down enter", cx);
    assert_eq!(asked(&holder, cx), ["set effort Choice(\"high\")"]);
    press("escape", cx);
    assert_eq!(asked(&holder, cx), ["open false"]);
    assert!(!set_open(&holder, false, cx), "it is closed");
}

#[gpui_kit::test]
fn a_star_is_turned_over_and_a_number_goes_to_its_model(cx: &mut TestAppContext) {
    let (holder, cx) = picker(cx);
    let picker = holder.read_with(cx, |this, _| this.picker.clone());
    for (index, expected) in [(0, "star one false"), (1, "star two true")] {
        picker.update(cx, |picker, cx| picker.toggle_favorite(index, cx));
        cx.run_until_parked();
        assert_eq!(asked(&holder, cx), [expected]);
    }
    set_open(&holder, true, cx);
    // Whoever holds it goes on with that itself.
    let choice = picker.update(cx, |picker, cx| picker.jump(1, cx));
    assert!(choice.is_some());
    assert_eq!(picker.update(cx, |picker, cx| picker.jump(9, cx)), None);
    cx.run_until_parked();
    assert!(asked(&holder, cx).is_empty());
}

#[gpui_kit::test]
fn a_picker_without_models_does_not_open(cx: &mut TestAppContext) {
    let (holder, cx) = picker(cx);
    for nothing in [None, Some(ModelPickerState::default())] {
        show(&holder, nothing, cx);
        assert!(!set_open(&holder, true, cx));
    }
    show(&holder, Some(state()), cx);
    assert!(set_open(&holder, true, cx));
}
