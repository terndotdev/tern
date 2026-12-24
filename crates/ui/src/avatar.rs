//! A person's picture, as T3 Code's `PullRequestActorAvatar`: a small
//! circle with their picture in it, or the first letter of their login on a
//! muted circle while the picture loads, when it fails and when there is
//! none. Shared by every view that lists GitHub's people.
//!
//! GPUI's `img()` reads a URL through the app's HTTP client, and tern sets
//! none, so the pictures are read here instead: each address once per run,
//! only over `https`, with no token or cookie, a few at a time off the UI
//! thread, within a size and a time. The circle is the same size whatever
//! happens, so a row does not move when its picture arrives.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::pictures::cover;

#[cfg(test)]
mod tests;

/// The circle's size, upstream's `size-4`.
pub const SIZE: f32 = 16.;
/// The largest picture read, so a wrong address cannot fill memory. GitHub's
/// pictures are a few tens of kilobytes.
const BYTE_LIMIT: u64 = 1024 * 1024;
/// How long one picture may take, from connecting to the last byte.
const TIME_LIMIT: Duration = Duration::from_secs(15);
/// How many pictures are read at once. Each holds a background thread while
/// it waits on the network, so a long list does not take them all.
const AT_ONCE: usize = 4;
/// How many redirects a picture may follow, each over `https` too.
const REDIRECTS: u32 = 3;

/// A person's picture in a circle, or their initial until it is there.
#[derive(IntoElement)]
pub struct Avatar {
    login: SharedString,
    url: Option<SharedString>,
    size: Pixels,
    ring: bool,
}

impl Avatar {
    /// `login`'s picture at `url`; `None` for someone with none, such as a
    /// deleted account.
    pub fn new(login: impl Into<SharedString>, url: Option<impl Into<SharedString>>) -> Self {
        Self {
            login: login.into(),
            url: url.map(Into::into),
            size: px(SIZE),
            ring: false,
        }
    }

    /// The circle's size, [`SIZE`] unless set.
    pub fn size(mut self, size: Pixels) -> Self {
        self.size = size;
        self
    }

    /// A 1px ring in the page's color, which keeps overlapping pictures
    /// apart, upstream's `ring-1 ring-background`.
    pub fn ring(mut self) -> Self {
        self.ring = true;
        self
    }
}

impl RenderOnce for Avatar {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let picture = self.url.as_ref().and_then(|url| picture(url, cx));
        let theme = cx.theme();
        let (muted, muted_foreground) = (theme.muted, theme.muted_foreground);
        let letter = SharedString::from(initial(&self.login));
        let size = self.size;
        let fallback = move || {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(muted_foreground)
                // Upstream's `text-3xs`, 10px in a 16px circle.
                .text_size(size * 0.625)
                .font_weight(FontWeight::SEMIBOLD)
                .child(letter.clone())
                .into_any_element()
        };
        let circle = div()
            .size(size)
            .rounded_full()
            .overflow_hidden()
            .bg(muted)
            .when(self.ring, |this| {
                this.border_1().border_color(theme.background)
            })
            .child(match picture {
                // A picture that does not decode shows the letter too.
                Some(image) => img(cover(&image, gpui_kit::size(size, size)))
                    .size_full()
                    .rounded_full()
                    .object_fit(ObjectFit::Cover)
                    .with_fallback(fallback)
                    .into_any_element(),
                None => fallback(),
            });
        div()
            .relative()
            .flex_none()
            .size(size)
            .child(circle)
            // GitHub's hairline, around the picture and not over it.
            .when(!self.ring, |this| {
                this.child(
                    div()
                        .absolute()
                        .top(px(-1.))
                        .left(px(-1.))
                        .size(size + px(2.))
                        .rounded_full()
                        .border_1()
                        .border_color(crate::theme::github_avatar_edge(theme.is_dark())),
                )
            })
    }
}

/// The first letter of `login`, in upper case, as upstream shows it.
pub fn initial(login: &str) -> String {
    login
        .chars()
        .next()
        .map(|letter| letter.to_uppercase().collect())
        .unwrap_or_default()
}

/// The picture at `url` once it has been read, and starts reading it the
/// first time it is asked for.
fn picture(url: &SharedString, cx: &mut App) -> Option<Arc<Image>> {
    let (image, start) = cx.update_default_global(|pictures: &mut Pictures, _| {
        (pictures.want(url), pictures.next_batch())
    });
    for url in start {
        read(url, cx);
    }
    image
}

