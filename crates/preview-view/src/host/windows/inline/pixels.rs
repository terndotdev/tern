//! The conversation paints frames only when the browser reports damage.
//! A painter or agent instead asks for one frame at its final size.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;

use gpui_kit::*;
use image::RgbaImage;
use serde_json::json;
use tern_preview::host::{Answer, Frame, HostEvent, Still};
use tern_protocol::preview_automation::Screenshot;
use tokio::sync::mpsc;
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2;
use webview2_com::{CoTaskMemPWSTR, DevToolsProtocolEventReceivedEventHandler};

use super::{Surface, input, scripts};
use crate::host::png;

fn bgra(mut image: RgbaImage) -> RgbaImage {
    for pixel in image.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    image
}

impl Surface {
    fn capture<T: Send + 'static>(
        &self,
        answer: Answer<T>,
        convert: impl FnOnce(RgbaImage) -> Result<T, String> + Send + 'static,
    ) {
        let Some(page) = self.page().filter(|_| self.visible.get()) else {
            let _ = answer.send(Err("The page is no longer visible.".into()));
            return;
        };
        let executor = self.executor.clone();
        scripts::call(
            &page,
            "Page.captureScreenshot",
            json!({ "format": "png", "fromSurface": true }),
            move |result| {
                executor
                    .spawn(async move {
                        if answer.is_closed() {
                            return;
                        }
                        let image = result.and_then(|value| {
                            png::decode(
                                value["data"]
                                    .as_str()
                                    .ok_or("WebView2 returned no picture.")?,
                            )
                        });
                        if !answer.is_closed() {
                            let _ = answer.send(image.and_then(convert));
                        }
                    })
                    .detach();
            },
        );
    }

    pub(in crate::host::windows) fn picture(&self, answer: Answer<Screenshot>) {
        // The agent asks in CSS pixels. WebView2 includes the monitor's DPI
        // even at 100% zoom, unlike the width and height passed to set_bounds.
        let frame = self.frame.get();
        let (width, height) = (frame.width as u32, frame.height as u32);
        self.capture(answer, move |image| png::screenshot(image, width, height));
    }

    pub(in crate::host::windows) fn still(&self, part: Frame, answer: Answer<Still>) {
        let frame = self.frame.get();
        let zoom = self.scale.get() as f32;
        self.capture(answer, move |image| {
            let scale = image.width() as f32 / frame.width * zoom;
            let side = |value: f32, max: u32| ((value * scale).round() as u32).min(max);
            let left = side(part.x, image.width());
            let top = side(part.y, image.height());
            let width = side(part.x + part.width, image.width()).saturating_sub(left);
            let height = side(part.y + part.height, image.height()).saturating_sub(top);
            if width == 0 || height == 0 {
                return Err("The page has no pixels here.".into());
            }
            let image = if (width, height) == image.dimensions() {
                image
            } else {
                image::imageops::crop_imm(&image, left, top, width, height).to_image()
            };
            Ok(Still {
                width,
                height,
                pixels: bgra(image).into_raw(),
                part: Frame {
                    x: left as f32 / scale,
                    y: top as f32 / scale,
                    width: width as f32 / scale,
                    height: height as f32 / scale,
                },
            })
        });
    }
}

#[derive(serde::Deserialize)]
pub(super) struct Update {
    #[serde(rename = "sessionId")]
    id: u64,
    data: String,
}

fn ack(page: &ICoreWebView2, id: u64) {
    scripts::call(
        page,
        "Page.screencastFrameAck",
        json!({ "sessionId": id }),
        |_| {},
    );
}

