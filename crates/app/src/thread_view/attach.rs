//! Attaching images and files in the composer, as upstream's
//! `ComposerAttachmentStrip.tsx` and `useComposerAttachmentIntake.ts` do:
//! the + button, Cmd-V of an image or of copied files, and dropping files on
//! the conversation. What comes in shows as a thumbnail in the card and, among
//! words, as a chip in the text. A sent message shows its images as
//! thumbnails that open in the viewer.

use std::collections::HashMap;
use std::io::Cursor;
use std::ops::Range;

use gpui_kit::component::input::{InlineToken, InlineTokenContext};
use gpui_kit::component::tooltip::Tooltip;
use tern_composer::attachments::{self, AttachError};
use tern_composer::composer_attachments::{
    self, ComposerAttachments, Finished, Kind, Staged, State, chip_links,
};
use tern_composer_view::chips::{ChipView, attachment_chip, mention_chip};
pub(super) use tern_composer_view::intake::Preview;
use tern_composer_view::intake::{Source, clipboard_sources, file_sources, prepare, preview};
use tern_composer_view::text::t;
pub(super) use tern_conversation_view::images::{SentImage, SentImageRef, SentImages};
use tern_core::label_text::composed;
use tern_protocol::attachments::Attachment;

use super::*;

pub(super) type Attachments = ComposerAttachments<Preview>;

/// A thumbnail's side in the composer, upstream's `size-16`.
const TILE: f32 = 64.;
/// How tall a message's lone image shows, and a two-image collage,
/// upstream's `h-48`.
const SENT_TALL: f32 = 192.;
/// How wide a collage of a message's images is, upstream's `w-80`.
const SENT_WIDE: f32 = 320.;
/// The corners of a message's images, upstream's `rounded-2xl`.
const SENT_RADIUS: f32 = 16.;
/// The group the whole view is, which a file dragged over lights the card for.
const DROP_GROUP: &str = "thread-drop";

impl ThreadView {
    /// Whether there is a thread or a new thread to attach to.
    pub(super) fn can_attach(&self) -> bool {
        self.open.is_some() || self.draft.is_some()
    }

