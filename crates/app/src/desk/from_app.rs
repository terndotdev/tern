//! What comes to the window from outside of every view: from the app's menu and its
//! shortcuts, from a clicked notification or a toast, and as tern is to end. It is sent and
//! reads nothing of the window.

use tern_notifications_view::notify::Click;
use tern_ui::Sends;

use super::*;
use crate::state::Leave;

pub enum FromApp {
    /// Shows the settings, unless they already show.
    OpenSettings,
    /// Shows the scheduled tasks in the settings, with the form for a new one when `new` says
    /// so.
    OpenScheduledTasks {
        new: bool,
    },
    /// Find was asked for. The window normally sees that on the focus path, and an open page
    /// can still take it after a control that had the focus leaves the tree.
    Find,
    Clicked(Click),
    /// The button of the toast about this was pressed.
    Toast(String),
    Leave(Leave),
}

/// What reaches `workspace`, which is in `window`, once the update that sends is over: an
/// action is heard while its window is borrowed.
pub fn hears(workspace: &Entity<Workspace>, window: AnyWindowHandle) -> Sends<FromApp> {
    let workspace = workspace.downgrade();
    Sends::heard_by(move |ask, cx| {
        let workspace = workspace.clone();
        cx.defer(move |cx| hear(ask, &workspace, window, cx));
    })
}

fn hear(ask: FromApp, workspace: &WeakEntity<Workspace>, window: AnyWindowHandle, cx: &mut App) {
    let Some(workspace) = workspace.upgrade() else {
        if let FromApp::Leave(why) = ask {
            file_saves::leave_without_window(why, cx);
        }
        return;
    };
    match ask {
        FromApp::OpenSettings => within(&workspace, window, cx, Workspace::open_settings),
        FromApp::OpenScheduledTasks { new } => {
            within(&workspace, window, cx, |this, window, cx| {
                this.open_scheduled_tasks(new, window, cx);
            });
        }
        FromApp::Find => {
            if cx.active_window() == Some(window) {
                within(&workspace, window, cx, |this, window, cx| {
                    let contexts = window.context_stack();
                    let mut contexts = contexts.iter();
                    if !contexts.any(|context| context.contains(CONTEXT)) {
                        this.find_on_open_page(window, cx);
                    }
                });
            }
        }
        FromApp::Toast(key) => within(&workspace, window, cx, |this, window, cx| {
            this.open_toast(&key, window, cx);
        }),
        FromApp::Clicked(click) => open_clicked(&click, &workspace, window, cx),
        FromApp::Leave(why) => workspace.update(cx, |this, cx| this.leave(why, cx)),
    }
}

/// Runs `take` in the window, if nothing else updates that.
fn within(
    workspace: &Entity<Workspace>,
    window: AnyWindowHandle,
    cx: &mut App,
    take: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>),
) {
    #[expect(
        clippy::disallowed_methods,
        reason = "deferred until the window's own update is over"
    )]
    let _ = window.update(cx, |_, window, cx| {
        workspace.update(cx, |this, cx| take(this, window, cx));
    });
}

/// Brings tern forward on what a clicked notification is about.
fn open_clicked(
    click: &Click,
    workspace: &Entity<Workspace>,
    window: AnyWindowHandle,
    cx: &mut App,
) {
    let open = |cx: &mut App| workspace.update(cx, |this, cx| this.open_notified(&click.key, cx));
    // Linux and Windows invalidate dismissed banners. Resolve the click
    // before focusing the window, since focus can retire the visible alert.
    let open_before_focus = cfg!(any(target_os = "linux", windows));
    if open_before_focus && (!click.is_current() || !open(cx)) {
        return;
    }
    cx.activate(true);
    #[expect(
        clippy::disallowed_methods,
        reason = "deferred until the window's own update is over"
    )]
    let _ = window.update(cx, |_, window, _| click.activate(window));
    if !open_before_focus {
        open(cx);
    }
}
