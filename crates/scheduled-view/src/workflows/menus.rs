//! The right-click menus of runs, of the threads their steps work in, of
//! coordinators, and of the library's workflows and the schedules. They read as
//! a thread's menu in the sidebar does, and have what the buttons of the same
//! have, under the same names and as ready.
//!
//! Each is made as it opens, from what there is then, and acts on what it was
//! opened on, whatever is open on the page by the time an item is picked. Once
//! another server is on screen, only what copies or shows a folder does anything.

use std::path::Path;
use std::rc::Rc;

use gpui_kit::component::h_flex;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_core::menus::thread_folder;
use tern_protocol::ids::{ProjectId, ThreadId, WorkflowRunId, WorkflowTriggerId};
use tern_protocol::thread_links::ThreadLink;
use tern_protocol::workflow::{WorkflowStartKind, WorkflowThread};
use tern_scheduled::workflows::names::thread_title;
use tern_scheduled::workflows::sidebar::StepThread;
use tern_scheduled::workflows::state::library::{DefinitionState, Entry};

use super::launcher::{self, Purpose};
use super::{
    Go, Host, ShownServer, edits, environment_of, library, marks, names, question, schedules,
};
use crate::thread_panel::WorkflowsHost;
use text::t;

mod text;

/// What a click on a row does, which its menu does too.
pub(crate) type Press = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// `press` for the row itself.
pub(crate) fn press(
    press: &Press,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static + use<> {
    let press = press.clone();
    move |event, window, cx| press(event, window, cx)
}

/// `does`, but nothing once another server than `server` is on screen.
pub(crate) fn only_on<F: Fn(&ClickEvent, &mut Window, &mut App) + 'static>(
    server: &ShownServer,
    does: F,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static + use<F> {
    let server = server.clone();
    move |event, window, cx| {
        if server.is_shown(cx) {
            does(event, window, cx);
        }
    }
}

/// An item about something of `server`, the one its menu opened on.
fn item(
    label: &'static str,
    server: &ShownServer,
    does: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> PopupMenuItem {
    PopupMenuItem::new(label).on_click(only_on(server, does))
}

/// An item that copies `text`.
fn copy(label: &'static str, text: impl Into<String>) -> PopupMenuItem {
    let text = text.into();
    PopupMenuItem::new(label).on_click(move |_, _, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
    })
}

/// The menu of `run`, which `open` opens.
pub(crate) fn of_run(
    menu: PopupMenu,
    app: &Rc<dyn Host>,
    run: &WorkflowRunId,
    open: &Press,
    window: &mut Window,
    cx: &mut App,
) -> PopupMenu {
    let workflows = app.workflows(cx);
    let found = workflows.and_then(|it| {
        let (course, edits) = (question::course(it, run), edits::edits(it, run));
        Some((course, edits, it.run(run)?.clone()))
    });
    // It can have gone since its row was drawn.
    let Some((course, edits, run)) = found else {
        return menu;
    };
    let (text, buttons) = (t(cx), question::text::t(cx));
    let title = names(&run.workflow, cx).title(&run).to_owned();
    let id = run.run_id;
    let server = ShownServer::now(app, cx);
    let act = |label, ready: bool, act: fn(&dyn Host, &WorkflowRunId, &mut App)| {
        let (app, id) = (app.clone(), id.clone());
        item(label, &server, move |_, _, cx| act(&*app, &id, cx)).disabled(!ready)
    };
    let about = run.subject.and_then(|subject| {
        let label = (text.subject_link)(&subject.kind);
        Some((label, subject.url?))
    });
    let pin = edits.pin.map(|(pinned, ready)| {
        let (app, id) = (app.clone(), id.clone());
        let label = if pinned { text.unpin } else { text.pin };
        item(label, &server, move |_, _, cx| app.pin(&id, !pinned, cx)).disabled(!ready)
    });
    // One that ended tells of nothing any more.
    let mute = course.cancel.map(|_| {
        let (muted, app, id) = (app.is_muted(&id, cx), app.clone(), id.clone());
        item(text.mute, &server, move |_, _, cx| app.toggle_mute(&id, cx)).checked(muted)
    });
    let asks = |label, ready: bool, ask: Ask| {
        let (app, id) = (app.clone(), id.clone());
        let ask = move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
            ask(app.clone(), id.clone(), window, cx)
        };
        item(label, &server, ask).disabled(!ready)
    };
    let rename = edits.rename;
    let rename = rename.map(|ready| asks(text.rename, ready, edits::rename));
    let cancel = course.cancel;
    let cancel = cancel.map(|ready| asks(text.cancel_run, ready, question::confirm_cancel));
    let delete = edits.delete;
    let delete = delete.map(|ready| asks(text.delete, ready, edits::confirm_delete));
    let copied = id.clone();
    let copies = PopupMenu::build(window, cx, move |menu, _, _| {
        menu.item(copy(text.title, title))
            .item(copy(text.run_id, copied.0))
            .when_some(about, |menu, (label, url)| menu.item(copy(label, url)))
    });
    menu.item(item(text.open, &server, press(open)))
        .when_some(course.pause, |menu, ready| {
            menu.item(act(buttons.pause_run, ready, |app, run, cx| {
                app.pause(run, cx)
            }))
        })
        .when_some(course.resume, |menu, ready| {
            menu.item(act(buttons.resume, ready, |app, run, cx| {
                app.resume(run, cx)
            }))
        })
        .when_some(pin, PopupMenu::item)
        .when_some(mute, PopupMenu::item)
        .separator()
        .item(PopupMenuItem::submenu(text.copy, copies))
        .when_some(rename, |menu, rename| menu.separator().item(rename))
        .when_some(cancel.or(delete), |menu, end| menu.separator().item(end))
}