    /// Takes `sources` in: each shows at once as preparing, with its chip
    /// at the caret when it gets one, and is read off the UI thread.
    pub(super) fn attach(
        &mut self,
        sources: Vec<Source>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if sources.is_empty() || !self.can_attach() {
            return;
        }
        // A question that takes only its options, or that no longer takes an
        // answer, takes no files, as upstream's.
        if let Some(active) = self.active_question()
            && (active.question.allow_custom_answer == Some(false)
                || !active.can_respond
                || self.responding.contains(&active.request))
        {
            self.attach_error = Some(t(cx).question_takes_no_files.into());
            cx.notify();
            return;
        }
        let text = self.composer.read(cx).value().to_string();
        let mut chips = Vec::new();
        let mut jobs = Vec::new();
        for source in sources {
            let name = source.name();
            let chipped = composer_attachments::gets_chip(&name, &text);
            let staged = self.attachments.begin(&name, chipped);
            if chipped {
                chips.push(
                    InlineToken::new(staged.context_id(), staged.chip()).with_label(name.clone()),
                );
            }
            jobs.push((staged.id.clone(), name, source));
        }
        self.command_error = None;
        self.attach_error = None;
        self.insert_chips(chips, window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let prepared = cx
                .background_executor()
                .spawn(async move {
                    jobs.into_iter()
                        .map(|(id, name, source)| {
                            let (result, preview) = prepare(&name, source);
                            (id, result, preview)
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            // The view outlives the read, unless the window closed.
            let _ = this.update_in(cx, |this, window, cx| {
                for (id, result, preview) in prepared {
                    this.finish_attachment(&id, result, preview, window, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Asks for files and attaches them.
    pub(super) fn pick_attachments(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(t(cx).attach.into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.attach(paths.into_iter().map(Source::Path).collect(), window, cx)
            });
        })
        .detach();
    }

    /// What Cmd-V in the composer does with `item`: copied files and image
    /// data are attached, after the paste, and anything else pastes as text.
    pub(super) fn paste_handler(
        &self,
        cx: &mut Context<Self>,
    ) -> impl Fn(&ClipboardItem, &mut Window, &mut App) -> bool + 'static {
        let view = cx.weak_entity();
        move |item, window, cx| {
            let sources = clipboard_sources(item);
            if sources.is_empty() {
                return false;
            }
            let view = view.clone();
            // The composer is busy with the paste, and attaching edits it.
            window.defer(cx, move |window, cx| {
                let _ = view.update(cx, |this, cx| this.attach(sources, window, cx));
            });
            true
        }
    }

    /// Attaches the files dropped on the conversation or the composer.
    pub(super) fn drop_files(
        &mut self,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.attach(file_sources(paths), window, cx);
    }

    /// Puts a mention of the file at `path`, from the thread's folder, at the
    /// end of the composer, as upstream's "Add to chat" in its file tree
    /// does, and puts the caret after it.
    pub fn add_file_mention(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let link = tern_composer::composer_menu::file_link(path);
        let token = InlineToken::new(path.to_owned(), link)
            .with_label(tern_composer::composer_menu::file_label(path));
        self.composer.update(cx, |composer, cx| {
            let end = composer.value().len();
            composer.set_selected_range(end..end, cx);
        });
        self.insert_chips(vec![token], window, cx);
        self.focus_composer(window, cx);
    }

    /// Puts `chips` at the caret, each spaced from the words around it.
    fn insert_chips(
        &mut self,
        chips: Vec<InlineToken>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if chips.is_empty() {
            return;
        }
        self.composer.update(cx, |composer, cx| {
            for chip in chips {
                let text = composer.value().to_string();
                let range = composer.selected_range();
                if !text[..range.start].is_empty()
                    && !text[..range.start].ends_with(char::is_whitespace)
                {
                    composer.replace(" ", window, cx);
                }
                let at = composer.selected_range();
                let text = composer.value().to_string();
                let spaced = text[at.end..].starts_with(' ');
                let end = at.start + chip.text().len();
                if composer
                    .replace_range_with_token(at, chip, window, cx)
                    .is_err()
                {
                    continue;
                }
                if spaced {
                    composer.set_selected_range(end + 1..end + 1, cx);
                } else {
                    composer.set_selected_range(end..end, cx);
                    composer.insert(" ", window, cx);
                }
            }
        });
    }

    /// Takes the chips of `context_id` out of the text, with a space beside
    /// each.
    fn remove_chip(&mut self, context_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.update(cx, |composer, cx| {
            let text = composer.value().to_string();
            let ranges: Vec<Range<usize>> = chip_links(&text)
                .into_iter()
                .filter(|chip| chip.context_id == context_id)
                .map(|chip| chip.range)
                .collect();
            for mut range in ranges.into_iter().rev() {
                if text[range.end..].starts_with(' ') {
                    range.end += 1;
                } else if text[..range.start].ends_with(' ') {
                    range.start -= 1;
                }
                composer.set_selected_range(range, cx);
                composer.replace("", window, cx);
            }
        });
    }

    /// Ends taking in the file `id`. One that was turned away or was a
    /// repeat leaves the text.
    fn finish_attachment(
        &mut self,
        id: &str,
        result: Result<Attachment, AttachError>,
        preview: Option<Preview>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Its draft, or the answer to another question, may have been put
        // away meanwhile.
        if let Some(staged) = self
            .drafts
            .attachments_mut()
            .chain(self.question_attachments.values_mut().flatten())
            .find(|staged| staged.id == id)
        {
            staged.complete(result, preview);
            return;
        }
        let context_id = self
            .attachments
            .items()
            .iter()
            .find(|staged| staged.id == id)
            .map(Staged::context_id);
        let finished = self.attachments.finish(id, result, preview);
        // The reason shows above the card too, as upstream reports it, for
        // the tile's mark tells it only on hover.
        if finished == Finished::Failed
            && let Some(State::Failed(error)) = self
                .attachments
                .items()
                .iter()
                .find(|staged| staged.id == id)
                .map(|staged| &staged.state)
        {
            self.attach_error = Some((t(cx).attach_error)(error).into());
        }
        if let (Finished::Failed | Finished::Duplicate, Some(context_id)) = (finished, context_id) {
            self.remove_chip(&context_id, window, cx);
        }
    }

    /// Removes `id`, as its × does, with its chip.
    fn remove_attachment(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(context_id) = self.attachments.remove(id).map(Staged::context_id) {
            self.remove_chip(&context_id, window, cx);
        }
        if !self
            .attachments
            .items()
            .iter()
            .any(|staged| matches!(staged.state, State::Failed(_)))
        {
            self.attach_error = None;
        }
        cx.notify();
    }

    /// What is attached, at the top of the composer card, as upstream's
    /// `ComposerAttachmentMediaRow` and `ComposerAttachmentFileList`: the
    /// images' thumbnails in the order they were added, then the files.
    pub(super) fn render_attachment_strip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.attachments.is_empty() {
            return None;
        }
        let items = self.attachments.items();
        // A click on a thumbnail steps through the images that have one.
        let shown: Vec<&Staged<Preview>> = items
            .iter()
            .filter(|staged| staged.kind == Kind::Image && staged.preview.is_some())
            .collect();
        let gallery: images::Items = shown
            .iter()
            .filter_map(|staged| {
                Some(images::ViewerItem {
                    name: staged.name.clone().into(),
                    source: images::Source::Image(staged.preview.clone()?),
                    location: None,
                })
            })
            .collect();
        let tiles = items
            .iter()
            .filter(|staged| staged.kind == Kind::Image)
            .map(|staged| {
                let at = shown.iter().position(|shown| shown.id == staged.id);
                self.render_tile(staged, &gallery, at, cx)
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        let files = items
            .iter()
            .filter(|staged| staged.kind == Kind::File)
            .map(|staged| self.render_file(staged, cx).into_any_element())
            .collect::<Vec<_>>();
        Some(
            v_flex()
                .px_1()
                .pt_1()
                .when(!tiles.is_empty(), |this| {
                    this.child(h_flex().flex_wrap().gap_2().mb_3().children(tiles))
                })
                .when(!files.is_empty(), |this| {
                    this.child(v_flex().gap_1().mb_3().children(files))
                })
                .into_any_element(),
        )
    }

    /// An image's thumbnail, upstream's `size-16 rounded-lg` tile: a
    /// "Preparing" band while it is read, a `danger` mark with why when it
    /// was turned away, and its ×.
    fn render_tile(
        &self,
        staged: &Staged<Preview>,
        gallery: &images::Items,
        at: Option<usize>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let t = t(cx);
        let failed = match &staged.state {
            State::Failed(error) => Some(SharedString::from((t.attach_error)(error))),
            _ => None,
        };
        let content = match &staged.preview {
            // GPUI clips to a rectangle, so the image rounds its own corners.
            Some(preview) => img(preview.clone())
                .size_full()
                .rounded(theme.radius)
                .object_fit(ObjectFit::Cover)
                .into_any_element(),
            None => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(theme.muted_foreground)
                .child(Icon::new(Lucide::Image).size_4())
                .into_any_element(),
        };
        let view = cx.weak_entity();
        let tile = div()
            .id(SharedString::from(format!("tile-{}", staged.id)))
            .relative()
            .flex_none()
            .size(px(TILE))
            .overflow_hidden()
            .rounded(theme.radius)
            .border_1()
            .border_color(if failed.is_some() {
                theme.danger
            } else {
                theme.border.opacity(0.8)
            })
            .bg(theme.background)
            .child(content);
        let tile = match at {
            Some(index) => images::viewable(tile, gallery, index, &view),
            None => tile,
        };
        tile.when(staged.state == State::Preparing, |this| {
            this.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .px_1()
                    .bg(theme.background.opacity(0.85))
                    .text_center()
                    .text_size(rems(0.625))
                    .text_color(theme.foreground)
                    .child(t.preparing),
            )
        })
        .when_some(failed, |this, reason| {
            this.child(
                div()
                    .id(SharedString::from(format!("tile-error-{}", staged.id)))
                    .absolute()
                    .left_1()
                    .bottom_1()
                    .flex()
                    .size_5()
                    .items_center()
                    .justify_center()
                    .rounded_sm()
                    .bg(theme.background.opacity(0.85))
                    .text_color(theme.danger)
                    .child(Icon::new(Lucide::CircleAlert).size_3())
                    .tooltip(move |window, cx| Tooltip::new(reason.clone()).build(window, cx)),
            )
        })
        .child(
            div()
                .absolute()
                .top_1()
                .right_1()
                .child(self.remove_button(staged, cx)),
        )
    }

    /// The × over a thumbnail, upstream's `media-close` button at `icon-xs`.
    /// Upstream draws it black at 65% with a white icon in both themes;
    /// tern has no theme color for that, so it is the text color's fill
    /// with the page's color for the icon.
    fn remove_button(&self, staged: &Staged<Preview>, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let id = staged.id.clone();
        let label = SharedString::from((t(cx).remove_named)(&staged.name));
        div()
            .id(SharedString::from(format!("remove-{}", staged.id)))
            .flex()
            .size_5()
            .items_center()
            .justify_center()
            .rounded_sm()
            .border_1()
            .border_color(theme.background.opacity(0.2))
            .bg(theme.foreground.opacity(0.65))
            .text_color(theme.background)
            .shadow_sm()
            .hover(|style| style.bg(theme.foreground.opacity(0.8)))
            .cursor_pointer()
            .child(Icon::new(Lucide::X).size_3())
            .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.remove_attachment(&id, window, cx);
            }))
    }

    /// A file that is not an image, as a row of upstream's file list: its
    /// icon, name and size, and a ×.
    fn render_file(&self, staged: &Staged<Preview>, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let t = t(cx);
        let id = staged.id.clone();
        let failed = match &staged.state {
            State::Failed(error) => Some(SharedString::from((t.attach_error)(error))),
            _ => None,
        };
        let size = staged
            .size_bytes()
            .map(|bytes| attachments::format_size(bytes, self.locale));
        let status = match (&staged.state, failed) {
            (State::Preparing, _) => Spinner::new()
                .xsmall()
                .color(theme.muted_foreground)
                .into_any_element(),
            (_, Some(reason)) => div()
                .id(SharedString::from(format!("file-error-{}", staged.id)))
                .text_color(theme.danger)
                .child(Icon::new(Lucide::CircleAlert).size_4())
                .tooltip(move |window, cx| Tooltip::new(reason.clone()).build(window, cx))
                .into_any_element(),
            _ => Icon::new(Lucide::File)
                .size_4()
                .text_color(theme.muted_foreground)
                .into_any_element(),
        };
        h_flex()
            .min_w_0()
            .gap_2()
            .py_1()
            .text_sm()
            .text_color(theme.foreground)
            .child(status)
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .child(SharedString::from(composed(&staged.name).into_owned())),
            )
            .children(size.map(|size| {
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(size)
            }))
            .child(
                look::row_icon_button(
                    SharedString::from(format!("remove-file-{}", staged.id)),
                    Lucide::X,
                    (t.remove_named)(&staged.name),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.remove_attachment(&id, window, cx)
                })),
            )
    }

