use std::fmt;
use std::sync::Arc;

use gpui_kit::{AnyWindowHandle, App, Context, WeakEntity, Window};

/// Lets a view send a request without knowing which entity takes it. What draws Markdown
/// has to be `Send` and `Sync`, so this is.
pub struct Sends<T>(Arc<Take<T>>);

type Take<T> = dyn Fn(T, &mut App) + Send + Sync;

impl<T> Clone for Sends<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

/// What nobody hears, for a value that is not given its own yet.
impl<T: 'static> Default for Sends<T> {
    fn default() -> Self {
        Self::unheard()
    }
}

impl<T> fmt::Debug for Sends<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Sends")
    }
}

impl<T: 'static> Sends<T> {
    /// `wrap` identifies the target as the view sends. `take` runs after the
    /// current update, when the receiving entity can be borrowed again.
    pub fn new<D: 'static, I: 'static>(
        to: WeakEntity<D>,
        window: AnyWindowHandle,
        wrap: impl Fn(T) -> I + Send + Sync + 'static,
        take: fn(&mut D, I, &mut Window, &mut Context<D>),
    ) -> Self {
        Self(Arc::new(move |ask, cx| {
            let input = wrap(ask);
            let to = to.clone();
            cx.defer(move |cx| {
                // The window or its receiver may have closed in the meantime.
                let _ = window.update(cx, |_, window, cx| {
                    to.update(cx, |receiver, cx| take(receiver, input, window, cx))
                });
            });
        }))
    }

    /// Has `take` hear each at once, for a view that stands alone as in a test.
    pub fn heard_by(take: impl Fn(T, &mut App) + Send + Sync + 'static) -> Self {
        Self(Arc::new(take))
    }

    /// What nobody hears.
    pub fn unheard() -> Self {
        Self::heard_by(|_, _| {})
    }

    /// Sends what `wrap` makes of another request, as the view sends that.
    pub fn with<A: 'static>(&self, wrap: impl Fn(A) -> T + Send + Sync + 'static) -> Sends<A> {
        let Self(take) = self.clone();
        Sends(Arc::new(move |ask, cx| take(wrap(ask), cx)))
    }

    pub fn send(&self, ask: T, cx: &mut App) {
        (self.0)(ask, cx);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicU32, Ordering};

    use gpui_kit::{IntoElement, Render, TestAppContext, div};

    use super::*;

    struct Receiver(Vec<(u32, &'static str)>);

    impl Render for Receiver {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    #[gpui_kit::test]
    fn sends_use_the_place_at_send_time_and_arrive_after_the_update(cx: &mut TestAppContext) {
        let window = cx.add_window(|_, _| Receiver(Vec::new()));
        window
            .update(cx, |receiver, window, cx| {
                let place = Arc::new(AtomicU32::new(1));
                let drawn = place.clone();
                let sends = Sends::new(
                    cx.weak_entity(),
                    window.window_handle(),
                    move |ask| (drawn.load(Ordering::Relaxed), ask),
                    |receiver, input, _, _| receiver.0.push(input),
                );
                sends.send("first", cx);
                place.store(2, Ordering::Relaxed);
                sends.clone().send("second", cx);
                // One made of another request says for whom by then as well.
                sends.with(|()| "third").send((), cx);
                place.store(3, Ordering::Relaxed);
                assert!(receiver.0.is_empty());
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |receiver, _, _| {
                assert_eq!(receiver.0, [(1, "first"), (2, "second"), (2, "third")]);
            })
            .unwrap();
    }

    #[gpui_kit::test]
    fn a_send_does_not_keep_a_closing_window_alive(cx: &mut TestAppContext) {
        let window = cx.add_window(|_, _| Receiver(Vec::new()));
        let received = Rc::new(Cell::new(false));
        window
            .update(cx, |_, window, cx| {
                let sends = Sends::new(
                    cx.weak_entity(),
                    window.window_handle(),
                    |flag: Rc<Cell<bool>>| flag,
                    |_, flag, _, _| flag.set(true),
                );
                sends.send(received.clone(), cx);
                window.remove_window();
            })
            .unwrap();
        cx.run_until_parked();
        assert!(!received.get());
    }
}
