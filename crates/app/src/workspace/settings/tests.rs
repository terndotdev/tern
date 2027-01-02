//! What the controls of a composer do, and where the keys go as one closes.

use gpui_kit::{Entity, Focusable as _, TestAppContext, VisualTestContext, Window, point, px};
use serde_json::json;
use tern_backend::{Backend, Event, Recorded};
use tern_connections::servers::ServerKey;
use tern_protocol::command::Command;
use tern_protocol::ids::{ProjectId, ThreadId};

use crate::ToggleAppMenu;
use crate::keymap::primary_key;
use crate::workspace::test_support::{self, SERVER, open_window};
use crate::workspace::{Picker, Target, Workspace};

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

/// A window on the thread `a` of a server with the models `one`, starred, and `two`,
/// whose composer has the keys, and what that server is sent.
struct Scene<'a> {
    workspace: Entity<Workspace>,
    sent: Box<dyn FnMut() -> Vec<Recorded>>,
    cx: &'a mut VisualTestContext,
}

fn desk(cx: &mut TestAppContext) -> Scene<'_> {
    let (workspace, cx) = open_window(cx);
    let (backend, sent) = Backend::record_requests();
    let model = |slug: &str| json!({ "slug": slug, "name": slug });
    let config = json!({
        "providers": [{
            "instanceId": "codex", "displayName": "Codex", "driver": "codex",
            "enabled": true, "installed": true, "status": "ready",
            "showInteractionModeToggle": true, "models": [model("one"), model("two")],
        }],
        "settings": { "favorites": [{ "provider": "codex", "model": "one" }] },
    });
    let config = serde_json::from_value(config).unwrap();
    cx.update(|window, cx| {
        tern_providers_view::model_picker::init(cx);
        crate::keymap::apply(cx);
        window.activate_window();
        workspace.update(cx, |this, cx| {
            this.answer_by(backend);
            this.receive(&ServerKey(SERVER.into()), Event::Config(config), cx);
            this.select(Some(id("a")), cx);
        });
    });
    let mut desk = Scene {
        workspace,
        sent: Box::new(sent),
        cx,
    };
    desk.draw();
    desk.focus_composer();
    desk.sent();
    desk
}

impl Scene<'_> {
    fn update<R>(
        &mut self,
        update: impl FnOnce(&mut Workspace, &mut Window, &mut gpui_kit::Context<Workspace>) -> R,
    ) -> R {
        let workspace = self.workspace.clone();
        let done = self
            .cx
            .update(|window, cx| workspace.update(cx, |this, cx| update(this, window, cx)));
        self.draw();
        done
    }

    fn draw(&mut self) {
        for _ in 0..2 {
            self.cx.run_until_parked();
            self.cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        self.cx.run_until_parked();
    }

    fn press(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.draw();
    }

    fn toggle(&mut self, picker: Picker) {
        self.update(|this, window, cx| this.toggle_picker(picker, window, cx));
    }

    fn open_picker(&mut self) -> Option<Picker> {
        self.workspace
            .read_with(self.cx, |this, _| this.state.open_picker())
    }

    fn focus_composer(&mut self) {
        self.update(|this, window, cx| {
            let view = this.stage.conversations.main.clone();
            view.update(cx, |view, cx| view.focus_composer(window, cx));
        });
    }

    fn composer_has_keys(&mut self) -> bool {
        let has = self.cx.update(|window, cx| window.focused(cx));
        self.focus_composer();
        let composer = self.cx.update(|window, cx| window.focused(cx));
        self.cx.update(|window, cx| match &has {
            Some(has) => window.focus(has, cx),
            None => window.blur(cx),
        });
        has.is_some() && has == composer
    }

    /// The commands that change what a thread runs on, and the stars, since the last time.
    fn sent(&mut self) -> Vec<String> {
        let sent = (self.sent)().into_iter();
        let picks = sent.filter_map(|sent| match sent {
            Recorded::Dispatch(Command::ThreadModelSet {
                thread_id,
                model_selection,
                ..
            }) => Some(format!("{} on {}", thread_id.0, model_selection.0["model"])),
            Recorded::Dispatch(Command::ThreadRuntimeModeSet {
                thread_id,
                runtime_mode,
                ..
            }) => Some(format!("{} in {runtime_mode}", thread_id.0)),
            Recorded::Settings(input) => {
                let stars = input.patch.set_model_favorites?;
                Some(format!("{} {}", stars[0].model, stars[0].favorite))
            }
            _ => None,
        });
        picks.collect()
    }
}

