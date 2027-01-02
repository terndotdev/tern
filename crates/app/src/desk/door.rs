//! The one way into the window for a task.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use tern_ui::Sends;

use super::*;

#[cfg(test)]
mod tests;

/// How often a task looks whether the window is free. A window is rarely busy
/// when a task comes, and then for as long as a system dialog is open.
const LOOK_AGAIN: Duration = Duration::from_millis(1);

/// Lets a task reach the window once nothing else updates it, so what it brings
/// is not lost, and ends it once the window has closed or tern quits.
///
/// The desk is updated within its window. Code that is reached from here
/// cannot update the window by its handle: that fails without a word, and has to
/// be deferred.
#[derive(Clone)]
pub(super) struct Door {
    window: AnyWindowHandle,
    /// A busy window and a closed one answer alike, so this is what tells them
    /// apart.
    closed: Rc<Cell<bool>>,
    _ends: Rc<[Subscription; 2]>,
}

impl Door {
    pub(super) fn new(window: &Window, cx: &App) -> Self {
        let window = window.window_handle();
        let closed = Rc::new(Cell::new(false));
        let ends = [
            cx.on_window_closed({
                let closed = closed.clone();
                move |_, id| {
                    if id == window.window_id() {
                        closed.set(true);
                    }
                }
            }),
            cx.on_app_quit({
                let closed = closed.clone();
                move |_| {
                    closed.set(true);
                    std::future::ready(())
                }
            }),
        ];
        Self {
            window,
            closed,
            _ends: Rc::new(ends),
        }
    }

    /// The window itself, for a dialog that opens or ends apart from the desk.
    pub(super) fn window(&self) -> AnyWindowHandle {
        self.window
    }

    /// [`Desk::sending`], also for what is made before the desk is.
    pub(super) fn sending<T: 'static, I: 'static>(
        &self,
        wrap: impl Fn(T) -> I + Send + Sync + 'static,
        take: fn(&mut Desk, I, &mut Window, &mut Context<Desk>),
        cx: &Context<Desk>,
    ) -> Sends<T> {
        Sends::new(Self::desk(cx), self.window, wrap, take)
    }

    /// The same for a view whose tasks ask too. What it sends needs no window, so it is not
    /// lost while that is busy.
    pub(super) fn telling<T: 'static, I: 'static>(
        &self,
        wrap: impl Fn(T) -> I + Send + Sync + 'static,
        take: fn(&mut Desk, I, &mut Context<Desk>),
        cx: &Context<Desk>,
    ) -> Sends<T> {
        let desk = Self::desk(cx);
        Sends::heard_by(move |ask, cx| {
            let (asked, desk) = (wrap(ask), desk.clone());
            cx.defer(move |cx| {
                // It may have gone in the meantime.
                let _ = desk.update(cx, |this, cx| take(this, asked, cx));
            });
        })
    }

    fn desk(cx: &Context<Desk>) -> WeakEntity<Desk> {
        #[expect(
            clippy::disallowed_methods,
            reason = "it is used once the update that sends is over"
        )]
        cx.weak_entity()
    }

    /// Runs `take` on the desk once the window is free. `None` once it is
    /// gone.
    pub(super) async fn enter<R>(
        &self,
        this: &WeakEntity<Desk>,
        cx: &mut AsyncApp,
        take: impl FnOnce(&mut Desk, &mut Context<Desk>) -> R,
    ) -> Option<R> {
        let mut take = Some(take);
        loop {
            #[expect(
                clippy::disallowed_methods,
                reason = "a task runs outside every update"
            )]
            let entered = self.window.update(cx, |_, _, cx| {
                let take = take.take()?;
                this.update(cx, take).ok()
            });
            match entered {
                Ok(taken) => return taken,
                Err(_) if self.closed.get() || this.upgrade().is_none() => return None,
                Err(_) => cx.background_executor().timer(LOOK_AGAIN).await,
            }
        }
    }
}