pub(super) fn listen(
    page: &ICoreWebView2,
    send: mpsc::Sender<Update>,
) -> windows::core::Result<()> {
    // SAFETY: WebView2 owns the handler. It holds no reference to the page
    // and releases each event's JSON string before leaving the UI thread.
    unsafe {
        page.GetDevToolsProtocolEventReceiver(windows::core::w!("Page.screencastFrame"))?
            .add_DevToolsProtocolEventReceived(
                &DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |page, args| {
                    if let (Some(page), Some(args)) = (page, args) {
                        let mut raw = Default::default();
                        args.ParameterObjectAsJson(&mut raw)?;
                        let data = CoTaskMemPWSTR::from(raw).to_string();
                        if let Ok(frame) = serde_json::from_str::<Update>(&data)
                            && let Err(error) = send.try_send(frame)
                        {
                            ack(&page, error.into_inner().id);
                        }
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
    }
    Ok(())
}

pub(crate) struct PendingPage {
    surface: Weak<Surface>,
    frames: mpsc::Receiver<Update>,
}

pub(crate) struct Page {
    surface: Weak<Surface>,
    image: Rc<RefCell<Option<Arc<RenderImage>>>>,
}

impl PendingPage {
    pub(super) fn new(surface: Weak<Surface>, frames: mpsc::Receiver<Update>) -> Self {
        Self { surface, frames }
    }

    pub(crate) fn attach<T: 'static>(
        self,
        window: &mut Window,
        cx: &mut Context<T>,
    ) -> (Page, Task<()>, [Subscription; 3]) {
        let page = Page {
            surface: self.surface,
            image: Rc::default(),
        };
        let surface = page.surface.clone();
        let image = page.image.clone();
        let mut frames = self.frames;
        let damage = cx.spawn_in(window, async move |this, cx| {
            while let Some(Update { id, data }) = frames.recv().await {
                let next = cx
                    .background_executor()
                    .spawn(async move {
                        png::decode(&data).map(|pixels| {
                            Arc::new(RenderImage::new(vec![image::Frame::new(bgra(pixels))]))
                        })
                    })
                    .await;
                let Some(surface) = surface.upgrade() else {
                    break;
                };
                if let Some(view) = surface.page() {
                    ack(&view, id);
                }
                let Ok(next) = next else {
                    surface.fail();
                    break;
                };
                if this
                    .update_in(cx, |_, window, cx| {
                        if let Some(old) = image.replace(Some(next)) {
                            let _ = window.drop_image(old);
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        let surface = page.surface.clone();
        if let Some(surface) = surface.upgrade() {
            surface.window_visible.set(window.is_visible());
        }
        let visibility = window.observe_window_visibility(move |visibility, _, _| {
            if let Some(surface) = surface.upgrade() {
                surface.window_visible.set(visibility.is_visible());
                surface.place(surface.frame.get(), true);
            }
        });
        let surface = page.surface.clone();
        let activation = cx.observe_window_activation(window, move |_, window, _| {
            if !window.is_window_active()
                && let Some(surface) = surface.upgrade()
            {
                surface.cancel_press();
            }
        });
        let image = page.image.clone();
        let release = cx.on_release(move |_, cx| {
            if let Some(old) = image.take() {
                tern_ui::textures::drop_image(old, cx);
            }
        });
        (page, damage, [visibility, activation, release])
    }
}

impl Page {
    pub(crate) fn stream(&self) {
        if let Some(surface) = self.surface.upgrade()
            && !surface.stream.get()
            && let Some(page) = surface.page()
        {
            surface.stream.set(true);
            let events = surface.events.clone();
            scripts::call(
                &page,
                "Page.startScreencast",
                json!({ "format": "png" }),
                move |result| {
                    if result.is_err() {
                        let _ = events.send(HostEvent::Unavailable);
                    }
                },
            );
        }
    }

    pub(crate) fn element(
        &self,
        place: impl Fn(Frame) + 'static,
        focus: FocusHandle,
    ) -> AnyElement {
        let bounds = Rc::new(Cell::new(Bounds::default()));
        let placed = bounds.clone();
        let image = self.image.clone();
        let page = canvas(
            move |rect, window, _| {
                placed.set(rect);
                place(Frame {
                    x: f32::from(rect.origin.x),
                    y: f32::from(rect.origin.y),
                    width: f32::from(rect.size.width),
                    height: f32::from(rect.size.height),
                });
                rect.intersect(&window.content_mask().bounds)
            },
            move |rect, clip, window, _| {
                if let Some(image) = image.borrow().clone() {
                    let _ = window.paint_image(clip, rect, Corners::default(), image, 0, false);
                }
            },
        )
        .size_full();
        input::element(self.surface.clone(), focus, bounds)
            .child(page)
            .into_any_element()
    }
}
