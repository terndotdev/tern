//! What a menu, the question before a task is deleted and the form do once
//! another server is active, which has the same tasks.

// Named, not globbed: a glob brings in the kit's `test` macro in place of the
// built-in one its expansion uses.
use gpui_kit::component::{Root, WindowExt as _};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, Global, Modifiers, TestAppContext, VisualTestContext};
use jiff::Timestamp;
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::scheduled_task::ScheduledTask;
use tern_scheduled::testing;
use tern_ui::Sends;

use super::{ScheduledTasksView, TaskForm, open_form_dialog};
use crate::content::Content;
use crate::host::{Ask, OfServer, ScheduledState, ServerId, TaskChoices, TaskProject};

/// The app's side of the section.
#[derive(Default)]
struct Fake {
    /// The server each call went to.
    sent: Vec<&'static str>,
    /// The threads the settings were left for.
    opened: Vec<ThreadId>,
}

impl Global for Fake {}

/// What `server` offers, which each has its own of.
fn offered(server: &'static str) -> OfServer {
    let project = ProjectId(testing::PROJECT.into());
    let asks = Sends::heard_by(move |ask, cx| match ask {
        Ask::Call(..) | Ask::FindBase(..) => cx.global_mut::<Fake>().sent.push(server),
        Ask::OpenThread(thread) => cx.global_mut::<Fake>().opened.push(thread),
    });
    OfServer {
        id: Some(ServerId {
            address: format!("ws://{server}"),
            environment: Some(server.into()),
        }),
        choices: TaskChoices {
            connected: true,
            defaults: [(project.clone(), testing::models()[0].selection())].into(),
            projects: vec![TaskProject {
                id: project,
                title: server.into(),
                root: format!("/{server}"),
            }],
            models: testing::models(),
        },
        latest_runs: [(first_task().id, ThreadId("thread-1".into()))].into(),
        asks,
    }
}

struct Shown<'a> {
    content: Entity<Content>,
    cx: &'a mut VisualTestContext,
}

impl<'a> Shown<'a> {
    /// The section on the tasks of `home`.
    fn new(cx: &'a mut TestAppContext) -> Self {
        let content = cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(Fake::default());
            let list = testing::task_list(Timestamp::now());
            cx.new(|cx| {
                let mut content = Content::new(|choice, _, _| choice.selection());
                content.show_tasks(Some(ScheduledState::Loaded(list)), cx);
                content.show_server(Some(offered("home")), cx);
                content
            })
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let section = cx.new(|cx| ScheduledTasksView::new(content.clone(), cx));
            Root::new(section, window, cx)
        });
        Self { content, cx }
    }

    fn activate(&mut self, server: &'static str) {
        self.cx.update(|window, cx| {
            self.content.update(cx, |content, cx| {
                content.show_server(Some(offered(server)), cx);
            });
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
            let content = self.content.clone();
            let form = cx.new(|cx| TaskForm::new(task, None, content, window, cx));
            open_form_dialog(form.clone(), window, cx);
            form
        });
        self.cx.run_until_parked();
        self.sent();
        form
    }

    /// The server each call went to since this was asked last.
    fn sent(&mut self) -> Vec<&'static str> {
        self.cx
            .update(|_, cx| std::mem::take(&mut cx.global_mut::<Fake>().sent))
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
