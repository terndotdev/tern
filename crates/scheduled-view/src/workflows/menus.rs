//! The right-click menus of runs and of the threads their steps work in. They
//! read as a thread's menu in the sidebar does, and have what the buttons of the
//! same have, under the same names and as ready.
//!
//! Each is made as it opens, from what there is then, and acts on what it was
//! opened on, whatever is open on the page by the time an item is picked.

use std::path::Path;
use std::rc::Rc;

use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_core::menus::thread_folder;
use tern_protocol::ids::{ThreadId, WorkflowRunId};
use tern_protocol::thread_links::ThreadLink;
use tern_protocol::workflow::WorkflowThread;
use tern_scheduled::workflows::names::thread_title;
use tern_scheduled::workflows::sidebar::StepThread;

use super::{Host, environment_of, names, question};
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
    let found = workflows.and_then(|it| Some((question::course(it, run), it.run(run)?.clone())));
    // It can have gone since its row was drawn.
    let Some((course, run)) = found else {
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
        .separator()
        .item(PopupMenuItem::submenu(text.copy, copies))
        .when_some(course.cancel, |menu, ready| {
            let (app, id) = (app.clone(), id.clone());
            let cancel = PopupMenuItem::new(text.cancel_run).disabled(!ready);
            menu.separator().item(cancel.on_click(move |_, window, cx| {
                question::confirm_cancel(app.clone(), id.clone(), window, cx)
            }))
        })
}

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
