//! What a menu, the question before a task is deleted and the form do once
//! another server is active, which has the same tasks.

use std::cell::RefCell;

// Named, not globbed: a glob brings in the kit's `test` macro in place of the
// built-in one its expansion uses.
use gpui_kit::component::{Root, WindowExt as _};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    App, AppContext as _, Entity, Global, Modifiers, TestAppContext, VisualTestContext,
};
use jiff::Timestamp;
use tern_backend::Backend;
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::scheduled_task::ScheduledTask;
use tern_scheduled::testing;

use super::{ScheduledTasksView, TaskForm, open_form_dialog};
use crate::host::{Host, ScheduledState, ScheduledTasksShown, ServerId, TaskChoices, TaskProject};

/// The app's side of the section.
struct Fake {
    /// The active server.
    active: &'static str,
    /// The server each call went to.
    sent: RefCell<Vec<&'static str>>,
    /// The threads the settings were left for.
    opened: Vec<ThreadId>,
}

impl Global for Fake {}

fn backend(cx: &App) -> Option<Backend> {
    let fake = cx.global::<Fake>();
    fake.sent.borrow_mut().push(fake.active);
    Some(Backend::unconnected())
}

/// The projects and models, which each server has its own of.
fn choices(cx: &App) -> TaskChoices {
    let on = cx.global::<Fake>().active;
    TaskChoices {
        connected: true,
        projects: vec![TaskProject {
            id: ProjectId(testing::PROJECT.into()),
            title: on.into(),
            root: format!("/{on}"),
        }],
        models: testing::models(),
    }
}

struct Shown<'a> {
    cx: &'a mut VisualTestContext,
}

impl<'a> Shown<'a> {
    /// The section on the tasks of `home`.
    fn new(cx: &'a mut TestAppContext) -> Self {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(Fake {
                active: "home",
                sent: RefCell::default(),
                opened: Vec::new(),
            });
            cx.set_global(Host {
                server: |cx| {
                    let active = cx.global::<Fake>().active;
                    Some(ServerId {
                        address: format!("ws://{active}"),
                        environment: Some(active.into()),
                    })
                },
                backend,
                task_choices: choices,
                default_task_model: |_, _| Some(testing::models()[0].selection()),
                task_model: |choice, _, _| choice.selection(),
                latest_run_thread: |_, _| Some(ThreadId("thread-1".into())),
                open_thread: |thread, _, cx| cx.global_mut::<Fake>().opened.push(thread),
                default_base: |_| (None, true),
            });
            let list = testing::task_list(Timestamp::now());
            cx.set_global(ScheduledTasksShown(Some(ScheduledState::Loaded(list))));
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let section = cx.new(ScheduledTasksView::new);
            Root::new(section, window, cx)
        });
        Self { cx }
    }

    fn activate(&mut self, server: &'static str) {
        self.cx.update(|window, cx| {
            cx.global_mut::<Fake>().active = server;
            window.refresh();
        });
    }

    fn click(&mut self, id: &'static str) {
        self.cx.update(|window, cx| window.click(id, cx));
        self.cx.run_until_parked();
    }

    /// Opens the menu of the first task.
    fn open_menu(&mut self) {
        self.click("task-menu-task-1");
    }

    fn pick(&mut self, label: &str) {
        let at = self.cx.update(|window, cx| {
            window.render_frame(cx);
            let item = window.within("popup-menu").find_by_label(label);
            item.bounds().center()
        });
        self.cx.simulate_click(at, Modifiers::default());
        self.cx.run_until_parked();
    }

    /// The form for `task` in its dialog, once what it asks its server as it
    /// opens is out of the way.
    fn open_form(&mut self, task: Option<ScheduledTask>) -> Entity<TaskForm> {
        let form = self.cx.update(|window, cx| {
            let form = cx.new(|cx| TaskForm::new(task, None, window, cx));
            open_form_dialog(form.clone(), window, cx);
            form
        });
        self.cx.run_until_parked();
        self.sent();
        form
    }

    /// The server each call went to since this was asked last.
    fn sent(&mut self) -> Vec<&'static str> {
        self.cx.update(|_, cx| cx.global::<Fake>().sent.take())
    }

    fn has_dialog(&mut self) -> bool {
        self.cx.update(|window, cx| window.has_active_dialog(cx))
    }
}

fn first_task() -> ScheduledTask {
    testing::task_list(Timestamp::now()).tasks.remove(0)
}

#[gpui_kit::test]
fn a_task_is_deleted_only_on_the_server_it_was_asked_about(cx: &mut TestAppContext) {
    let mut shown = Shown::new(cx);
    for (active, sent) in [("there", vec![]), ("home", vec!["home"])] {
        shown.activate("home");
        shown.open_menu();
        shown.pick("Delete…");
        assert!(shown.has_dialog());
        shown.activate(active);
        shown.cx.simulate_keystrokes("enter");
        shown.cx.run_until_parked();
        assert_eq!(shown.sent(), sent);
        assert!(!shown.has_dialog());
    }
}

#[gpui_kit::test]
fn an_open_menu_does_nothing_to_the_next_servers_tasks(cx: &mut TestAppContext) {
    let mut shown = Shown::new(cx);
    for label in ["Edit…", "Run Now", "Open Latest Run", "Delete…"] {
        shown.activate("home");
        shown.open_menu();
        shown.activate("there");
        shown.pick(label);
        assert_eq!(shown.sent(), [""; 0], "{label}");
        assert!(!shown.has_dialog(), "{label}");
    }
    let opened = |shown: &mut Shown| shown.cx.update(|_, cx| cx.global::<Fake>().opened.len());
    assert_eq!(opened(&mut shown), 0);

    shown.activate("home");
    for label in ["Run Now", "Open Latest Run"] {
        shown.open_menu();
        shown.pick(label);
    }
    assert_eq!(shown.sent(), ["home"]);
    assert_eq!(opened(&mut shown), 1);
}

#[gpui_kit::test]
fn a_form_waits_for_its_server_with_what_was_typed(cx: &mut TestAppContext) {
    let mut shown = Shown::new(cx);
    for task in [Some(first_task()), None] {
        shown.activate("home");
        let form = shown.open_form(task);
        shown.cx.update(|window, cx| {
            let (name, prompt) = (form.read(cx).name.clone(), form.read(cx).prompt.clone());
            name.update(cx, |name, cx| name.set_value("Weekly", window, cx));
            prompt.update(cx, |prompt, cx| prompt.set_value("Look.", window, cx));
        });

        shown.activate("there");
        shown.click("save-task");
        assert_eq!(shown.sent(), [""; 0]);
        assert!(shown.has_dialog());
        form.update(shown.cx, |form, cx| {
            assert!(!form.is_here(cx) && !form.saving);
            // It still offers what its own server has.
            assert_eq!(form.choices.projects[0].title, "home");
        });

        shown.activate("home");
        shown.click("save-task");
        assert_eq!(shown.sent(), ["home"]);
        form.update(shown.cx, |form, cx| {
            assert_eq!(form.name.read(cx).value(), "Weekly");
            assert_eq!(form.prompt.read(cx).value(), "Look.");
        });
        shown.click("dialog-cancel");
        assert!(!shown.has_dialog());
    }
}
