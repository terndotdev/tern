//! What a benchmark asks the window to show while the frame log is on
//! (`crate::perf`), since it makes no clicks. Without the log nothing here runs.

use std::cell::RefCell;
use std::time::Instant;

use super::*;
use crate::pane_view::perf::Older;

#[cfg(test)]
mod tests;

/// What `scripts/benchmark-desktop.py` asks for on standard input, a request a
/// line.
#[derive(Debug, Clone, PartialEq)]
enum Request {
    /// `open <thread>`: shows a thread of the server on screen, as a press on
    /// its row does.
    Open(ThreadId),
    /// `close`: goes back to the start screen.
    Close,
    /// `unfold`: opens every turn, group and step of the conversation, as a
    /// press on each does.
    Unfold,
    /// `scroll <pixels> <frames>`: turns the wheel over the conversation in
    /// each of so many frames, up it when negative. With `top` for the frames,
    /// until nothing older is left, reading the pages on the way.
    Scroll { by: Pixels, frames: Option<usize> },
    /// `look`: says what the conversation shows, as a line of JSON.
    Look,
}

impl Request {
    fn read(line: &str) -> Option<Self> {
        let words: Vec<&str> = line.split(' ').collect();
        Some(match words[..] {
            ["open", thread] => Self::Open(ThreadId(thread.to_owned())),
            ["close"] => Self::Close,
            ["unfold"] => Self::Unfold,
            ["look"] => Self::Look,
            ["scroll", by, frames] => Self::Scroll {
                by: px(by.parse().ok().filter(|by: &f32| by.is_normal())?),
                frames: match frames {
                    "top" => None,
                    frames => Some(frames.parse().ok().filter(|frames| *frames > 0)?),
                },
            },
            _ => return None,
        })
    }
}

/// Where the pointer is taken to be until a scroll: outside the window, on
/// nothing in it.
const OUTSIDE: Point<Pixels> = point(px(-1.), px(-1.));

/// What a request left to do, which goes on from frame to frame.
enum Going {
    /// Says when every row in view shows all it holds, and after that when the
    /// whole conversation does.
    Filling {
        in_view: bool,
    },
    Scrolling(Scroll),
}

/// A scroll under way.
struct Scroll {
    by: Pixels,
    /// The frames still to come, or none until the top.
    left: Option<usize>,
    /// When the wheel turned for the frame that is drawn next.
    turned: Option<Instant>,
    /// The rows in view at the last frame and where each ended.
    rows: Vec<(SharedString, Pixels)>,
}

/// Not a field of the workspace, since only a tern that takes requests has one.
#[derive(Default)]
struct UnderWay(RefCell<Option<Going>>);

impl Global for UnderWay {}

impl UnderWay {
    fn start(going: Going, cx: &App) {
        if let Some(under_way) = cx.try_global::<Self>() {
            under_way.0.replace(Some(going));
        }
    }

    fn take(cx: &App) -> Option<Going> {
        cx.try_global::<Self>()?.0.take()
    }
}

