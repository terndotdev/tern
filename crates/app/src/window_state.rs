//! How the main window was left, kept between launches.
//!
//! It lives in `window.json` in tern's folder (`tern_core::dirs`), beside
//! `settings.json`. It is written a moment after every move, resize, zoom or
//! full-screen change, not on quit, so a force quit still finds it.

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::{
    App, Bounds, Context, DisplayId, Global, Pixels, Task, Window, WindowBounds, point, px, size,
};
use serde_json::json;
use tern_core::dirs;

/// How long the window keeps still before its state is written, so a drag
/// or a resize writes once when it ends.
const SETTLE: Duration = Duration::from_millis(400);

/// How much of a window must lie on a display to count as on it, so its top
/// bar can still be grabbed.
const MIN_ON_SCREEN: f32 = 64.;

/// The window's state as written to disk.
#[derive(Debug, Clone, PartialEq)]
struct Saved {
    /// Windowed, maximized or full screen, with the windowed bounds to go
    /// back to, relative to the display's top left.
    bounds: WindowBounds,
    /// The display it was on, by its UUID, which outlasts a restart.
    display: Option<String>,
}

/// The state on disk, and the windowed bounds to return to from full screen
/// or maximized.
struct Last {
    written: Option<Saved>,
    restore: Bounds<Pixels>,
}

impl Global for Last {}

fn path() -> Option<PathBuf> {
    Some(dirs::data()?.join("window.json"))
}

fn load() -> Option<Saved> {
    let text = fs::read_to_string(path()?).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let number = |key: &str| Some(px(value.get(key)?.as_f64()? as f32));
    let restore = Bounds::new(
        point(number("x")?, number("y")?),
        size(number("width")?, number("height")?),
    );
    let bounds = match value.get("mode")?.as_str()? {
        "windowed" => WindowBounds::Windowed(restore),
        "maximized" => WindowBounds::Maximized(restore),
        "fullscreen" => WindowBounds::Fullscreen(restore),
        _ => return None,
    };
    let display = value
        .get("display")
        .and_then(|display| display.as_str())
        .map(str::to_owned);
    Some(Saved { bounds, display })
}

fn save(saved: &Saved) -> std::io::Result<()> {
    let path = path().ok_or_else(|| std::io::Error::other(dirs::UNKNOWN))?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let (mode, restore) = match saved.bounds {
        WindowBounds::Windowed(bounds) => ("windowed", bounds),
        WindowBounds::Maximized(bounds) => ("maximized", bounds),
        WindowBounds::Fullscreen(bounds) => ("fullscreen", bounds),
    };
    let text = json!({
        "mode": mode,
        "x": restore.origin.x.as_f32(),
        "y": restore.origin.y.as_f32(),
        "width": restore.size.width.as_f32(),
        "height": restore.size.height.as_f32(),
        "display": saved.display,
    })
    .to_string();
    // Written beside and renamed over, so a quit mid-write leaves the last
    // whole file.
    let partial = path.with_extension("json.partial");
    fs::write(&partial, text)?;
    fs::rename(partial, path)
}

/// Which display a window opens on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    /// The display it was left on.
    Saved,
    /// The main display.
    Main,
}

/// Where to open a window left at `saved` on a display. `saved_display` is
/// that display's bounds, if it is still connected, and `main_visible` is the
/// part of the main display that the menu bar and the Dock leave free. All
/// three are relative to their display's top left.
///
/// A window left on a display that is gone, or that no longer covers it,
/// moves to the middle of the main display, keeping its size when it fits.
pub fn place(
    saved: Bounds<Pixels>,
    saved_display: Option<Bounds<Pixels>>,
    main_visible: Bounds<Pixels>,
) -> (Screen, Bounds<Pixels>) {
    let on_screen = saved_display.is_some_and(|display| {
        let shown = saved.intersect(&display).size;
        shown.width.as_f32() >= MIN_ON_SCREEN.min(saved.size.width.as_f32())
            && shown.height.as_f32() >= MIN_ON_SCREEN.min(saved.size.height.as_f32())
    });
    if on_screen {
        return (Screen::Saved, saved);
    }
    let fitted = size(
        saved.size.width.min(main_visible.size.width),
        saved.size.height.min(main_visible.size.height),
    );
    (
        Screen::Main,
        Bounds::centered_at(main_visible.center(), fitted),
    )
}

/// Where a window that closed at `bounds` on `display` opens again: there, or
/// as [`place`] says once that display is gone.
pub fn again(
    bounds: Bounds<Pixels>,
    display: Option<DisplayId>,
    cx: &App,
) -> (Bounds<Pixels>, Option<DisplayId>) {
    let was_on = display.and_then(|id| cx.find_display(id));
    let main_visible = cx
        .primary_display()
        .map_or(bounds, |main| main.visible_bounds());
    let (screen, placed) = place(bounds, was_on.map(|display| display.bounds()), main_visible);
    let display = display.filter(|_| screen == Screen::Saved);
    (placed, display)
}

