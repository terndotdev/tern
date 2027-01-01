//! A sent message's text with its chips in its lines, as upstream's
//! `UserMessageContextChips`: an image's opens the image viewer among the
//! message's images, a file's opens the file in the panel, and a thread's
//! opens the thread. `tern_conversation::message_context` decides which links
//! become chips, and a link that does not shows as its label; [`chip_text`]
//! gives the text as a [`ChipText`], and
//! [`message_chips`](crate::message_chips) draws each chip in the text view.

use std::sync::Arc;

use gpui_kit::base;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::text::TextViewState;
use gpui_kit::*;
use tern_conversation::SentAttachment;
use tern_conversation::message_context::{self, Chip, Part};
use tern_l10n::Locale;
use tern_protocol::command::ContextRecord;
use tern_protocol::ids::ThreadId;

use crate::images::{ImageAsk, ImageHost, Images, Items, SentImage, SentImageRef, ViewerItem};
use crate::message_chips::{ChipLook, MessageChips, chip_link};
use crate::{message_menu, user_messages};

/// The view a message's chips show in: it opens the images through its
/// [`ImageHost`] and names and opens threads as the user's messages do
/// ([`user_messages::Host`]), and it opens a file the message carries and a
/// link in its text, and says how large a file is as the composer does.
pub trait Host: ImageHost + user_messages::Host {
    /// Opens the file the message carries as `attachment`, named
    /// `file_name`.
    fn open_attachment(&mut self, attachment: String, file_name: String, cx: &mut Context<Self>);

    /// Opens `href`, a link in the message's text. `other_way` is a
    /// shift-click, which opens a web page the other way from the user's
    /// choice.
    fn open_link(href: &str, other_way: bool, window: &mut Window, cx: &mut App);

    /// How large a file of `bytes` is, as a chip says it in `locale`.
    fn size_label(bytes: u64, locale: Locale) -> String;
}

/// A user message's text with its chips, ready for a text view.
#[derive(Debug, Clone, PartialEq)]
pub struct ChipText {
    /// The text as Markdown, its words escaped and each chip a link the
    /// text view draws.
    source: SharedString,
    chips: Arc<[MessageChip]>,
}

impl ChipText {
    /// The text `source`, as Markdown with each of `chips` a link
    /// [`message_chips::chip_link`](crate::message_chips::chip_link) wrote.
    pub fn new(source: SharedString, chips: Arc<[MessageChip]>) -> Self {
        Self { source, chips }
    }

    /// The Markdown its text view draws.
    pub fn source(&self) -> &SharedString {
        &self.source
    }

    /// The attachments its chips stand for.
    pub fn attachments(&self) -> impl Iterator<Item = &SharedString> {
        self.chips.iter().filter_map(|chip| match chip {
            MessageChip::Image { attachment, .. } | MessageChip::File { attachment, .. } => {
                Some(attachment)
            }
            _ => None,
        })
    }
}

/// What a chip in a message's text stands for.
#[derive(Debug, Clone, PartialEq)]
pub enum MessageChip {
    Image {
        attachment: SharedString,
        name: SharedString,
        size: SharedString,
    },
    File {
        attachment: SharedString,
        /// Its whole name, which it opens under.
        file_name: SharedString,
        /// Its name as the chip shows it.
        name: SharedString,
        size: SharedString,
    },
    Thread {
        thread: ThreadId,
        title: SharedString,
    },
    /// A file mention, which the message has always shown on a fill.
    Mention { name: SharedString },
}