impl Workspace {
    /// Does what is asked on standard input, one request after the other.
    pub fn follow_requests(&self, window: &Window, cx: &mut Context<Self>) {
        let Some(mut requests) = crate::perf::requests() else {
            return;
        };
        crate::perf::mark("takes scrolls");
        cx.set_global(UnderWay::default());
        cx.spawn_in(window, async move |this, cx| {
            while let Some(request) = requests.recv().await {
                let followed = this.update_in(cx, |this, window, cx| {
                    this.follow_request(&request, window, cx)
                });
                if followed.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn follow_request(&mut self, line: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(request) = Request::read(line) else {
            eprintln!(
                "tern takes `open <thread>`, `close`, `unfold`, `look` and \
                 `scroll <pixels> <frames or top>`, not `{line}`"
            );
            return;
        };
        crate::perf::mark(&format!("asked to {line}"));
        match request {
            Request::Open(thread) => {
                window.defer(cx, take_pointer_away);
                self.select(Some(thread), cx);
                UnderWay::start(Going::Filling { in_view: false }, cx);
            }
            Request::Close => self.select(None, cx),
            Request::Unfold => {
                self.stage
                    .conversations
                    .main
                    .update(cx, |view, cx| view.unfold(cx));
                UnderWay::start(Going::Filling { in_view: false }, cx);
            }
            Request::Scroll { by, frames } => {
                let scroll = Scroll {
                    by,
                    left: frames,
                    turned: None,
                    rows: self.stage.conversations.main.read(cx).rows_in_view(cx),
                };
                UnderWay::start(Going::Scrolling(scroll), cx);
                #[expect(
                    clippy::disallowed_methods,
                    reason = "the next frame comes once this update is over"
                )]
                let this = cx.weak_entity();
                window.on_next_frame(move |window, cx| turn_wheel(&this, window, cx));
            }
            Request::Look => {
                let shown = self.stage.conversations.main.read(cx).shown(window, cx);
                crate::perf::answer("view", &shown);
            }
        }
        // What was asked for can be there already, which only a frame says.
        cx.notify();
    }
}

/// Takes the pointer off what it rests on. GPUI reads where the real one is as
/// the window opens, and a page under it would get a web view of its own in
/// place of the picture a benchmark waits for.
fn take_pointer_away(window: &mut Window, cx: &mut App) {
    if window.mouse_position() != OUTSIDE {
        let event = MouseMoveEvent {
            position: OUTSIDE,
            ..MouseMoveEvent::default()
        };
        window.dispatch_event(PlatformInput::MouseMove(event), cx);
    }
}

/// Turns the wheel for the frame that is about to be drawn, as the system does
/// when a person scrolls: from here on nothing tells the two apart. While the
/// reader stands at the top and waits for a page, it only looks again at the
/// next frame.
fn turn_wheel(this: &WeakEntity<Workspace>, window: &mut Window, cx: &mut App) {
    let Some(workspace) = this.upgrade() else {
        return;
    };
    let again = {
        let this = this.clone();
        move |window: &mut Window, cx: &mut App| turn_wheel(&this, window, cx)
    };
    let Some(Going::Scrolling(mut scroll)) = UnderWay::take(cx) else {
        return;
    };
    let view = workspace.read(cx).stage.conversations.main.read(cx);
    let mut turns = true;
    if scroll.left.is_none() && view.is_at_top(cx) {
        match view.older(cx) {
            Older::None => return crate::perf::mark("scrolled"),
            Older::Failed(error) => {
                return crate::perf::mark(&format!("could not read the older messages: {error}"));
            }
            Older::Coming => turns = false,
            // The wheel asks for the page, and moves nothing.
            Older::There => {}
        }
        window.on_next_frame(again);
    } else {
        scroll.turned = Some(Instant::now());
    }
    let position = view.beside_rows(window, cx);
    let by = scroll.by;
    UnderWay::start(Going::Scrolling(scroll), cx);
    if !turns {
        return;
    }
    // Two events a frame, as from a trackpad twice as fast as the display.
    // GPUI slows a window without the focus down, unless its input comes fast.
    for _ in 0..2 {
        let event = ScrollEvent {
            position,
            delta: ScrollDelta::Pixels(point(px(0.), -by / 2.)),
            ..ScrollEvent::default()
        };
        window.dispatch_event(PlatformInput::Scroll(event), cx);
    }
    // A wheel past the end moves nothing, and its frame has to come too.
    cx.notify(workspace.entity_id());
}

/// Goes on with what was asked for, once the frame painted at `at` is drawn.
pub(super) fn frame_drawn(
    this: &WeakEntity<Workspace>,
    at: Instant,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(workspace) = this.upgrade() else {
        return;
    };
    let Some(going) = UnderWay::take(cx) else {
        return;
    };
    if matches!(going, Going::Filling { .. }) {
        // The system may have said again where the real one is.
        take_pointer_away(window, cx);
    }
    let view = workspace.read(cx).stage.conversations.main.read(cx);
    let going = match going {
        Going::Filling { mut in_view } => {
            if !in_view && view.fills_view(cx) {
                crate::perf::mark_at(at, "view filled");
                in_view = true;
            }
            if in_view && view.is_whole(cx) {
                return crate::perf::mark_at(at, "conversation filled");
            }
            Going::Filling { in_view }
        }
        Going::Scrolling(mut scroll) => {
            // A frame for something else, such as a page that landed.
            let Some(turned) = scroll.turned.take() else {
                return UnderWay::start(Going::Scrolling(scroll), cx);
            };
            let rows = view.rows_in_view(cx);
            crate::perf::step(turned, at, moved(&scroll.rows, &rows), view.missing(cx));
            if scroll.left.is_none() && view.is_at_top(cx) {
                // It went as far as there were rows, not as the wheel turned.
                crate::perf::mark_at(at, "at the first loaded row");
            }
            scroll.rows = rows;
            if let Some(left) = &mut scroll.left {
                *left -= 1;
                if *left == 0 {
                    return crate::perf::mark("scrolled");
                }
            }
            let this = this.clone();
            window.on_next_frame(move |window, cx| turn_wheel(&this, window, cx));
            Going::Scrolling(scroll)
        }
    };
    UnderWay::start(going, cx);
}

/// How far up the rows went from one frame to the next, by the first of them
/// that is in view in both. A step shows none twice only when it is longer than
/// the view, which reads as no movement.
fn moved(before: &[(SharedString, Pixels)], now: &[(SharedString, Pixels)]) -> Pixels {
    let both = before.iter().find_map(|(id, end)| {
        let (_, later) = now.iter().find(|(known, _)| known == id)?;
        Some(*end - *later)
    });
    both.unwrap_or_default()
}