/// What asks about a run before anything is done.
type Ask = fn(Rc<dyn Host>, WorkflowRunId, &mut Window, &mut App);

/// What opens the thread of `row`, and what shows it as the step of its run, for
/// the lists of such threads outside the page.
pub(crate) fn presses<H: WorkflowsHost>(row: &StepThread<'_>, cx: &Context<H>) -> [Press; 2] {
    let (id, step) = (row.thread.id.clone(), row.thread.workflow_run.clone());
    let open = cx.listener(move |host: &mut H, _: &ClickEvent, window, cx| {
        host.show_step_thread(id.clone(), window, cx)
    });
    let show = cx.listener(move |host: &mut H, _: &ClickEvent, window, cx| {
        // A thread is in such a list only for the step it says.
        if let Some(step) = step.clone() {
            host.show_workflow_step(step, window, cx)
        }
    });
    [Rc::new(open), Rc::new(show)]
}

/// The menu of the `thread` that a step works in, which `open` opens and `show`
/// shows as the step of its run. One that the server does not list, as when it
/// was archived, goes by the `name` of the step.
pub(crate) fn of_thread(
    menu: PopupMenu,
    app: &Rc<dyn Host>,
    thread: &WorkflowThread,
    name: &str,
    [open, show]: &[Press; 2],
    window: &mut Window,
    cx: &mut App,
) -> PopupMenu {
    let text = t(cx);
    let shell = app.shell(cx);
    let listed = shell.and_then(|shell| {
        let mut threads = shell.threads.iter();
        let listed = threads.find(|listed| listed.id == thread.thread_id)?;
        let title = thread_title(listed, tern_ui::text::locale(cx));
        let folder = thread_folder(listed, &shell.projects).map(str::to_owned);
        Some((title.into_owned(), folder))
    });
    let (title, folder) = listed.unwrap_or_else(|| (name.to_owned(), None));
    let environment = thread.environment_id.clone();
    let environment = environment.or_else(|| environment_of(&**app, cx));
    let revealed = folder.clone().filter(|_| app.is_local(cx));
    let copies = copies(&thread.thread_id, environment, &title, folder, window, cx);
    let server = ShownServer::now(app, cx);
    menu.item(item(text.open_thread, &server, press(open)))
        .item(item(text.show_in_run, &server, press(show)))
        .separator()
        .item(copies)
        .when_some(revealed, |menu, folder| {
            let reveal = PopupMenuItem::new(text.reveal);
            menu.item(reveal.on_click(move |_, _, cx| cx.reveal_path(Path::new(&folder))))
        })
}

