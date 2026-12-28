//! The right-click menus of runs, of the threads their steps work in, of
//! coordinators, and of the library's workflows and the schedules. They read as
//! a thread's menu in the sidebar does, and have what the buttons of the same
//! have, under the same names and as ready.
//!
//! Each is made as it opens, from what there is then, and acts on what it was
//! opened on, whatever is open on the page by the time an item is picked.

use std::path::Path;
use std::rc::Rc;

use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_core::menus::thread_folder;
use tern_protocol::ids::{ThreadId, WorkflowRunId, WorkflowTriggerId};
use tern_protocol::thread_links::ThreadLink;
use tern_protocol::workflow::{WorkflowStartKind, WorkflowThread};
use tern_scheduled::workflows::names::thread_title;
use tern_scheduled::workflows::sidebar::StepThread;
use tern_scheduled::workflows::state::library::Entry;

use super::launcher::{self, Purpose};
use super::{Go, Host, edits, environment_of, library, names, question, schedules};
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

fn item(label: &'static str, does: &Press) -> PopupMenuItem {
    PopupMenuItem::new(label).on_click(press(does))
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
    let act = |label, ready: bool, act: fn(&dyn Host, &WorkflowRunId, &mut App)| {
        let (app, id) = (app.clone(), id.clone());
        let item = PopupMenuItem::new(label).disabled(!ready);
        item.on_click(move |_, _, cx| act(&*app, &id, cx))
    };
    let about = run.subject.and_then(|subject| {
        let label = (text.subject_link)(&subject.kind);
        Some((label, subject.url?))
    });
    let pin = edits.pin.map(|(pinned, ready)| {
        let (app, id) = (app.clone(), id.clone());
        let label = if pinned { text.unpin } else { text.pin };
        let item = PopupMenuItem::new(label).disabled(!ready);
        item.on_click(move |_, _, cx| app.pin(&id, !pinned, cx))
    });
    // One that ended tells of nothing any more.
    let mute = course.cancel.map(|_| {
        let (muted, app, id) = (app.is_muted(&id, cx), app.clone(), id.clone());
        let item = PopupMenuItem::new(text.mute).checked(muted);
        item.on_click(move |_, _, cx| app.toggle_mute(&id, cx))
    });
    let asks = |label, ready: bool, ask: Ask| {
        let (app, id) = (app.clone(), id.clone());
        let item = PopupMenuItem::new(label).disabled(!ready);
        item.on_click(move |_, window, cx| ask(app.clone(), id.clone(), window, cx))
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
    menu.item(item(text.open, open))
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
    menu.item(item(text.open_thread, open))
        .item(item(text.show_in_run, show))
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
    let (app, id) = (app.clone(), id.clone());
    let thread = PopupMenuItem::new(text.open_thread).on_click(move |_, window, cx| {
        let thread = WorkflowThread {
            thread_id: id.clone(),
            environment_id: None,
        };
        app.open_thread(thread, window, cx)
    });
    menu.item(item(text.open, open))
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
    let start = library::starts(&**app, workflow, WorkflowStartKind::Manual, cx);
    let start = start.map(|ready| {
        let (app, pane) = (app.clone(), pane.clone());
        let (workflow, title) = (workflow.to_owned(), SharedString::from(title.clone()));
        let start = PopupMenuItem::new(library::text::t(cx).start).disabled(!ready);
        start.on_click(move |_, window, cx| {
            let (app, pane) = (app.clone(), pane.clone());
            let (workflow, title) = (workflow.clone(), title.clone());
            launcher::open(app, workflow, title, Purpose::Start, pane, window, cx);
        })
    });
    menu.item(item(text.open, open))
        .when_some(start, PopupMenu::item)
        .separator()
        .item(copy(text.copy_name, name.clone()))
        .when_some(delete, |menu, ready| {
            let app = app.clone();
            let delete = PopupMenuItem::new(text.delete).disabled(!ready);
            menu.separator().item(delete.on_click(move |_, window, cx| {
                library::confirm_delete(app.clone(), name.clone(), title.clone(), window, cx)
            }))
        })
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
    let edit = schedules::can_edit(&trigger).then(|| {
        let (app, pane, trigger) = (app.clone(), pane.clone(), trigger.clone());
        let edit = PopupMenuItem::new(schedules::text::t(cx).edit).disabled(!ready);
        edit.on_click(move |_, window, cx| {
            schedules::edit(app.clone(), trigger.clone(), pane.clone(), window, cx)
        })
    });
    let on = !trigger.enabled;
    let label = if on { text.turn_on } else { text.turn_off };
    let switch = PopupMenuItem::new(label).disabled(!ready).on_click({
        let (app, id) = (app.clone(), id.clone());
        move |_, _, cx| app.switch_schedule(&id, on, cx)
    });
    let app = app.clone();
    let delete = PopupMenuItem::new(text.delete).disabled(!ready);
    let delete = delete.on_click(move |_, window, cx| {
        schedules::confirm_delete(app.clone(), &trigger, window, cx)
    });
    menu.item(item(text.open, open))
        .when_some(edit, PopupMenu::item)
        .item(switch)
        .separator()
        .item(delete)
}