/// The bounds and display the main window opens with: as it was left, else
/// `fallback`.
pub fn restore(fallback: Bounds<Pixels>, cx: &mut App) -> (WindowBounds, Option<DisplayId>) {
    let Some(saved) = load() else {
        cx.set_global(Last {
            written: None,
            restore: fallback,
        });
        return (WindowBounds::Windowed(fallback), None);
    };
    let display = saved.display.as_ref().and_then(|uuid| {
        cx.displays()
            .into_iter()
            .find(|display| display.uuid().is_ok_and(|found| found.to_string() == *uuid))
    });
    let main_visible = cx
        .primary_display()
        .map_or(fallback, |main| main.visible_bounds());
    let (screen, placed) = place(
        saved.bounds.get_bounds(),
        display.as_ref().map(|display| display.bounds()),
        main_visible,
    );
    let display_id = match screen {
        Screen::Saved => display.map(|display| display.id()),
        Screen::Main => None,
    };
    let bounds = match saved.bounds {
        WindowBounds::Windowed(_) => WindowBounds::Windowed(placed),
        WindowBounds::Maximized(_) => WindowBounds::Maximized(placed),
        WindowBounds::Fullscreen(_) => WindowBounds::Fullscreen(placed),
    };
    cx.set_global(Last {
        written: Some(saved),
        restore: placed,
    });
    (bounds, display_id)
}

/// Writes the window's state a moment after each change to it, for as long
/// as the view behind `cx` lives.
pub fn track<T: 'static>(window: &mut Window, cx: &mut Context<T>) {
    let mut _pending: Option<Task<()>> = None;
    cx.observe_window_bounds(window, move |_, window, cx| {
        // Replacing the earlier wait drops it, which cancels it.
        _pending = Some(cx.spawn_in(window, async move |_, cx| {
            cx.background_executor().timer(SETTLE).await;
            cx.update(settle).ok();
        }));
    })
    .detach();
}

/// Reads the window's state once it has kept still, and writes it if it
/// changed.
fn settle(window: &mut Window, cx: &mut App) {
    let Some(last) = cx.try_global::<Last>() else {
        return;
    };
    // While full screen or maximized, the windowed bounds are the ones held
    // from before, since the window's own bounds then fill the screen.
    let restore = last.restore;
    let bounds = if window.is_fullscreen() {
        WindowBounds::Fullscreen(restore)
    } else if window.is_maximized() {
        WindowBounds::Maximized(restore)
    } else {
        WindowBounds::Windowed(window.bounds())
    };
    let display = window
        .display(cx)
        .and_then(|display| display.uuid().ok())
        .map(|uuid| uuid.to_string())
        .or_else(|| last.written.as_ref()?.display.clone());
    let saved = Saved { bounds, display };
    if last.written.as_ref() == Some(&saved) {
        return;
    }
    // A state that cannot be written is lost only if the app quits before
    // the next change.
    let _ = save(&saved);
    cx.set_global(Last {
        restore: saved.bounds.get_bounds(),
        written: Some(saved),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(width), px(height)))
    }

    const DISPLAY: (f32, f32) = (1512., 982.);

    fn main_visible() -> Bounds<Pixels> {
        rect(0., 33., 1512., 949.)
    }

    #[test]
    fn a_window_left_on_its_display_stays_put() {
        let display = rect(0., 0., DISPLAY.0, DISPLAY.1);
        for (case, saved) in [
            ("fully visible", rect(100., 80., 1200., 800.)),
            ("half visible", rect(-600., 200., 1200., 800.)),
        ] {
            assert_eq!(
                place(saved, Some(display), main_visible()),
                (Screen::Saved, saved),
                "{case}"
            );
        }
    }

    #[test]
    fn a_window_whose_display_is_gone_moves_to_the_main_display_whole() {
        let saved = rect(2000., 100., 1000., 700.);
        assert_eq!(
            place(saved, None, main_visible()),
            (Screen::Main, rect(256., 157.5, 1000., 700.))
        );
    }

    #[gpui_kit::test]
    fn a_window_opens_again_where_it_was_while_its_display_is_there(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            let saved = rect(40., 60., 320., 640.);
            let there = cx.primary_display().map(|display| display.id());
            assert_eq!(again(saved, there, cx), (saved, there));
            let (placed, display) = again(saved, Some(DisplayId::new(99)), cx);
            assert_ne!(placed.origin, saved.origin);
            assert_eq!((placed.size, display), (saved.size, None));
        });
    }

    #[test]
    fn a_window_too_big_for_the_main_display_shrinks_to_fit() {
        let saved = rect(0., 0., 2560., 1400.);
        assert_eq!(
            place(saved, None, main_visible()),
            (Screen::Main, main_visible())
        );
    }

    #[test]
    fn a_window_its_display_no_longer_covers_moves_to_the_main_display() {
        // Left near the right edge of a display that has since shrunk.
        let saved = rect(2400., 300., 800., 600.);
        let display = rect(0., 0., DISPLAY.0, DISPLAY.1);
        assert_eq!(
            place(saved, Some(display), main_visible()),
            (Screen::Main, rect(356., 207.5, 800., 600.))
        );
    }

    #[test]
    fn a_window_barely_on_its_display_moves_to_the_main_display() {
        let saved = rect(DISPLAY.0 - 10., 100., 800., 600.);
        let display = rect(0., 0., DISPLAY.0, DISPLAY.1);
        assert_eq!(place(saved, Some(display), main_visible()).0, Screen::Main);
    }
}
