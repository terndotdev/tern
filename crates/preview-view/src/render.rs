//! A page an agent wrote, drawn out of sight to show the agent how it looks
//! (`html_preview`). It is in no tab, stores nothing and stays on itself, and
//! its web view goes when the picture is taken.

use std::time::Instant;

use gpui_kit::*;
use tern_l10n::Locale;
use tern_preview::automation::{World, parse};
use tern_preview::host::{Detail, Frame, HostEvent, WebView};
use tern_preview::page::{self, LOOK, Look, Theme};
use tern_protocol::preview_automation::{MAX_RENDER_HEIGHT, Rendered};
use tokio::sync::{mpsc, oneshot};

use crate::host::{PAGE_APPEARANCE, Storage};

/// The web view's height while the page is measured, as upstream's.
const HEIGHT: u32 = 800;
const GONE: &str = "The page stopped before it was drawn.";
const LATE: &str = "The page did not finish loading in time. A script of it may be busy, or something it loads may not come.";

/// Holds the web view for as long as the page is drawn.
struct Drawn {
    view: Box<dyn WebView>,
    /// Keeps the view in the window, where it lays out and is never painted.
    _page: Option<NativeView>,
    #[cfg(target_os = "linux")]
    _raster: Option<(crate::host::linux::Page, Task<()>, [Subscription; 3])>,
}

impl Drawn {
    fn resize(&mut self, width: u32, height: u32) {
        self.view.set_frame(Frame {
            x: 0.,
            y: 0.,
            width: width as f32,
            height: height as f32,
        });
        self.view.set_viewport(Some((width, height)), 1.);
    }
}

/// Draws `html` at `width` CSS pixels in `theme`, and answers how it looks by
/// `deadline`, or why it could not.
pub fn render(
    html: &str,
    width: u32,
    theme: &Theme,
    deadline: Instant,
    window: &mut Window,
    cx: &mut App,
) -> Task<Result<Rendered, String>> {
    if crate::host::SUPPORTED && !crate::host::COMPOSITED {
        return Task::ready(Err(
            "This platform can show browser tabs but cannot render a page offscreen.".into(),
        ));
    }
    let (sender, mut events) = mpsc::unbounded_channel();
    let html = page::to_look_at(html, theme);
    let dark = theme.dark;
    let drawn = cx.new(|cx| {
        let host = crate::host::open(window, cx, sender, Storage::None);
        Drawn {
            view: host.web_view,
            _page: host.page,
            #[cfg(target_os = "linux")]
            _raster: host.raster.map(|raster| raster.attach(window, cx)),
        }
    });
    cx.spawn(async move |cx| {
        wait(&mut events, deadline, cx, |event| {
            (*event == HostEvent::Ready).then_some(())
        })
        .await?;
        drawn.update(cx, |drawn, _| {
            if PAGE_APPEARANCE {
                drawn.view.set_dark(dark);
            }
            drawn.resize(width, HEIGHT);
            drawn.view.set_visible(true);
            drawn.view.load_page(&html);
        });
        let mut committed = false;
        wait(&mut events, deadline, cx, |event| {
            match event {
                HostEvent::Committed => committed = true,
                HostEvent::Navigation(now) if committed && !now.loading => return Some(()),
                _ => {}
            }
            None
        })
        .await?;
        let look = look(&drawn, deadline, cx).await?;
        let captured_height = look.height.min(MAX_RENDER_HEIGHT);
        drawn.update(cx, |drawn, _| drawn.resize(width, captured_height));
        // Once more at its own height, with what a script logged since.
        let Look {
            console_messages, ..
        } = self::look(&drawn, deadline, cx).await?;
        let (answer, answered) = oneshot::channel();
        drawn.update(cx, |drawn, _| drawn.view.picture(Detail::Css, answer));
        let screenshot = by(answered, deadline, cx).await?.map_err(|_| GONE)??;
        Ok(Rendered {
            content_height: look.height,
            captured_height,
            console_messages,
            screenshot,
        })
    })
}

async fn look(drawn: &Entity<Drawn>, deadline: Instant, cx: &mut AsyncApp) -> Result<Look, String> {
    let (answer, answered) = oneshot::channel();
    drawn.update(cx, |drawn, _| {
        drawn.view.evaluate(LOOK, World::Page, answer)
    });
    parse(&by(answered, deadline, cx).await?.map_err(|_| GONE)??)
}

/// Reads events until `wanted` finds what it waits for.
async fn wait(
    events: &mut mpsc::UnboundedReceiver<HostEvent>,
    deadline: Instant,
    cx: &mut AsyncApp,
    mut wanted: impl FnMut(&HostEvent) -> Option<()>,
) -> Result<(), String> {
    loop {
        match by(events.recv(), deadline, cx).await? {
            Some(HostEvent::WebView2Missing) => {
                return Err(crate::text::text(Locale::English)
                    .webview2_missing
                    .to_owned());
            }
            None | Some(HostEvent::Unavailable) => {
                return Err(crate::text::text(Locale::English)
                    .unavailable_hint
                    .to_owned());
            }
            Some(HostEvent::Failed { failure, .. }) => {
                let why = crate::text::text(Locale::English).failure(&failure);
                return Err(format!("The page did not load: {why}"));
            }
            Some(event) => {
                if wanted(&event).is_some() {
                    return Ok(());
                }
            }
        }
    }
}

/// What comes by `deadline`.
async fn by<T>(
    coming: impl Future<Output = T>,
    deadline: Instant,
    cx: &AsyncApp,
) -> Result<T, String> {
    let left = deadline.saturating_duration_since(Instant::now());
    let timer = cx.background_executor().timer(left);
    tokio::select! {
        came = coming => Ok(came),
        () = timer => Err(LATE.to_owned()),
    }
}