/// `text` with its chips and thread links, or `None` when it shows as plain
/// text. `context` and `attachments` are the message's, and `V` the view it
/// shows in.
pub fn chip_text<V: Host>(
    text: &str,
    context: &[ContextRecord],
    attachments: &[SentAttachment<'_>],
    locale: Locale,
) -> Option<ChipText> {
    let parts = message_context::parts(text, context, attachments);
    if !message_context::has_inline_elements(&parts) {
        return None;
    }
    let mut source = String::with_capacity(text.len());
    let mut chips = Vec::new();
    let last = parts.len() - 1;
    for (index, part) in parts.into_iter().enumerate() {
        match part {
            Part::ThreadLink { href, label } => {
                source.push_str(&message_context::thread_markdown(&href, &label))
            }
            Part::Text(words) => {
                // Markdown has no break to give a line break at either end.
                let mut words = words.as_str();
                if index == 0 {
                    words = words.trim_start_matches(['\n', '\r']);
                }
                if index == last {
                    words = words.trim_end();
                }
                let (shown, mentions) = V::show_mentions(words);
                let mut at = 0;
                for mention in mentions {
                    let line_start = index == 0 && at == 0;
                    source.push_str(&message_context::escape(
                        &shown[at..mention.start],
                        line_start,
                    ));
                    let name = &shown[mention.clone()];
                    source.push_str(&chip_link(chips.len(), name));
                    chips.push(MessageChip::Mention {
                        name: name.to_owned().into(),
                    });
                    at = mention.end;
                }
                let line_start = index == 0 && at == 0;
                source.push_str(&message_context::escape(&shown[at..], line_start));
            }
            Part::Chip(chip) => {
                let chip = match chip {
                    Chip::Image {
                        attachment,
                        name,
                        size_bytes,
                    } => MessageChip::Image {
                        attachment: attachment.to_owned().into(),
                        name: name.into(),
                        size: V::size_label(size_bytes, locale).into(),
                    },
                    Chip::File {
                        attachment,
                        file_name,
                        name,
                        size_bytes,
                    } => MessageChip::File {
                        attachment: attachment.to_owned().into(),
                        file_name: file_name.to_owned().into(),
                        name: name.into(),
                        size: V::size_label(size_bytes, locale).into(),
                    },
                    Chip::Thread { thread, title } => MessageChip::Thread {
                        thread: thread.clone(),
                        title: title.to_owned().into(),
                    },
                };
                let label = match &chip {
                    MessageChip::Image { name, .. }
                    | MessageChip::File { name, .. }
                    | MessageChip::Mention { name } => name,
                    MessageChip::Thread { title, .. } => title,
                };
                source.push_str(&chip_link(chips.len(), label));
                chips.push(chip);
            }
        }
    }
    Some(ChipText::new(source.into(), chips.into()))
}

/// The text of the message `id` with its chips in its lines. `sent` are
/// the message's images, which an image's chip opens the viewer among.
pub fn chip_text_view<V: Host>(
    id: &SharedString,
    text: &ChipText,
    sent: &[SentImageRef],
    images: &Images,
    view: &WeakEntity<V>,
    marked: Option<&Entity<TextViewState>>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let cache = images.sent.borrow();
    let state = |attachment: &SharedString| cache.get(attachment).cloned();
    // The viewer steps through the message's images, less those that did
    // not load, as the images above the bubble do.
    let gallery: Arc<[(SharedString, SharedString)]> = sent
        .iter()
        .filter(|image| !matches!(state(&image.id), Some(SentImage::Failed)))
        .map(|image| (image.id.clone(), image.name.clone()))
        .collect();
    let looks: Arc<[ChipLook]> = text
        .chips
        .iter()
        .map(|chip| match chip {
            MessageChip::Image {
                attachment,
                name,
                size,
            } => ChipLook::Image {
                name: name.clone(),
                size: size.clone(),
                preview: match state(attachment) {
                    Some(SentImage::Ready(preview, _)) => Some(preview),
                    _ => None,
                },
            },
            MessageChip::File { name, size, .. } => ChipLook::File {
                name: name.clone(),
                size: size.clone(),
            },
            MessageChip::Thread { thread, title } => ChipLook::Thread {
                // The thread's own title, as it is now, as upstream's.
                title: V::thread_title(thread, cx)
                    .map(SharedString::from)
                    .unwrap_or_else(|| title.clone()),
            },
            MessageChip::Mention { name } => ChipLook::Mention { name: name.clone() },
        })
        .collect();
    let clickable: Arc<[bool]> = text
        .chips
        .iter()
        .map(|chip| match chip {
            MessageChip::Image { attachment, .. } => {
                gallery.iter().any(|(image, _)| image == attachment)
            }
            MessageChip::File { .. } => true,
            // Only a thread of this server opens here.
            MessageChip::Thread { thread, .. } => V::thread_title(thread, cx).is_some(),
            MessageChip::Mention { .. } => false,
        })
        .collect();
    let (chips, view, asks) = (text.chips.clone(), view.clone(), images.asks.clone());
    let on_click = Arc::new(move |index: usize, window: &mut Window, cx: &mut App| {
        match chips.get(index) {
            Some(MessageChip::Image { attachment, .. }) => {
                let Some(at) = gallery.iter().position(|(image, _)| image == attachment) else {
                    return;
                };
                let items: Items = gallery
                    .iter()
                    .map(|(id, name)| ViewerItem::sent(id, name))
                    .collect();
                asks.send(ImageAsk::View { items, index: at }, cx);
            }
            Some(MessageChip::File {
                attachment,
                file_name,
                ..
            }) => {
                let (attachment, file_name) = (attachment.to_string(), file_name.to_string());
                // The view outlives its rows, so the update only fails while it closes.
                let _ = view.update(cx, |view, cx| {
                    view.open_attachment(attachment, file_name, cx)
                });
            }
            Some(MessageChip::Thread { thread, .. }) => V::open_thread(thread.clone(), window, cx),
            Some(MessageChip::Mention { .. }) | None => {}
        }
    });
    let style = base::text::TextViewStyle::default()
        .with_foreground(theme.foreground)
        .with_muted_foreground(theme.muted_foreground)
        .with_link(theme.link)
        .with_selection(theme.selection)
        .with_dark(theme.is_dark());
    // A message with matches in its text is drawn from the state find marks.
    match marked {
        Some(state) => base::text::TextView::new(state),
        None => base::text::TextView::markdown(
            SharedString::from(format!("chips-{id}")),
            text.source.clone(),
        ),
    }
    .selectable(false)
    .style(style)
    .plugin(MessageChips::new(id.clone(), looks, clickable, on_click))
    .on_link_click(|href, event, window, cx| {
        if message_menu::is_right_click(event) {
            message_menu::note_link(href, cx);
        } else {
            V::open_link(href, event.modifiers().shift, window, cx);
        }
    })
    .into_any_element()
}
