//! What is drawn around the device's screen, and how round its corners are.
//!
//! A simulator's are read from Xcode, on macOS. Until they are, and for a
//! device Xcode says nothing of, the corners are those of the closest kind of
//! device. The frame tern draws itself is only for a device that has no other:
//! while Xcode's may still come, the screen stands alone where the frame leaves
//! it, so no frame shows in place of another.

#[cfg(target_os = "macos")]
use std::path::PathBuf;
#[cfg(target_os = "macos")]
use std::sync::Arc;

use gpui_kit::*;
use tern_devices::device::ScreenShape;
use tern_devices::device_frame::{FrameLayout, Rect, ShapeProfile, shape_profile};
use tern_devices::{mini_player, server as device_server};
use tern_protocol::device::DevicePlatform;

use super::DevicePanel;
use crate::corners;
#[cfg(target_os = "macos")]
use crate::device_art::{Art, LoadedChrome, Overlay};

/// The frame drawn around the screen.
pub(super) enum Frame {
    /// The setting is off, or tern does not know yet which one it is.
    None,
    /// The body tern draws itself, a [`ShapeProfile`]'s.
    Profile,
    #[cfg(target_os = "macos")]
    Chrome(Arc<LoadedChrome>),
}

/// How the screen is drawn: its frame and its corners, as the device is built,
/// before it turns.
pub(super) struct Look {
    pub(super) layout: FrameLayout,
    /// How far it turns clockwise: 0, 90, -90 or 180.
    pub(super) degrees: i32,
    /// The screen's corner radii in the layout's unit, clockwise from the top
    /// left.
    pub(super) radii: [f32; 4],
    pub(super) frame: Frame,
    /// The PDF of the screen's exact outline.
    #[cfg(target_os = "macos")]
    mask: Option<PathBuf>,
}

impl Look {
    /// The radii of the corners as the screen is turned, clockwise from the top
    /// left, when a unit of the layout is drawn `scale` big.
    pub(super) fn corners(&self, scale: f32) -> [f32; 4] {
        let mut radii = self.radii;
        radii.rotate_right(self.degrees.rem_euclid(360) as usize / 90);
        radii.map(|radius| radius * scale)
    }

    /// The picture that lies over the screen at a size in pixels, with
    /// `background` around the device. A square screen alone needs none, and
    /// tern's own frame has none: the screen is square under such a picture, and
    /// its corners would reach past those of the body, which lies below.
    #[cfg(target_os = "macos")]
    pub(super) fn overlay(&self, background: Hsla, width: u32, height: u32) -> Option<Overlay> {
        let square = self.mask.is_none() && self.radii == [0.; 4];
        let art = match &self.frame {
            Frame::Chrome(loaded) => Art::Chrome(loaded.clone()),
            Frame::None if !square => Art::Bare,
            Frame::None | Frame::Profile => return None,
        };
        let page = Rgba::from(background);
        Some(Overlay {
            layout: self.layout.clone(),
            degrees: self.degrees,
            art,
            mask: self.mask.clone(),
            radii: self.radii,
            background: [page.r, page.g, page.b, page.a],
            width,
            height,
        })
    }

    /// The body tern draws, when it is this look's frame, to lie under the
    /// screen: its buttons, and the face with a rim along its edge. Its corners
    /// go around the screen's at the bezel's width.
    pub(super) fn body(&self, scale: f32) -> Vec<Div> {
        if !matches!(self.frame, Frame::Profile) {
            return Vec::new();
        }
        let shown = self.layout.turned(self.degrees);
        let place = |rect: Rect| {
            let rect = rect.scaled(scale);
            div()
                .absolute()
                .left(px(rect.x))
                .top(px(rect.y))
                .w(px(rect.width))
                .h(px(rect.height))
        };
        let rim = tern_ui::theme::device_rim();
        let screen = shown.screen;
        let bezel = (shown.body.width - screen.width) / 2. * scale;
        let corners = self.corners(scale).map(|radius| radius + bezel);
        let width = ShapeProfile::rim(screen.width, screen.height) * scale;
        let body = corners::round(place(shown.body), corners)
            .border(px(width.max(1.)))
            .border_color(rim)
            .bg(tern_ui::theme::device_face());
        let buttons = shown.buttons.iter().flatten();
        buttons
            .map(|button| place(*button).rounded_full().bg(rim))
            .chain([body])
            .collect()
    }
}

impl DevicePanel {
    /// The size of the frames the hub sends, and how far the picture is
    /// turned from them: by the picture on screen when there is one, else by
    /// the hub's report. Before that, a simulator's own screen is upright.
    pub(super) fn sent(&self) -> ((f32, f32), i32) {
        #[cfg(target_os = "macos")]
        if let Some(frame) = &self.frame {
            return (frame.sent_size(), frame.degrees);
        }
        if let Some(screen) = &self.screen {
            return ((screen.width, screen.height), screen.rotation());
        }
        #[cfg(target_os = "macos")]
        if let Some(art) = &self.art
            && let Some(shape) = tern_devices::device::only_screen(&art.shapes)
        {
            return ((shape.width, shape.height), 0);
        }
        ((9., 19.5), 0)
    }

