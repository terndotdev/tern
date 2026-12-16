//! The pages agents show in the conversation (`html_render`): fetched with the
//! thread's other attachments, and drawn each in a web view of its own
//! (`tern_preview_view::frame`) once its row comes into view.

use tern_preview_view::frame::viewer::{PageViewer, ViewerEvent};
use tern_preview_view::frame::{FrameEvent, PageFrame};

use super::*;

/// How many pages keep their web view while they are out of view. Each is a
/// process of its own.
const KEPT: usize = 4;
/// How many measured heights are remembered, as upstream's.
const REMEMBERED: usize = 200;

/// Shared with the rows, which read it as they draw.
#[derive(Default)]
pub(super) struct Pages {
    /// By the attachment that holds the page.
    loads: HashMap<SharedString, Load>,
    /// Those with a web view, the one opened last at the end.
    frames: Vec<(SharedString, Entity<PageFrame>, Subscription)>,
    /// How tall each page was last, so its row opens at that.
    heights: HashMap<SharedString, f32>,
    viewer: Option<(Entity<PageViewer>, Subscription, Option<FocusHandle>)>,
}

enum Load {
    Loading,
    Failed,
    Ready(Rc<str>),
}

impl Pages {
    pub(super) fn viewer(&self) -> Option<Entity<PageViewer>> {
        self.viewer.as_ref().map(|(viewer, ..)| viewer.clone())
    }

    fn frame(&self, attachment: &str) -> Option<&Entity<PageFrame>> {
        self.frames
            .iter()
            .find(|(id, ..)| id.as_ref() == attachment)
            .map(|(_, frame, _)| frame)
    }
}

impl ThreadView {
    /// Asks for the pages of the rows that are not fetched yet, and lets go of
    /// those no row shows any more.
    pub(super) fn load_pages(&mut self, cx: &mut Context<Self>) {
        let shown: HashSet<SharedString> = self
            .rows
            .iter()
            .filter_map(|row| match row {
                Row::Page { attachment, .. } => Some(attachment.clone()),
                _ => None,
            })
            .collect();
        self.pages.loads.retain(|id, _| shown.contains(id));
        self.pages.frames.retain(|(id, ..)| shown.contains(id));
        for id in shown {
            if !self.pages.loads.contains_key(&id) {
                self.load_page(id, cx);
            }
        }
    }

    fn load_page(&mut self, id: SharedString, cx: &mut Context<Self>) {
        cx.emit(ThreadViewEvent::LoadAttachment(id.to_string()));
        self.pages.loads.insert(id, Load::Loading);
        cx.notify();
    }

    /// Takes the bytes of a page, or why they did not load. Answers those of
    /// anything else back.
    pub(super) fn page_bytes(
        &mut self,
        id: &str,
        result: Result<Vec<u8>, String>,
        cx: &mut Context<Self>,
    ) -> Option<Result<Vec<u8>, String>> {
        let Some(load) = self.pages.loads.get_mut(id) else {
            return Some(result);
        };
        *load = match result {
            Ok(bytes) => Load::Ready(String::from_utf8_lossy(&bytes).into()),
            Err(_) => Load::Failed,
        };
        cx.notify();
        None
    }

