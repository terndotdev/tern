//! Timing for performance checks, off unless `TERN_FRAME_LOG=1`.
//!
//! It prints to stderr, in milliseconds since launch, a line per frame the
//! workspace draws (`tern-frame <at> <cpu>`: the time from its render to the
//! end of its paint), a line per milestone (`tern-mark <at> <what>`) and a
//! line per stretch of work done between frames (`tern-span <at> <what>
//! <ms>`), such as applying a stream item. It also takes requests on standard
//! input ([`requests`]), so `scripts/benchmark-desktop.py` can open a thread
//! and scroll it without a click (docs/performance.md, "Desktop benchmarks"),
//! and answers them with lines of their own ([`step`], [`answer`]).
//! GPUI's own `ZED_MEASUREMENTS=1` adds the whole draw and present of each
//! frame, without the time.

use std::io::{BufRead as _, IsTerminal as _};
use std::sync::OnceLock;
use std::time::Instant;

use gpui_kit::*;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

fn start() -> Option<Instant> {
    static START: OnceLock<Option<Instant>> = OnceLock::new();
    *START.get_or_init(|| {
        (std::env::var("TERN_FRAME_LOG").is_ok_and(|value| value == "1")).then(Instant::now)
    })
}

/// Starts the clock, if the log is on. Call first thing at launch.
pub fn init() {
    start();
}

fn since(start: Instant, at: Instant) -> f64 {
    at.duration_since(start).as_secs_f64() * 1000.
}

/// Notes a milestone, such as the first frame or the sidebar filling.
pub fn mark(what: &str) {
    mark_at(Instant::now(), what);
}

/// Notes a milestone reached at `at`.
pub fn mark_at(at: Instant, what: &str) {
    if let Some(start) = start() {
        eprintln!("tern-mark {:.1} {what}", since(start, at));
    }
}

/// Notes a milestone whose text takes work to build, only when the log is on.
pub fn mark_with(what: impl FnOnce() -> String) {
    if start().is_some() {
        mark(&what());
    }
}

/// Notes a milestone the first time only.
pub fn mark_once(flag: &OnceLock<()>, what: impl FnOnce() -> String) {
    if start().is_some() && flag.set(()).is_ok() {
        mark(&what());
    }
}

/// The lines a benchmark writes to tern's standard input while the log is on.
/// Without the log nothing reads the input, nor from a terminal, which would
/// stop a tern that runs in its background.
pub fn requests() -> Option<UnboundedReceiver<String>> {
    start()?;
    let input = std::io::stdin();
    if input.is_terminal() {
        return None;
    }
    let (request, requests) = unbounded_channel();
    std::thread::spawn(move || {
        for line in input.lock().lines().map_while(Result::ok) {
            if request.send(line).is_err() {
                break;
            }
        }
    });
    mark("takes requests");
    Some(requests)
}

/// Notes a frame of a scroll a benchmark asked for, whose paint ended at
/// `ended`: `tern-step <at> <ms> <moved> <missing>`, with the time since
/// `turned`, when the wheel turned for it, how far the conversation went up in
/// it, and how many rows in view showed less than they hold.
pub fn step(turned: Instant, ended: Instant, moved: Pixels, missing: usize) {
    if let Some(start) = start() {
        eprintln!(
            "tern-step {:.3} {:.3} {:.2} {missing}",
            since(start, ended),
            since(turned, ended),
            f32::from(moved)
        );
    }
}

/// Answers a request with a line of JSON: `tern-<what> <answer>`. It is written
/// in one piece, so nothing else that prints there lands within a long one.
pub fn answer(what: &str, answer: &serde_json::Value) {
    if start().is_some() {
        let line = format!("tern-{what} {answer}\n");
        eprint!("{line}");
    }
}

/// Times work done between frames while the log is on, noting it when the
/// span drops.
pub struct Span(Option<(Instant, Instant, &'static str)>);

pub fn span(what: &'static str) -> Span {
    Span(start().map(|start| (start, Instant::now(), what)))
}

impl Drop for Span {
    fn drop(&mut self) {
        if let Some((start, began, what)) = self.0 {
            let now = Instant::now();
            eprintln!(
                "tern-span {:.1} {what} {:.2}",
                since(start, now),
                since(began, now)
            );
        }
    }
}

/// When the log is on, an empty element that notes the frame when it paints,
/// and hands that time to `then` once the frame went to the GPU. Put it last
/// in the root view, so it paints after the rest.
pub fn frame_probe(
    then: impl FnOnce(Instant, &mut Window, &mut App) + 'static,
) -> Option<impl IntoElement> {
    let start = start()?;
    let rendered = Instant::now();
    Some(
        canvas(
            |_, _, _| {},
            move |_, _, window, cx| {
                static FIRST: OnceLock<()> = OnceLock::new();
                mark_once(&FIRST, || "first frame".to_owned());
                let now = Instant::now();
                eprintln!(
                    "tern-frame {:.1} {:.2}",
                    since(start, now),
                    since(rendered, now)
                );
                window.defer(cx, move |window, cx| then(now, window, cx));
            },
        )
        .absolute()
        .size_0(),
    )
}

#[cfg(test)]
mod tests {
    use std::sync::OnceLock;

    // Not all of `super`, whose `gpui_kit::*` has a `test` of its own.
    use super::{frame_probe, init, mark_once, mark_with, requests, span};

    #[test]
    fn nothing_is_timed_read_or_drawn_without_the_log() {
        assert!(std::env::var_os("TERN_FRAME_LOG").is_none());
        init();
        mark_with(|| unreachable!("built the text of a milestone"));
        let flag = OnceLock::new();
        mark_once(&flag, || unreachable!("built the text of a milestone"));
        assert!(flag.get().is_none());
        assert!(span("work").0.is_none());
        assert!(requests().is_none());
        assert!(frame_probe(|_, _, _| unreachable!("followed a frame")).is_none());
    }
}
