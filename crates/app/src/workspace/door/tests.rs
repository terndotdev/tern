//! What a task brings while the window is busy, as with a system dialog open, is
//! there once it is free, and a task ends with the window.

use std::cell::Cell;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use gpui_kit::{Entity, TestAppContext, VisualTestContext};

use crate::workspace::Workspace;
use crate::workspace::test_support::{self, open_window};

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

type Entering = Pin<Box<dyn Future<Output = Option<()>>>>;

/// A task that comes to the window and sets `came` there, and that nothing runs
/// yet.
fn task(workspace: &Entity<Workspace>, came: &Rc<Cell<u32>>, cx: &VisualTestContext) -> Entering {
    let door = workspace.read_with(cx, |this, _| this.door.clone());
    let (workspace, came, mut cx) = (workspace.downgrade(), came.clone(), cx.to_async());
    Box::pin(async move {
        door.enter(&workspace, &mut cx, |_, _| came.set(came.get() + 1))
            .await
    })
}

fn poll(task: &mut Entering) -> Poll<Option<()>> {
    task.as_mut().poll(&mut Context::from_waker(Waker::noop()))
}

#[test]
fn what_comes_while_the_window_is_busy_is_taken_in_once_it_is_free() {
    run("busy_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn busy_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let came = Rc::new(Cell::new(0));
    let mut task = task(&workspace, &came, cx);
    // As a system dialog does, which runs tasks while what opened it goes on.
    cx.update(|_, _| assert_eq!(poll(&mut task), Poll::Pending));
    assert_eq!(came.get(), 0);
    let task = cx.foreground_executor().spawn(task);
    cx.executor().advance_clock(Duration::from_millis(1));
    cx.run_until_parked();
    assert_eq!(came.get(), 1);
    assert!(task.is_ready());
}

#[test]
fn a_task_ends_once_the_window_has_closed() {
    run("closed_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn closed_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let came = Rc::new(Cell::new(0));
    let (mut waits, mut late) = (task(&workspace, &came, cx), task(&workspace, &came, cx));
    cx.update(|window, _| {
        assert_eq!(poll(&mut waits), Poll::Pending);
        window.remove_window();
    });
    // Something else keeps the workspace, so only the door knows.
    assert_eq!(poll(&mut late), Poll::Ready(None));
    let waits = cx.foreground_executor().spawn(waits);
    cx.executor().advance_clock(Duration::from_millis(1));
    cx.run_until_parked();
    assert!(waits.is_ready());
    assert_eq!(came.get(), 0);
}