    /// Gives the page of `attachment` a web view, when its row came into view.
    fn open_page(
        &mut self,
        attachment: SharedString,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Load::Ready(html)) = self.pages.loads.get(&attachment) else {
            return;
        };
        if self.pages.frame(&attachment).is_some() {
            return;
        }
        let html = html.clone();
        let frame = cx.new(|cx| PageFrame::new(html, height, window, cx).expands());
        let id = attachment.clone();
        let told = cx.subscribe_in(
            &frame,
            window,
            move |this, frame, event, window, cx| match event {
                FrameEvent::Wheel(by) => this
                    .scroller
                    .update(cx, |scroller, cx| scroller.scroll_by(-*by, cx)),
                FrameEvent::Resized => {
                    let height = frame.read(cx).page_height();
                    this.page_resized(&id, height, cx);
                }
                FrameEvent::Open(url) => cx.open_url(url),
                FrameEvent::Expand => this.expand_page(&id, window, cx),
            },
        );
        // The oldest that no row in view draws make room.
        let scroller = self.scroller.read(cx);
        let in_view = |id: &SharedString| {
            self.page_row(id)
                .is_some_and(|row| scroller.item_bounds(row).is_some())
        };
        let old = (self.pages.frames.len() >= KEPT)
            .then(|| {
                let mut frames = self.pages.frames.iter();
                frames.position(|(id, ..)| !in_view(id))
            })
            .flatten();
        if let Some(old) = old {
            drop(self.pages.frames.remove(old));
        }
        self.pages.frames.push((attachment, frame, told));
        cx.notify();
    }

    fn page_row(&self, page: &str) -> Option<usize> {
        self.rows.iter().position(
            |row| matches!(row, Row::Page { attachment, .. } if attachment.as_ref() == page),
        )
    }

    fn page_resized(&mut self, id: &SharedString, height: f32, cx: &mut Context<Self>) {
        let heights = &mut self.pages.heights;
        if heights.len() >= REMEMBERED && !heights.contains_key(id) {
            heights.clear();
        }
        heights.insert(id.clone(), height);
        if let Some(row) = self.page_row(id) {
            self.scroller.update(cx, |scroller, cx| {
                scroller.remeasure_items(row..row + 1, cx)
            });
        }
        cx.notify();
    }

    fn expand_page(&mut self, page: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Load::Ready(html)) = self.pages.loads.get(page) else {
            return;
        };
        let Some((title, height)) = self.rows.iter().find_map(|row| match row {
            Row::Page {
                attachment,
                title,
                height,
                ..
            } if attachment.as_ref() == page => Some((title.clone(), *height)),
            _ => None,
        }) else {
            return;
        };
        let (html, restore) = (html.clone(), window.focused(cx));
        let height = self.pages.heights.get(page).copied().unwrap_or(height);
        let viewer = cx.new(|cx| PageViewer::new(html, title, height, window, cx));
        viewer.focus_handle(cx).focus(window, cx);
        let told = cx.subscribe_in(&viewer, window, |this, _, event, window, cx| match event {
            ViewerEvent::Close => this.close_page(window, cx),
            ViewerEvent::Open(url) => cx.open_url(url),
        });
        self.pages.viewer = Some((viewer, told, restore));
        cx.notify();
    }

    /// Puts the viewer away, and the focus back where it was.
    fn close_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((_, _, restore)) = self.pages.viewer.take() {
            match restore {
                Some(focus) => focus.focus(window, cx),
                None => self.focus_composer(window, cx),
            }
        }
        cx.notify();
    }

    /// The row of a page: the page, or the room it will take until it shows.
    pub(super) fn render_page(
        &self,
        attachment: &SharedString,
        title: &SharedString,
        height: f32,
        this: &Entity<Self>,
        cx: &App,
    ) -> AnyElement {
        if let Some(frame) = self.pages.frame(attachment) {
            return div()
                .w_full()
                .px_1()
                .child(frame.clone())
                .into_any_element();
        }
        let height = self
            .pages
            .heights
            .get(attachment)
            .copied()
            .unwrap_or(height);
        let room = v_flex()
            .w_full()
            .h(px(height))
            .items_center()
            .justify_center()
            .gap_2();
        match self.pages.loads.get(attachment) {
            Some(Load::Ready(_)) => {
                let (this, attachment) = (this.downgrade(), attachment.clone());
                // Opened once this frame is drawn, as a web view joins the window.
                room.child(
                    canvas(
                        move |_, window, cx| {
                            window.defer(cx, move |window, cx| {
                                // The view outlives its list, so this only fails while it closes.
                                let _ = this.update(cx, |this, cx| {
                                    this.open_page(attachment, height, window, cx)
                                });
                            });
                        },
                        |_, _, _, _| {},
                    )
                    .size_0(),
                )
            }
            Some(Load::Failed) => {
                let (this, id) = (this.downgrade(), attachment.clone());
                room.text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(
                        conversation_text::t(cx)
                            .page_failed
                            .replace("{title}", title),
                    )
                    .child(
                        Button::new(SharedString::from(format!("page-again-{attachment}")))
                            .small()
                            .label(conversation_text::t(cx).page_again)
                            .on_click(move |_, _, cx| {
                                let _ = this.update(cx, |this, cx| this.load_page(id.clone(), cx));
                            }),
                    )
            }
            Some(Load::Loading) | None => room,
        }
        .into_any_element()
    }
}
