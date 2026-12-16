//! Where the toasts stack: under the top bar, at the window's right, and off
//! what the window marked with [`keep_clear`], such as an open find bar, so a
//! toast never covers the field the user types in.

use gpui_kit::base::Root;
use gpui_kit::prelude::*;
use gpui_kit::{App, Bounds, Entity, Pixels, Size, Window, canvas, px};
use tern_ui::look;

use super::ThreadToasts;

/// How far the toasts sit from the window's edges and the top bar.
pub(super) const INSET: Pixels = px(16.);
/// How far they sit from what they stay off.
const GAP: Pixels = px(8.);
/// Their widest.
const MAX_WIDTH: Pixels = px(360.);
/// The most that show at once.
const MAX_SHOWN: f32 = 5.;

/// The bounds of an element the toasts stay off, kept for as long as the
/// window shows it.
pub(super) struct Kept(pub(super) Bounds<Pixels>);

/// Goes in an element that the toasts must not cover, as a child that fills
/// it. The toasts stack below the element while the window shows it. `id`
/// tells it from the other elements of its parent.
pub fn keep_clear(id: &'static str, window: &mut Window, cx: &mut App) -> impl IntoElement + use<> {
    // The window drops this state once a frame leaves the element out, and
    // keeps it while a cached view draws the element again without laying it
    // out. Bounds gathered anew each frame would go missing then.
    let kept = window.use_keyed_state(id, cx, |window, cx| {
        let toasts = window
            .root::<Root>()
            .flatten()
            .and_then(|root| root.read(cx).plugin::<ThreadToasts>());
        if let Some(toasts) = toasts {
            let kept = cx.entity();
            toasts.update(cx, |toasts, cx| toasts.stay_off(&kept, cx));
        }
        Kept(Bounds::default())
    });
    canvas(
        move |bounds, _, cx| {
            if kept.read(cx).0 != bounds {
                // GPUI drops a notify sent while the window draws.
                cx.defer(move |cx| {
                    kept.update(cx, |kept, cx| {
                        kept.0 = bounds;
                        cx.notify();
                    })
                });
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
}

impl ThreadToasts {
    /// Stacks the toasts off `kept` until the window no longer shows it.
    fn stay_off(&mut self, kept: &Entity<Kept>, cx: &mut Context<Self>) {
        self.clear.push(kept.downgrade());
        cx.observe(kept, |_, _, cx| cx.notify()).detach();
        cx.observe_release(kept, |toasts, _, cx| {
            toasts.clear.retain(|kept| kept.upgrade().is_some());
            cx.notify();
        })
        .detach();
    }
}

/// Where the stack goes and how many toasts it shows.
#[derive(Debug, PartialEq)]
pub(super) struct Place {
    pub(super) top: Pixels,
    pub(super) width: Pixels,
    pub(super) limit: usize,
}

/// The highest place in a window of `size` where a toast `card` tall, its gap
/// included, fits off everything in `kept`, showing as many as fit there once
/// the stack expands. With no such place, as in a very short window, the
/// toasts stay under the top bar.
pub(super) fn place(size: Size<Pixels>, card: Pixels, kept: &[Bounds<Pixels>]) -> Place {
    let width = (size.width - INSET * 2.).clamp(px(0.), MAX_WIDTH);
    let right = size.width - INSET;
    let left = right - width;
    let highest = px(look::TOP_BAR_HEIGHT) + INSET;
    let lowest = size.height - INSET;
    let place = |top: Pixels, bottom: Pixels| Place {
        top,
        width,
        limit: ((bottom - top) / card).floor().clamp(1., MAX_SHOWN) as usize,
    };

    let mut beside = kept
        .iter()
        .filter(|kept| kept.left() < right && kept.right() > left && kept.bottom() > highest)
        .collect::<Vec<_>>();
    beside.sort_by(|a, b| f32::from(a.top()).total_cmp(&f32::from(b.top())));
    let mut top = highest;
    for kept in beside {
        let above = kept.top() - GAP;
        if above - top >= card {
            return place(top, above);
        }
        top = top.max(kept.bottom() + GAP);
    }
    if lowest - top < card {
        top = highest;
    }
    place(top, lowest)
}

#[cfg(test)]
mod tests;