    /// What Xcode says of the screen that shows.
    fn shape(&self) -> Option<&ScreenShape> {
        #[cfg(target_os = "macos")]
        {
            let ((width, height), _) = self.sent();
            tern_devices::device::shape_for(&self.art.as_ref()?.shapes, width, height)
        }
        // There is no Xcode elsewhere.
        #[cfg(not(target_os = "macos"))]
        None
    }

    /// Xcode's frame for the screen that shows.
    #[cfg(target_os = "macos")]
    fn chrome(&self) -> Option<&Arc<LoadedChrome>> {
        let identifier = self.shape()?.chrome.as_deref()?;
        self.art.as_ref()?.chrome(identifier)
    }

    /// Whether Xcode's frame may still come: it is being read, or the device
    /// folds and the hub has not said yet which of its screens shows.
    #[cfg(target_os = "macos")]
    fn frame_unknown(&self) -> bool {
        let Some(art) = &self.art else {
            return true;
        };
        self.frame.is_none() && self.screen.is_none() && !art.shapes.is_empty() && {
            self.shape().is_none()
        }
    }

    /// Whether a simulator's frame is drawn without Xcode's chrome for its
    /// screen, which the user may want to point tern at Xcode for. Away from
    /// macOS there is no Xcode to point at, so the menu offers none.
    pub(super) fn xcode_frame_missing(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.platform == DevicePlatform::Ios && !self.frame_unknown() && self.chrome().is_none()
        }
        #[cfg(not(target_os = "macos"))]
        false
    }

    /// How the screen is drawn, in the device's frame when `framed`.
    pub(super) fn look(&self, framed: bool) -> Look {
        let ((width, height), degrees) = self.sent();
        let shape = self.shape();
        // The chrome measures in points; without a shape, pixels will do.
        let (width, height) = shape.map_or((width, height), ScreenShape::points);
        let portrait = width.min(height) / width.max(height).max(1.);
        let profile = shape_profile(self.platform, &self.name, portrait);
        let radii = shape.map_or([profile.screen_radius(width, height); 4], |shape| {
            shape.radii.map(|radius| radius / shape.scale)
        });
        let (layout, frame) = if framed && has_frame(self.platform) {
            self.framed(profile, width, height)
        } else {
            (FrameLayout::bare(width, height), Frame::None)
        };
        Look {
            layout,
            degrees,
            radii,
            frame,
            #[cfg(target_os = "macos")]
            mask: shape.and_then(|shape| self.art.as_ref()?.mask(shape)),
        }
    }

    /// A `width` by `height` screen in its frame.
    fn framed(&self, profile: &ShapeProfile, width: f32, height: f32) -> (FrameLayout, Frame) {
        #[cfg(target_os = "macos")]
        if let Some(chrome) = self.chrome() {
            return (chrome.layout(width, height), Frame::Chrome(chrome.clone()));
        }
        let layout = FrameLayout::profile(profile, width, height);
        #[cfg(target_os = "macos")]
        if self.frame_unknown() {
            return (layout, Frame::None);
        }
        (layout, Frame::Profile)
    }

    /// How many times as wide as it is tall the picture is drawn: the
    /// screen alone when `bare`, else with the device's frame when the
    /// setting shows it.
    pub fn screen_aspect(&self, bare: bool, cx: &App) -> f32 {
        let look = self.look(!bare && crate::prefs::get(cx).device_frame);
        look.layout.turned(look.degrees).aspect()
    }

    /// The radii of the corners of the card with the screen drawn `width`
    /// wide, without the device's frame, clockwise from the top left.
    pub fn card_radii(&self, width: f32) -> [f32; 4] {
        let look = self.look(false);
        let shown = look.layout.turned(look.degrees);
        if shown.width <= 0. {
            return mini_player::corner_radii([0.; 4]);
        }
        let scale = width / shown.width;
        mini_player::corner_radii(match self.platform {
            DevicePlatform::Android => {
                [mini_player::android_radius(width, shown.height * scale); 4]
            }
            DevicePlatform::Ios => look.corners(scale),
        })
    }
}

/// Whether a device of `platform` is drawn in a frame here. A simulator's
/// screen shows only on macOS, and what stands in its place elsewhere has none.
fn has_frame(platform: DevicePlatform) -> bool {
    platform == DevicePlatform::Android || device_server::IOS_LIVE_VIEW_AVAILABLE
}

#[cfg(test)]
mod tests;