/// Reads `url` on a background thread, keeps what came back, starts the
/// next picture waiting and draws the windows again with it.
fn read(url: SharedString, cx: &mut App) {
    let agent = cx.default_global::<Pictures>().agent.clone();
    let task = cx.background_executor().spawn({
        let url = url.clone();
        async move { fetch(&agent, &url) }
    });
    cx.spawn(async move |cx| {
        let image = task.await;
        cx.update(|cx| {
            let start = cx.update_default_global(|pictures: &mut Pictures, _| {
                pictures.finish(&url, image);
                pictures.next_batch()
            });
            for url in start {
                read(url, cx);
            }
            cx.refresh_windows();
        });
    })
    .detach();
}

/// The picture at `url`, or `None` when it cannot be read or is not one.
/// ureq blocks, so this runs on a background thread.
fn fetch(agent: &ureq::Agent, url: &str) -> Option<Arc<Image>> {
    let mut response = agent.get(url).call().ok()?;
    let bytes = response
        .body_mut()
        .with_config()
        .limit(BYTE_LIMIT)
        .read_to_vec()
        .ok()?;
    let format = format(&bytes)?;
    Some(Arc::new(Image::from_bytes(format, bytes)))
}

/// An agent that reads pictures only over `https`, within the limits, with
/// no cookie store and no header of tern's beyond ureq's own.
fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .https_only(true)
        .timeout_global(Some(TIME_LIMIT))
        .max_redirects(REDIRECTS)
        .build()
        .into()
}

/// The format of a picture from its first bytes: the raster formats GitHub
/// serves pictures in. Anything else, an SVG included, is not shown.
pub(crate) fn format(bytes: &[u8]) -> Option<ImageFormat> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(ImageFormat::Png)
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(ImageFormat::Jpeg)
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some(ImageFormat::Gif)
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        Some(ImageFormat::Webp)
    } else {
        None
    }
}

/// Whether `url` may be read: an `https` address with a host.
pub(crate) fn readable(url: &str) -> bool {
    url.get(..8)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://"))
        && url[8..]
            .split(['/', '?', '#'])
            .next()
            .is_some_and(|host| !host.is_empty())
}

/// Where a picture is.
#[derive(Clone)]
pub(crate) enum State {
    /// Waiting for a turn to be read.
    Waiting,
    Reading,
    Ready(Arc<Image>),
    /// It could not be read or is not a picture. It is not tried again this
    /// run, so a host that refuses is asked once.
    Failed,
}

/// Every picture asked for this run, by address, and the ones waiting.
pub(crate) struct Pictures {
    pub(crate) states: HashMap<SharedString, State>,
    waiting: VecDeque<SharedString>,
    reading: usize,
    agent: ureq::Agent,
}

impl Default for Pictures {
    fn default() -> Self {
        Self {
            states: HashMap::new(),
            waiting: VecDeque::new(),
            reading: 0,
            agent: agent(),
        }
    }
}

impl Global for Pictures {}

impl Pictures {
    /// The picture at `url` if it is there. The first time an address is
    /// asked for it waits its turn, or fails at once if it may not be read.
    pub(crate) fn want(&mut self, url: &SharedString) -> Option<Arc<Image>> {
        match self.states.get(url) {
            Some(State::Ready(image)) => Some(image.clone()),
            Some(_) => None,
            None => {
                let state = if readable(url) {
                    self.waiting.push_back(url.clone());
                    State::Waiting
                } else {
                    State::Failed
                };
                self.states.insert(url.clone(), state);
                None
            }
        }
    }

    /// The pictures to start reading now, so no more than [`AT_ONCE`] are
    /// out together.
    pub(crate) fn next_batch(&mut self) -> Vec<SharedString> {
        let mut start = Vec::new();
        while self.reading < AT_ONCE {
            let Some(url) = self.waiting.pop_front() else {
                break;
            };
            self.states.insert(url.clone(), State::Reading);
            self.reading += 1;
            start.push(url);
        }
        start
    }

    /// Keeps what reading `url` gave.
    pub(crate) fn finish(&mut self, url: &SharedString, image: Option<Arc<Image>>) {
        self.reading = self.reading.saturating_sub(1);
        let state = image.map_or(State::Failed, State::Ready);
        self.states.insert(url.clone(), state);
    }
}
