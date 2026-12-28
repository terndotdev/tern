//! GPUI owns the Wayland window and its input serials. WebKit uses GTK's
//! default display for both selections, even for a view on a private seat.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use gpui_kit::{App, ClipboardItem, Div, InteractiveElement, Window};
use gtk::gdk;
use gtk::prelude::*;
use tokio::sync::{Mutex, oneshot};
use webkit6::prelude::WebViewExt;

use super::page::Surface;
use crate::panel::{PageCopy, PagePaste};

thread_local! {
    static REQUEST: Cell<u64> = const { Cell::new(0) };
    static FOCUSED: RefCell<Weak<Surface>> = const { RefCell::new(Weak::new()) };
}

pub(super) fn for_tab() -> Option<gdk::Clipboard> {
    let display = gdk::Display::default()?;
    (display.type_().name() == "GdkWaylandDisplay").then(|| display.clipboard())
}

/// Connect before WebKit first uses PRIMARY. A clipboard manager taking
/// ownership of the selection would otherwise tell WebKit to collapse the
/// range, even in the middle of the same drag. Leave the desktop's new
/// owner and the regular clipboard alone.
pub(super) fn init() {
    thread_local! { static INSTALLED: Cell<bool> = const { Cell::new(false) }; }
    let Some(clipboard) = for_tab() else { return };
    if INSTALLED.replace(true) {
        return;
    }
    clipboard
        .display()
        .primary_clipboard()
        .connect_notify_local(Some("local"), move |primary, _| {
            if !primary.is_local()
                && let Some(tab) = FOCUSED.with(|active| active.borrow().upgrade())
                && tab.visible()
                && tab.focused()
            {
                primary.stop_signal_emission_by_name("notify::local");
            }
        });
}

pub(super) fn bind(page: Div, surface: Weak<Surface>) -> Div {
    if !surface.upgrade().is_some_and(|s| s.clipboard.is_some()) {
        return page;
    }
    fn action<A>(
        surface: Weak<Surface>,
        command: &'static str,
    ) -> impl Fn(&A, &mut Window, &mut App) {
        move |_, _, cx| {
            if let Some(tab) = surface.upgrade().filter(|tab| tab.visible()) {
                edit(&tab, command, cx);
            }
        }
    }
    page.on_action(action::<PageCopy>(surface.clone(), "Copy"))
        .on_action(action::<PagePaste>(surface.clone(), "Paste"))
        .on_mouse_down_out(move |_, _, _| {
            if let Some(tab) = surface.upgrade() {
                blur(&tab);
            }
        })
}

pub(super) fn cancel() {
    REQUEST.set(REQUEST.get().wrapping_add(1));
}

pub(super) fn blur(surface: &Rc<Surface>) {
    if FOCUSED.with(|active| active.borrow().ptr_eq(&Rc::downgrade(surface))) {
        cancel();
        FOCUSED.set(Weak::new());
    }
}

pub(super) fn focus(surface: &Rc<Surface>, focused: bool) {
    if focused {
        FOCUSED.set(Rc::downgrade(surface));
    } else {
        blur(surface);
    }
}

pub(super) fn edit(surface: &Rc<Surface>, command: &'static str, cx: &mut App) {
    if let Some(clipboard) = &surface.clipboard {
        cancel();
        match command {
            "Copy"
                if surface
                    .view
                    .editor_state()
                    .is_some_and(|state| state.is_copy_available()) =>
            {
                focus(surface, true);
                copy(surface, clipboard.clone(), cx);
                return;
            }
            "Paste" => {
                // Preserve native Paste whenever GTK has an offer. On Wayland the
                // desktop sends it only to the client with keyboard focus (GPUI).
                if clipboard.formats().mime_types().is_empty()
                    && surface
                        .view
                        .editor_state()
                        .is_some_and(|state| state.is_paste_available())
                    && let Some(text) = cx.read_from_clipboard().and_then(|item| item.text())
                    && !text.contains('\0')
                {
                    surface
                        .view
                        .execute_editing_command_with_argument("InsertText", &text);
                    return;
                }
            }
            _ => {}
        }
    }
    surface.view.execute_editing_command(command);
}

/// Let WebKit run the page's copy handler and produce the actual selection,
/// including in frames and form controls. Forward only this command's local
/// result through the window that received the keyboard or pointer press.
fn copy(surface: &Rc<Surface>, clipboard: gdk::Clipboard, cx: &mut App) {
    // GDK reports an offer on the display, without the originating view.
    // Never listen for a second edit while WebKit is still handling the first.
    static EDIT: Mutex<()> = Mutex::const_new(());
    let tab = Rc::downgrade(surface);
    let request = REQUEST.get();
    cx.spawn(async move |cx| {
        let edit = tokio::select! {
            edit = EDIT.lock() => edit,
            () = cx.background_executor().timer(Duration::from_secs(2)) => return,
        };
        let Some(surface) = tab
            .upgrade()
            .filter(|s| s.visible() && request == REQUEST.get())
        else {
            return;
        };
        let (send, receive) = oneshot::channel();
        let pending = Rc::new(Cell::new(Some(send)));
        let offered = pending.clone();
        let changed = clipboard.connect_changed(move |clipboard| {
            if clipboard.is_local()
                && request == REQUEST.get()
                && let Some(send) = offered.take()
            {
                clipboard.read_text_async(gtk::gio::Cancellable::NONE, move |result| {
                    let _ = send.send(result);
                });
            }
        });
        surface.view.execute_editing_command("Copy");
        // Queue a round trip behind the edit. If the page cancelled copy there
        // is no offer and the next local clipboard change belongs to someone else.
        surface
            .view
            .can_execute_editing_command("Copy", gtk::gio::Cancellable::NONE, move |_| {
                pending.take();
                // A slow page may outlast our read timeout. Its late offer must
                // not reach a listener for a newer copy, even in another tab.
                drop(edit);
            });
        drop(surface);
        let text = tokio::select! {
            result = receive => result.ok().and_then(Result::ok).flatten(),
            () = cx.background_executor().timer(Duration::from_secs(1)) => None,
        };
        clipboard.disconnect(changed);
        if request == REQUEST.get()
            && let Some(text) = text
            && tab.upgrade().is_some_and(|tab| tab.visible())
            && FOCUSED.with(|active| active.borrow().ptr_eq(&tab))
        {
            cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(text.into())));
        }
    })
    .detach();
}