    /// Draws a token of the composer: an attachment's chip, or a file
    /// mention.
    pub(super) fn token_renderer(
        &self,
    ) -> impl Fn(&InlineTokenContext, &mut Window, &mut App) -> AnyElement + 'static {
        let chips: Rc<HashMap<String, ChipView>> = Rc::new(
            self.attachments
                .items()
                .iter()
                .map(|staged| {
                    let view = ChipView {
                        name: staged.name.clone().into(),
                        size: staged
                            .size_bytes()
                            .map(|bytes| attachments::format_size(bytes, self.locale).into()),
                        preview: staged.preview.clone(),
                        kind: staged.kind,
                        preparing: staged.state == State::Preparing,
                    };
                    (staged.context_id(), view)
                })
                .collect(),
        );
        move |token, window, cx| {
            if tern_protocol::context_links::contains(token.token().text()) {
                attachment_chip(token, chips.get(token.token().id().as_ref()), cx)
                    .into_any_element()
            } else {
                mention_chip(token, window, cx).into_any_element()
            }
        }
    }

    /// Asks for the images of the rows and the queue that are not fetched
    /// yet, and reads the images steps opened.
    pub(super) fn load_sent_images(&mut self, cx: &mut Context<Self>) {
        let mut wanted = Vec::new();
        {
            let mut images = self.sent_images.borrow_mut();
            let rows = self.rows.iter().flat_map(|row| match row {
                Row::Message { images: refs, .. } => {
                    refs.iter().map(|image| image.id.to_string()).collect()
                }
                _ => Vec::new(),
            });
            // Queued messages show their images too, before they are sent.
            let queued = self
                .thread
                .queued_messages()
                .into_iter()
                .flat_map(|message| message.attachments)
                .filter(|sent| sent.image)
                .map(|sent| sent.id.to_owned());
            for id in rows.chain(queued) {
                if let std::collections::hash_map::Entry::Vacant(entry) =
                    images.entry(SharedString::from(id.clone()))
                {
                    entry.insert(SentImage::Loading);
                    wanted.push(id);
                }
            }
        }
        for id in wanted {
            cx.emit(ThreadViewEvent::LoadAttachment(id));
        }
        // The images steps opened are read for their thumbnails, once each.
        let folder = self.folder.clone();
        for row in self.rows.iter() {
            if let Row::Work(group) = row {
                for path in group.images.iter() {
                    if let Some(path) = steps::image_path(path, folder.as_deref()) {
                        images::preload(&images::ViewerItem::file(path), cx);
                    }
                }
            }
        }
    }

    /// Takes the bytes of a sent image or a page, or why they did not load.
    pub fn attachment_bytes(
        &mut self,
        id: String,
        result: Result<Vec<u8>, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(result) = self.page_bytes(&id, result, cx) else {
            return;
        };
        let image = result
            .ok()
            .and_then(|bytes| Some(SentImage::Ready(preview(&bytes)?, ratio(&bytes))))
            .unwrap_or(SentImage::Failed);
        self.sent_images.borrow_mut().insert(id.into(), image);
        cx.notify();
    }
}