/// The menu of the coordinator `id`, which goes by `title` and which `open`
/// opens.
pub(super) fn of_coordinator(
    menu: PopupMenu,
    app: &Rc<dyn Host>,
    (id, title): (&ThreadId, &str),
    open: &Press,
    window: &mut Window,
    cx: &mut App,
) -> PopupMenu {
    let text = t(cx);
    let copies = copies(id, environment_of(&**app, cx), title, None, window, cx);
    let server = ShownServer::now(app, cx);
    let (app, id) = (app.clone(), id.clone());
    let thread = item(text.open_thread, &server, move |_, window, cx| {
        let thread = WorkflowThread {
            thread_id: id.clone(),
            environment_id: None,
        };
        app.open_thread(thread, window, cx)
    });
    menu.item(item(text.open, &server, press(open)))
        .item(thread)
        .separator()
        .item(copies)
}

/// What there is to copy of a `thread` that goes by `title`.
fn copies(
    thread: &ThreadId,
    environment: Option<String>,
    title: &str,
    folder: Option<String>,
    window: &mut Window,
    cx: &mut App,
) -> PopupMenuItem {
    let text = t(cx);
    let link = ThreadLink {
        environment,
        thread: thread.clone(),
    };
    let (markdown, id) = (link.markdown(title), link.thread.0);
    let copies = PopupMenu::build(window, cx, move |menu, _, _| {
        menu.item(copy(text.thread_link, markdown))
            .item(copy(text.thread_id, id))
            .when_some(folder, |menu, folder| {
                menu.item(copy(text.folder_path, folder))
            })
    });
    PopupMenuItem::submenu(text.copy, copies)
}

/// The menu of `workflow` in the library, which `open` opens. A run it starts
/// opens from `pane`.
pub(super) fn of_workflow<P: EventEmitter<Go>>(
    menu: PopupMenu,
    app: &Rc<dyn Host>,
    workflow: &str,
    open: &Press,
    pane: &WeakEntity<P>,
    cx: &App,
) -> PopupMenu {
    let text = t(cx);
    let found = app.workflows(cx).and_then(|workflows| {
        let entry = workflows.entry(workflow)?;
        let (title, name) = (library::title(&entry, cx), library::name(&entry));
        let own = matches!(entry, Entry::Definition(_));
        let delete = own.then(|| library::can_delete(workflows, name));
        Some((title, name.to_owned(), delete))
    });
    // It can have gone since its row was drawn.
    let Some((title, name, delete)) = found else {
        return menu;
    };
    let server = ShownServer::now(app, cx);
    let start = library::starts(&**app, workflow, WorkflowStartKind::Manual, cx);
    let start = start.map(|ready| {
        let (app, pane) = (app.clone(), pane.clone());
        let (workflow, title) = (workflow.to_owned(), SharedString::from(title.clone()));
        let start = move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
            let (app, pane) = (app.clone(), pane.clone());
            let (workflow, title) = (workflow.clone(), title.clone());
            launcher::open(app, workflow, title, Purpose::Start(None), pane, window, cx);
        };
        item(library::text::t(cx).start, &server, start).disabled(!ready)
    });
    menu.item(item(text.open, &server, press(open)))
        .when_some(start, PopupMenu::item)
        .separator()
        .item(copy(text.copy_name, name.clone()))
        .when_some(delete, |menu, ready| {
            let app = app.clone();
            let delete = item(text.delete, &server, move |_, window, cx| {
                library::confirm_delete(app.clone(), name.clone(), title.clone(), window, cx)
            });
            menu.separator().item(delete.disabled(!ready))
        })
}