#[test]
fn the_shortcut_of_the_mode_picker_gives_the_keys_back() {
    run("mode_picker_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn mode_picker_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    for keys in ["escape", "down enter"] {
        desk.toggle(Picker::Mode);
        assert_eq!(desk.open_picker(), Some(Picker::Mode));
        assert!(!desk.composer_has_keys());
        desk.press(keys);
        assert_eq!(desk.open_picker(), None);
        assert!(desk.composer_has_keys(), "{keys}");
    }
    assert_eq!(desk.sent(), ["a in approval-required"]);
    // The shortcut closes it as well.
    desk.toggle(Picker::Mode);
    desk.toggle(Picker::Mode);
    assert_eq!(desk.open_picker(), None);
    assert!(desk.composer_has_keys());

    // They are not taken from where the user went meanwhile, as with a click elsewhere.
    desk.toggle(Picker::Mode);
    desk.update(|this, window, cx| {
        this.stage
            .chrome
            .sidebar
            .search
            .focus_handle(cx)
            .focus(window, cx)
    });
    desk.cx
        .simulate_click(point(px(500.), px(400.)), Default::default());
    desk.draw();
    assert_eq!(desk.open_picker(), None);
    assert!(!desk.composer_has_keys());
}

#[test]
fn the_model_picker_picks_for_what_is_on_screen() {
    run("model_picker_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn model_picker_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    for _ in 0..2 {
        desk.toggle(Picker::Model);
        assert_eq!(desk.open_picker(), Some(Picker::Model));
        desk.toggle(Picker::Model);
        assert_eq!(desk.open_picker(), None);
        assert!(desk.composer_has_keys());
    }
    let pick = |desk: &mut Scene, name: &str| {
        desk.toggle(Picker::Model);
        desk.cx.simulate_input(name);
        desk.draw();
        desk.press("enter");
        // The options of the model are picked next.
        assert_eq!(desk.open_picker(), Some(Picker::Model));
        desk.press("escape");
        assert_eq!(desk.open_picker(), None);
    };
    pick(&mut desk, "two");
    assert_eq!(desk.sent(), ["a on \"two\""]);

    // The numbers go to the picker while it is open, else to the threads.
    desk.toggle(Picker::Model);
    desk.press(primary_key!("1"));
    assert_eq!(desk.sent(), ["a on \"one\""]);
    assert!(desk.composer_has_keys() || desk.open_picker() == Some(Picker::Model));
    desk.press("escape");
    desk.press(primary_key!("2"));
    let selected = |desk: &mut Scene| desk.update(|this, _, _| this.state.selected().cloned());
    assert_eq!(selected(&mut desk), Some(id("b")));
    assert_eq!(desk.sent(), [] as [String; 0]);

    // A new thread is not started yet, so nothing goes to the server.
    let project = ProjectId("project".into());
    desk.update(|this, _, cx| this.new_thread(project.clone(), cx));
    pick(&mut desk, "two");
    assert_eq!(desk.sent(), [] as [String; 0]);
    let on = desk.update(|this, _, _| this.current_settings(&Target::Draft(project)));
    assert_eq!(on.unwrap().0.0["model"], "two");
}

#[test]
fn a_picker_that_is_open_keeps_the_app_menu_closed() {
    run("app_menu_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn app_menu_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let opens = |desk: &mut Scene| {
        desk.update(|this, window, cx| {
            this.toggle_app_menu(&ToggleAppMenu, window, cx);
            let opens = this.stage.chrome.app_menu.is_some();
            this.close_app_menu(window, cx);
            opens
        })
    };
    assert!(opens(&mut desk));
    desk.focus_composer();
    for picker in [Picker::Model, Picker::Mode] {
        desk.toggle(picker);
        assert!(!opens(&mut desk), "{picker:?}");
        desk.press("escape");
    }
    // The picker of the conversation beside the thread is not the window's.
    desk.update(|this, window, cx| {
        this.open_new_subagent_tab(window, cx);
    });
    desk.update(|this, window, cx| {
        let picker = this.stage.pickers.beside_model.clone();
        assert!(picker.update(cx, |picker, cx| picker.set_open(true, window, cx)));
    });
    assert_eq!(desk.open_picker(), None);
}

#[test]
fn the_picker_beside_the_thread_picks_for_the_thread_of_its_tab() {
    run("beside_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn beside_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    desk.update(|this, _, cx| {
        let child = test_support::thread("child");
        this.change_shell(|shell| shell.threads.push(child), cx);
        this.open_subagent_tab(id("child"), cx);
    });
    let pick = |desk: &mut Scene, name: &str| {
        desk.update(|this, window, cx| {
            let picker = this.stage.pickers.beside_model.clone();
            assert!(picker.update(cx, |picker, cx| picker.set_open(true, window, cx)));
        });
        desk.cx.simulate_input(name);
        desk.draw();
        desk.press("enter escape");
    };
    pick(&mut desk, "two");
    assert_eq!(desk.sent(), ["child on \"two\""]);

    // What a new subagent starts on is kept until it does.
    desk.update(|this, window, cx| this.open_new_subagent_tab(window, cx));
    pick(&mut desk, "two");
    assert_eq!(desk.sent(), [] as [String; 0]);
    let on = desk.update(|this, _, _| this.current_settings(&Target::NewSubagent(id("a"))));
    assert_eq!(on.unwrap().0.0["model"], "two");
}