/// The width over the height of the image in `bytes`, or 1 when unknown.
pub(super) fn ratio(bytes: &[u8]) -> f32 {
    image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()
        .and_then(|reader| reader.into_dimensions().ok())
        .filter(|(_, height)| *height > 0)
        .map(|(width, height)| width as f32 / height as f32)
        .unwrap_or(1.)
}

/// Which corners of a cell are the shape's, rounded: top left, top right,
/// bottom left and bottom right.
type Corners = [Option<Pixels>; 4];

/// `element` with `corners` rounded.
fn round<E: Styled + gpui_kit::prelude::FluentBuilder>(element: E, corners: Corners) -> E {
    let [top_left, top_right, bottom_left, bottom_right] = corners;
    element
        .when_some(top_left, |this, radius| this.rounded_tl(radius))
        .when_some(top_right, |this, radius| this.rounded_tr(radius))
        .when_some(bottom_left, |this, radius| this.rounded_bl(radius))
        .when_some(bottom_right, |this, radius| this.rounded_br(radius))
}

/// One sent image, filling its cell: the image, a spinner while it
/// loads, or a mark when it could not. GPUI clips to a rectangle, so the
/// cell and its image round the shape's corners themselves.
fn sent_cell(
    id: SharedString,
    image: &SentImageRef,
    state: SentImage,
    corners: Corners,
    open: Option<(&images::Items, usize, &WeakEntity<ThreadView>)>,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    let cell = div()
        .id(id)
        .relative()
        .overflow_hidden()
        .bg(theme.background)
        .flex()
        .items_center()
        .justify_center()
        .text_color(theme.muted_foreground);
    let cell = round(cell, corners);
    match state {
        SentImage::Ready(preview, _) => {
            let tooltip = image.name.clone();
            let picture = round(
                img(preview.clone())
                    .size_full()
                    .object_fit(ObjectFit::Cover),
                corners,
            );
            let cell = cell
                .child(picture)
                .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx));
            match open {
                Some((items, index, view)) => images::viewable(cell, items, index, view),
                None => cell,
            }
        }
        SentImage::Loading => cell.child(Spinner::new().small().color(theme.muted_foreground)),
        SentImage::Failed => cell.child(Icon::new(Lucide::ImageOff).size_4()),
    }
}