/// The menu of what there is to start, in `project` at first. One that waits for
/// its approval opens in the library, where the last item leads too. What is
/// started opens from `pane`.
pub(super) fn to_start<P: EventEmitter<Go>>(
    menu: PopupMenu,
    app: &Rc<dyn Host>,
    project: Option<&ProjectId>,
    pane: &WeakEntity<P>,
    cx: &App,
) -> PopupMenu {
    let Some(workflows) = app.workflows(cx) else {
        return menu;
    };
    let text = library::text::t(cx);
    let server = ShownServer::now(app, cx);
    let leads = |to: Go| {
        let pane = pane.clone();
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            // The page can have gone.
            let _ = pane.update(cx, |_, cx| cx.emit(to.clone()));
        }
    };
    let choice = |entry: &Entry| {
        let workflow = entry.workflow().to_owned();
        let title = SharedString::from(library::title(entry, cx));
        let ready = library::starts(&**app, &workflow, WorkflowStartKind::Manual, cx);
        let Some(ready) = ready else {
            let Entry::Definition(definition) = entry else {
                return None;
            };
            // Only its approval is left, or what is wrong with it to read.
            let state = DefinitionState::of(definition);
            if state == DefinitionState::Approved {
                return None;
            }
            let (word, color) = ((text.state)(state), marks::definition_color(state, cx));
            let row = move |_: &mut Window, _: &mut App| {
                h_flex()
                    .w_full()
                    .gap_4()
                    .justify_between()
                    .child(title.clone())
                    .child(div().text_xs().text_color(color).child(word))
            };
            let item = PopupMenuItem::element(row);
            return Some(item.on_click(only_on(&server, leads(Go::Workflow(workflow)))));
        };
        let (app, pane, project) = (app.clone(), pane.clone(), project.cloned());
        let start = {
            let title = title.clone();
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                let (app, pane) = (app.clone(), pane.clone());
                let (workflow, title) = (workflow.clone(), title.clone());
                let purpose = Purpose::Start(project.clone());
                launcher::open(app, workflow, title, purpose, pane, window, cx);
            }
        };
        let item = PopupMenuItem::new(title).on_click(only_on(&server, start));
        Some(item.disabled(!ready))
    };
    let entries = workflows.entries();
    let (own, built_in): (Vec<_>, Vec<_>) = entries
        .iter()
        .partition(|entry| matches!(entry, Entry::Definition(_)));
    let menu = [(text.yours, own), (text.built_in, built_in)]
        .into_iter()
        .fold(menu, |menu, (name, entries)| {
            let items: Vec<_> = entries.into_iter().filter_map(choice).collect();
            if items.is_empty() {
                return menu;
            }
            let menu = items.into_iter().fold(menu.label(name), PopupMenu::item);
            menu.separator()
        });
    menu.item(item(t(cx).manage, &server, leads(Go::Library)))
}

/// The menu of the schedule `id`, which `open` opens. What it is saved as opens
/// from `pane`.
pub(super) fn of_schedule<P: EventEmitter<Go>>(
    menu: PopupMenu,
    app: &Rc<dyn Host>,
    id: &WorkflowTriggerId,
    open: &Press,
    pane: &WeakEntity<P>,
    cx: &App,
) -> PopupMenu {
    let text = t(cx);
    let found = app
        .workflows(cx)
        .and_then(|it| Some((it.trigger(id)?.clone(), schedules::is_ready(it, id))));
    // It can have gone since its row was drawn.
    let Some((trigger, ready)) = found else {
        return menu;
    };
    let server = ShownServer::now(app, cx);
    let edit = schedules::can_edit(&trigger).then(|| {
        let (app, pane, trigger) = (app.clone(), pane.clone(), trigger.clone());
        let edit = move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
            schedules::edit(app.clone(), trigger.clone(), pane.clone(), window, cx)
        };
        item(schedules::text::t(cx).edit, &server, edit).disabled(!ready)
    });
    let on = !trigger.enabled;
    let label = if on { text.turn_on } else { text.turn_off };
    let switch = item(label, &server, {
        let (app, id) = (app.clone(), id.clone());
        move |_, _, cx| app.switch_schedule(&id, on, cx)
    });
    let app = app.clone();
    let delete = item(text.delete, &server, move |_, window, cx| {
        schedules::confirm_delete(app.clone(), &trigger, window, cx)
    });
    menu.item(item(text.open, &server, press(open)))
        .when_some(edit, PopupMenu::item)
        .item(switch.disabled(!ready))
        .separator()
        .item(delete.disabled(!ready))
}