/// The images a sent message carries, above its bubble, as upstream's
/// standalone media: a lone image 192px tall in its own shape, and several
/// as a collage in one rounded shape split by hairlines. Each is as tall
/// while it loads as once it shows, so the row keeps its height. With text
/// under them, the corner by the bubble tightens as upstream's does.
pub(super) fn sent_images(
    row: &SharedString,
    refs: &[SentImageRef],
    cache: &SentImages,
    above_text: bool,
    view: &WeakEntity<ThreadView>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let cache = cache.borrow();
    let state = |image: &SentImageRef| cache.get(&image.id).cloned().unwrap_or(SentImage::Loading);
    // The viewer steps through the message's images, less those that did
    // not load, as upstream's.
    let viewable: Vec<usize> = (0..refs.len())
        .filter(|&index| !matches!(state(&refs[index]), SentImage::Failed))
        .collect();
    let gallery: images::Items = viewable
        .iter()
        .map(|&index| images::ViewerItem::sent(&refs[index].id, &refs[index].name))
        .collect();
    let r = Some(px(SENT_RADIUS));
    let tight = Some(px(if above_text { 6. } else { SENT_RADIUS }));
    let cell = |index: usize, corners: Corners| {
        let image = &refs[index];
        let open = viewable
            .iter()
            .position(|&shown| shown == index)
            .map(|at| (&gallery, at, view));
        sent_cell(
            SharedString::from(format!("sent-image-{row}-{index}")),
            image,
            state(image),
            corners,
            open,
            cx,
        )
    };
    let shape = |element: Div| {
        element
            .flex_none()
            .rounded(px(SENT_RADIUS))
            .when(above_text, |this| this.rounded_br(px(6.)))
            .border_1()
            .border_color(theme.border)
    };
    if refs.len() == 1 {
        let width = match state(&refs[0]) {
            SentImage::Ready(_, ratio) => {
                (SENT_TALL * ratio).clamp(SENT_TALL / 2., SENT_WIDE * 1.5)
            }
            _ => SENT_WIDE * 0.8,
        };
        return shape(div().w(px(width)).h(px(SENT_TALL)))
            .child(cell(0, [r, r, r, tight]).size_full())
            .into_any_element();
    }
    // The hairlines are the collage's fill showing between its cells.
    let collage = shape(v_flex().w(px(SENT_WIDE)).gap_px().bg(theme.border));
    let half = SENT_TALL / 2.;
    let collage = match refs.len() {
        2 => collage.child(
            h_flex()
                .h(px(SENT_TALL))
                .gap_px()
                .child(cell(0, [r, None, r, None]).flex_1().h_full())
                .child(cell(1, [None, r, None, tight]).flex_1().h_full()),
        ),
        3 => collage.child(
            h_flex()
                .h(px(SENT_TALL))
                .gap_px()
                .child(
                    cell(0, [r, None, r, None])
                        .flex_basis(px(0.))
                        .flex_grow(3.)
                        .h_full(),
                )
                .child(
                    v_flex()
                        .flex_basis(px(0.))
                        .flex_grow(2.)
                        .h_full()
                        .gap_px()
                        .child(cell(1, [None, r, None, None]).flex_1().w_full())
                        .child(cell(2, [None, None, None, tight]).flex_1().w_full()),
                ),
        ),
        count => collage.children((0..count).step_by(2).map(|first| {
            let top = first == 0;
            let bottom = first + 2 >= count;
            let pair = first + 1 < count;
            let at = |on: bool, radius: Option<Pixels>| if on { radius } else { None };
            let left = [
                at(top, r),
                at(top && !pair, r),
                at(bottom, r),
                at(bottom && !pair, tight),
            ];
            let row = h_flex()
                .h(px(half))
                .gap_px()
                .child(cell(first, left).flex_1().h_full());
            if pair {
                let right = [None, at(top, r), None, at(bottom, tight)];
                row.child(cell(first + 1, right).flex_1().h_full())
            } else {
                row
            }
        })),
    };
    collage.into_any_element()
}

/// The group the view's root is, for [`drop_highlight`].
pub(super) fn drop_group() -> &'static str {
    DROP_GROUP
}

/// Lights the composer card while files are dragged over the view.
pub(super) fn drop_highlight(card: Stateful<Div>, cx: &App) -> Stateful<Div> {
    let ring = cx.theme().ring;
    card.group_drag_over::<ExternalPaths>(DROP_GROUP, move |style| style.border_color(ring))
}
