//! A simulator's frame around its screen, as Simulator.app draws it from the
//! DeviceKit chrome Xcode installs: where the screen sits in it, where its
//! buttons go, how it turns with the screen, and where a touch on it lands on
//! the screen.
//!
//! A chrome's `chrome.json` gives the bezel's width on each side of the
//! screen and the buttons on its edges, in points. The screen is the size its
//! device profile gives, in points, so the bezel keeps its width whatever the
//! screen's size.

use serde_json::Value;
use tern_protocol::device::DevicePlatform;

/// A rectangle, from its top left.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn right(&self) -> f32 {
        self.x + self.width
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }

    fn union(self, other: Rect) -> Rect {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        Rect::new(
            x,
            y,
            self.right().max(other.right()) - x,
            self.bottom().max(other.bottom()) - y,
        )
    }

    pub(crate) fn moved(self, dx: f32, dy: f32) -> Rect {
        Rect::new(self.x + dx, self.y + dy, self.width, self.height)
    }

    /// This rectangle, `by` longer on every side.
    pub fn grown(self, by: f32) -> Rect {
        Rect::new(
            self.x - by,
            self.y - by,
            self.width + 2. * by,
            self.height + 2. * by,
        )
    }

    pub fn scaled(self, scale: f32) -> Rect {
        Rect::new(
            self.x * scale,
            self.y * scale,
            self.width * scale,
            self.height * scale,
        )
    }

    /// This rectangle in a `width` by `height` box, once the box is turned
    /// `degrees` clockwise: 0, 90, -90 or 180.
    fn turned(self, degrees: i32, width: f32, height: f32) -> Rect {
        match degrees {
            90 => Rect::new(height - self.bottom(), self.x, self.height, self.width),
            -90 => Rect::new(self.y, width - self.right(), self.height, self.width),
            180 => Rect::new(
                width - self.right(),
                height - self.bottom(),
                self.width,
                self.height,
            ),
            _ => self,
        }
    }
}

/// How wide a bezel is on each side of the screen.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Insets {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

/// The edge of the device a button is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Top,
    Right,
    Bottom,
    Left,
}

/// Where along its edge a button is measured from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    /// From the edge's top or left end.
    Leading,
    Center,
    /// From its bottom or right end.
    Trailing,
}

/// A button on the device's edge, as its chrome places it.
#[derive(Debug, Clone, PartialEq)]
pub struct ChromeButton {
    /// The name of its image in the chrome bundle.
    pub image: String,
    pub edge: Edge,
    pub align: Align,
    /// How far along the edge it is from where `align` measures.
    pub along: f32,
    /// How far its inner side is inside the device's edge. The rest of it
    /// sticks out.
    pub inset: f32,
    /// Drawn over the bezel, like a Home button, rather than under it.
    pub on_top: bool,
}

/// What a chrome draws the device's body from, by image name.
#[derive(Debug, Clone, PartialEq)]
pub enum ChromeArt {
    /// One picture of the whole device, cut into nine so its corners keep
    /// their size as the edges stretch.
    Composite(String),
    /// Corners and edges as separate pictures, clockwise from the top left
    /// corner: corners keep their size and edges stretch.
    Pieces([String; 8]),
}

/// A device's frame from its DeviceKit chrome.
#[derive(Debug, Clone, PartialEq)]
pub struct Chrome {
    pub identifier: String,
    pub art: ChromeArt,
    pub bezel: Insets,
    /// How round the outside of the body's corners is.
    pub corner_radius: f32,
    pub buttons: Vec<ChromeButton>,
}

/// Reads a chrome bundle's `chrome.json`.
pub fn chrome(json: &Value) -> Option<Chrome> {
    let images = &json["images"];
    let name = |key: &str| images[key].as_str().map(str::to_owned);
    let number = |value: &Value| value.as_f64().map(|value| value as f32);
    let art = match name("composite") {
        Some(composite) => ChromeArt::Composite(composite),
        None => ChromeArt::Pieces([
            name("topLeft")?,
            name("top")?,
            name("topRight")?,
            name("right")?,
            name("bottomRight")?,
            name("bottom")?,
            name("bottomLeft")?,
            name("left")?,
        ]),
    };
    let sizing = &images["sizing"];
    let bezel = Insets {
        left: number(&sizing["leftWidth"])?,
        top: number(&sizing["topHeight"])?,
        right: number(&sizing["rightWidth"])?,
        bottom: number(&sizing["bottomHeight"])?,
    };
    let buttons = json["inputs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|input| input["type"].as_str() == Some("button"))
        .filter_map(|input| {
            let edge = match input["anchor"].as_str()? {
                "top" => Edge::Top,
                "right" => Edge::Right,
                "bottom" => Edge::Bottom,
                "left" => Edge::Left,
                _ => return None,
            };
            let align = match input["align"].as_str()? {
                "leading" => Align::Leading,
                "center" => Align::Center,
                "trailing" => Align::Trailing,
                _ => return None,
            };
            let offsets = &input["offsets"]["normal"];
            let (x, y) = (number(&offsets["x"])?, number(&offsets["y"])?);
            // An offset is where the button's inner side is from its edge,
            // outward on the right and bottom.
            let (along, inset) = match edge {
                Edge::Top => (x, y),
                Edge::Bottom => (x, -y),
                Edge::Left => (y, x),
                Edge::Right => (y, -x),
            };
            Some(ChromeButton {
                image: input["image"].as_str()?.to_owned(),
                edge,
                align,
                along,
                inset,
                on_top: input["onTop"].as_bool() == Some(true),
            })
        })
        .collect();
    Some(Chrome {
        identifier: json["identifier"].as_str()?.to_owned(),
        art,
        bezel,
        corner_radius: number(&json["paths"]["simpleOutsideBorder"]["cornerRadiusX"]).unwrap_or(0.),
        buttons,
    })
}

/// A frame laid out around a screen as built, before it turns. Its
/// rectangles share one unit, the screen's points when the chrome's.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameLayout {
    /// The size of everything drawn, buttons included.
    pub width: f32,
    pub height: f32,
    /// The device's body, which its art fills.
    pub body: Rect,
    pub screen: Rect,
    /// Where each button goes, in the order given; `None` for one that
    /// cannot go on its edge.
    pub buttons: Vec<Option<Rect>>,
}

impl FrameLayout {
    /// The screen alone, with no frame.
    pub fn bare(width: f32, height: f32) -> Self {
        let screen = Rect::new(0., 0., width, height);
        Self {
            width,
            height,
            body: screen,
            screen,
            buttons: Vec::new(),
        }
    }

    /// A `width` by `height` screen in a body `bezel` wider each way, with
    /// `buttons` and the size of each one's image.
    pub fn framed(
        bezel: Insets,
        width: f32,
        height: f32,
        buttons: &[(&ChromeButton, f32, f32)],
    ) -> Self {
        let body = Rect::new(
            0.,
            0.,
            bezel.left + width + bezel.right,
            bezel.top + height + bezel.bottom,
        );
        let screen = Rect::new(bezel.left, bezel.top, width, height);
        let buttons: Vec<Option<Rect>> = buttons
            .iter()
            .map(|(button, width, height)| button_rect(body, button, *width, *height))
            .collect();
        Self::enclosing(body, screen, buttons)
    }

    /// A `width` by `height` screen in the body `profile` draws around it,
    /// with its buttons. The unit is the screen's. The picture of an emulator
    /// that lies on its side comes wider than tall, so its body lies so too,
    /// with the buttons of its right side on top.
    pub fn profile(profile: &ShapeProfile, width: f32, height: f32) -> Self {
        if width > height {
            return Self::profile(profile, height, width).turned(-90);
        }
        let unit = ShapeProfile::unit(width, height);
        let edge = profile.bezel * unit;
        let body = Rect::new(0., 0., width + 2. * edge, height + 2. * edge);
        let screen = Rect::new(edge, edge, width, height);
        let (center_x, center_y) = (body.width / 2., body.height / 2.);
        let (thickness, reach) = (PROFILE_BUTTON * unit, PROFILE_BUTTON_REACH * unit);
        let buttons = profile
            .buttons
            .iter()
            .map(|button| {
                let (offset, length) = (button.offset * unit, button.length * unit);
                Some(match button.edge {
                    ProfileEdge::Top => {
                        Rect::new(center_x + offset - length / 2., -reach, length, thickness)
                    }
                    // The profile's y runs up.
                    ProfileEdge::Left => {
                        Rect::new(-reach, center_y - offset - length / 2., thickness, length)
                    }
                    ProfileEdge::Right => Rect::new(
                        body.right() + reach - thickness,
                        center_y - offset - length / 2.,
                        thickness,
                        length,
                    ),
                })
            })
            .collect();
        Self::enclosing(body, screen, buttons)
    }

    /// The layout of `body`, `screen` and `buttons`, moved so everything
    /// starts at the origin.
    fn enclosing(body: Rect, screen: Rect, buttons: Vec<Option<Rect>>) -> Self {
        let bounds = buttons
            .iter()
            .flatten()
            .fold(body, |all, &one| all.union(one));
        let (dx, dy) = (-bounds.x, -bounds.y);
        Self {
            width: bounds.width,
            height: bounds.height,
            body: body.moved(dx, dy),
            screen: screen.moved(dx, dy),
            buttons: buttons
                .into_iter()
                .map(|button| button.map(|rect| rect.moved(dx, dy)))
                .collect(),
        }
    }

    /// The layout turned `degrees` clockwise with the screen: 0, 90, -90 or
    /// 180.
    pub fn turned(&self, degrees: i32) -> Self {
        let turn = |rect: Rect| rect.turned(degrees, self.width, self.height);
        let (width, height) = match degrees {
            90 | -90 => (self.height, self.width),
            _ => (self.width, self.height),
        };
        Self {
            width,
            height,
            body: turn(self.body),
            screen: turn(self.screen),
            buttons: self.buttons.iter().map(|button| button.map(turn)).collect(),
        }
    }

    /// Its width over its height.
    pub fn aspect(&self) -> f32 {
        if self.height > 0. {
            self.width / self.height
        } else {
            0.
        }
    }

    /// Where a point on the frame, from 0 to 1 across it each way, is on the
    /// screen, from 0 to 1 across it each way. Off the screen, the numbers
    /// fall outside that range.
    pub fn screen_point(&self, x: f32, y: f32) -> (f32, f32) {
        if self.screen.width <= 0. || self.screen.height <= 0. {
            return (-1., -1.);
        }
        (
            (x * self.width - self.screen.x) / self.screen.width,
            (y * self.height - self.screen.y) / self.screen.height,
        )
    }

    /// The point on the screen a touch at `(x, y)` on the frame lands on,
    /// or `None` when it lands on the bezel or a button.
    pub fn touch(&self, x: f32, y: f32) -> Option<(f32, f32)> {
        let (x, y) = self.screen_point(x, y);
        ((0. ..=1.).contains(&x) && (0. ..=1.).contains(&y)).then_some((x, y))
    }
}

/// The screen's long side in a [`ShapeProfile`]'s unit, upstream's
/// `SCREEN_HEIGHT`.
const PROFILE_SCREEN_HEIGHT: f32 = 2.2;
/// How wide the rim along the body's edge is.
const PROFILE_RIM: f32 = 0.008;
/// How thick a button is, and how far it stands out past the body, which
/// covers the rest of it.
const PROFILE_BUTTON: f32 = 0.024;
const PROFILE_BUTTON_REACH: f32 = 0.012;

/// How round an Android screen is, as a part of its shorter side: the 14% by
/// which upstream cuts the black that an emulator sends in its round corners
/// (`resolveDeviceMiniPlayerCornerRadius`).
pub const ANDROID_ROUNDNESS: f32 = 0.14;

/// The edge a profile's button is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileEdge {
    Left,
    Right,
    Top,
}

/// A button of a [`ShapeProfile`]: its middle `offset` from the middle of
/// its edge, up or right, and its `length`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProfileButton {
    pub edge: ProfileEdge,
    pub offset: f32,
    pub length: f32,
}

/// The body tern draws around a screen when it has no picture of the device's
/// own, seen from the front. Its lengths are in a unit where the screen's long
/// side is 2.2.
///
/// The kinds, their buttons and the unit are upstream's
/// (`upstream/packages/client-runtime/src/device/shapeProfile.ts`). Its bezel
/// is as wide as the ones Xcode has, and its corners are as round as today's
/// devices, so a screen hardly moves when its own frame comes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShapeProfile {
    /// How far the body reaches past the screen on each side.
    pub bezel: f32,
    /// How round the screen's corners are, as a part of its shorter side.
    pub roundness: f32,
    pub buttons: &'static [ProfileButton],
}

impl ShapeProfile {
    /// How many of the screen's units one of the profile's is, for a screen
    /// `width` by `height`: the profile measures against its long side.
    pub fn unit(width: f32, height: f32) -> f32 {
        width.max(height) / PROFILE_SCREEN_HEIGHT
    }

    /// The radius of the corners of a `width` by `height` screen, in its unit.
    pub fn screen_radius(&self, width: f32, height: f32) -> f32 {
        self.roundness * width.min(height)
    }

    /// How wide the rim along the body's edge is for a `width` by `height`
    /// screen, in its unit.
    pub fn rim(width: f32, height: f32) -> f32 {
        PROFILE_RIM * Self::unit(width, height)
    }
}

const fn profile_button(edge: ProfileEdge, offset: f32, length: f32) -> ProfileButton {
    ProfileButton {
        edge,
        offset,
        length,
    }
}

pub const IOS_PHONE_SHAPE: ShapeProfile = ShapeProfile {
    bezel: 0.045,
    roundness: 0.14,
    buttons: &[
        profile_button(ProfileEdge::Right, 0.35, 0.3),
        profile_button(ProfileEdge::Left, 0.48, 0.18),
        profile_button(ProfileEdge::Left, 0.22, 0.18),
    ],
};

pub const IOS_TABLET_SHAPE: ShapeProfile = ShapeProfile {
    bezel: 0.08,
    roundness: 0.035,
    buttons: &[
        profile_button(ProfileEdge::Top, 0.5, 0.15),
        profile_button(ProfileEdge::Right, 0.78, 0.13),
        profile_button(ProfileEdge::Right, 0.58, 0.13),
    ],
};

pub const ANDROID_PHONE_SHAPE: ShapeProfile = ShapeProfile {
    bezel: 0.045,
    roundness: ANDROID_ROUNDNESS,
    buttons: &[
        profile_button(ProfileEdge::Right, 0.2, 0.24),
        profile_button(ProfileEdge::Right, 0.65, 0.32),
    ],
};

/// The profile of a device by its platform, its name and its screen's
/// width over height upright: a tablet by name, or by a screen at least
/// 0.6 as wide as tall when its name does not say.
pub fn shape_profile(
    platform: DevicePlatform,
    name: &str,
    portrait_aspect: f32,
) -> &'static ShapeProfile {
    let words: Vec<String> = name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .map(str::to_ascii_lowercase)
        .collect();
    let named = |wanted: &[&str]| words.iter().any(|word| wanted.contains(&word.as_str()));
    let tablet =
        named(&["ipad", "tablet"]) || (!named(&["iphone", "phone"]) && portrait_aspect >= 0.6);
    match (platform, tablet) {
        (DevicePlatform::Ios, false) => &IOS_PHONE_SHAPE,
        // Upstream's Android tablet differs from the iPad's only in color.
        (_, true) => &IOS_TABLET_SHAPE,
        (DevicePlatform::Android, false) => &ANDROID_PHONE_SHAPE,
    }
}

/// Where `button`, with a `width` by `height` image, goes on `body`, or
/// `None` when the image does not run along its edge.
fn button_rect(body: Rect, button: &ChromeButton, width: f32, height: f32) -> Option<Rect> {
    let lengthwise = match button.edge {
        Edge::Top | Edge::Bottom => width >= height,
        Edge::Left | Edge::Right => height >= width,
    };
    if !lengthwise || width <= 0. || height <= 0. {
        return None;
    }
    let along = |length: f32, extent: f32| match button.align {
        Align::Leading => button.along,
        Align::Center => (length - extent) / 2. + button.along,
        Align::Trailing => length + button.along - extent,
    };
    Some(match button.edge {
        Edge::Top => Rect::new(
            body.x + along(body.width, width),
            body.y + button.inset - height,
            width,
            height,
        ),
        Edge::Bottom => Rect::new(
            body.x + along(body.width, width),
            body.bottom() - button.inset,
            width,
            height,
        ),
        Edge::Left => Rect::new(
            body.x + button.inset - width,
            body.y + along(body.height, height),
            width,
            height,
        ),
        Edge::Right => Rect::new(
            body.right() - button.inset,
            body.y + along(body.height, height),
            width,
            height,
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The iPhone 17 Pro's chrome, cut to what tern reads.
    fn phone() -> Value {
        json!({
            "identifier": "com.apple.dt.devicekit.chrome.phone11",
            "images": {
                "topLeft": "Phone TL", "top": "Phone Top", "topRight": "Phone TR",
                "right": "Phone Right", "bottomRight": "Phone BR", "bottom": "Phone Base",
                "bottomLeft": "Phone BL", "left": "Phone Left", "composite": "PhoneComposite",
                "sizing": { "leftWidth": 18, "rightWidth": 18, "topHeight": 18, "bottomHeight": 18 }
            },
            "paths": { "simpleOutsideBorder": { "cornerRadiusX": 80, "cornerRadiusY": 80 } },
            "inputs": [
                { "name": "volume-up", "type": "button", "image": "Vol BTN", "onTop": false,
                  "anchor": "left", "align": "leading",
                  "offsets": { "normal": { "x": 8, "y": 221 }, "rollover": { "x": 3, "y": 221 } } },
                { "name": "power", "type": "button", "image": "X_Power BTN", "onTop": false,
                  "anchor": "right", "align": "leading",
                  "offsets": { "normal": { "x": -8, "y": 262 } } }
            ]
        })
    }

    #[test]
    fn reads_a_chrome() {
        let chrome = chrome(&phone()).unwrap();
        assert_eq!(chrome.art, ChromeArt::Composite("PhoneComposite".into()));
        assert_eq!(chrome.bezel.left, 18.);
        assert_eq!(chrome.corner_radius, 80.);
        // Offsets point out of the device on the right and bottom.
        assert_eq!(
            (chrome.buttons[0].edge, chrome.buttons[0].along),
            (Edge::Left, 221.)
        );
        assert_eq!(chrome.buttons[0].inset, 8.);
        assert_eq!(chrome.buttons[1].inset, 8.);
        // An older chrome has no composite, only pieces.
        let mut old = phone();
        old["images"].as_object_mut().unwrap().remove("composite");
        let ChromeArt::Pieces(pieces) = super::chrome(&old).unwrap().art else {
            panic!("pieces");
        };
        assert_eq!(pieces[0], "Phone TL");
        assert_eq!(pieces[7], "Phone Left");
        assert_eq!(super::chrome(&json!({})), None);
    }

    #[test]
    fn the_screen_sits_inside_the_bezel_and_buttons_stick_out() {
        let chrome = chrome(&phone()).unwrap();
        let buttons: Vec<_> = vec![
            (&chrome.buttons[0], 16., 64.),
            (&chrome.buttons[1], 16., 101.),
        ];
        let layout = FrameLayout::framed(chrome.bezel, 402., 874., &buttons);
        // Each button sticks out 8 points past its edge.
        assert_eq!((layout.width, layout.height), (438. + 16., 910.));
        assert_eq!(layout.body, Rect::new(8., 0., 438., 910.));
        assert_eq!(layout.screen, Rect::new(26., 18., 402., 874.));
        assert_eq!(layout.buttons[0], Some(Rect::new(0., 221., 16., 64.)));
        assert_eq!(layout.buttons[1], Some(Rect::new(438., 262., 16., 101.)));
    }

    #[test]
    fn a_button_lies_along_its_edge() {
        let button = |edge, align, along| ChromeButton {
            image: "B".into(),
            edge,
            align,
            along,
            inset: 8.,
            on_top: false,
        };
        let bezel = Insets::default();
        let top = button(Edge::Top, Align::Trailing, -90.);
        let home = ChromeButton {
            inset: 90.,
            ..button(Edge::Bottom, Align::Center, 0.)
        };
        let sideways = button(Edge::Left, Align::Leading, 100.);
        let layout = FrameLayout::framed(
            bezel,
            1000.,
            800.,
            &[(&top, 111., 16.), (&home, 66., 66.), (&sideways, 63., 16.)],
        );
        // Measured from the right end, its inner side 8 inside the top.
        assert_eq!(layout.buttons[0], Some(Rect::new(799., 0., 111., 16.)));
        assert_eq!(layout.screen.y, 8.);
        // Centered, 90 up from the bottom.
        assert_eq!(layout.buttons[1], Some(Rect::new(467., 718., 66., 66.)));
        // A button drawn across its edge is left out.
        assert_eq!(layout.buttons[2], None);
    }

    #[test]
    fn the_frame_turns_with_the_screen() {
        let bezel = Insets {
            left: 26.,
            top: 14.,
            right: 22.,
            bottom: 14.,
        };
        let layout = FrameLayout::framed(bezel, 466., 678., &[]);
        assert_eq!(layout.turned(0), layout);
        // A quarter clockwise: the left side goes to the top.
        let right = layout.turned(90);
        assert_eq!((right.width, right.height), (706., 514.));
        assert_eq!(right.screen, Rect::new(14., 26., 678., 466.));
        // A quarter the other way: the left side goes to the bottom.
        let left = layout.turned(-90);
        assert_eq!(left.screen, Rect::new(14., 22., 678., 466.));
        let upside_down = layout.turned(180);
        assert_eq!(upside_down.screen, Rect::new(22., 14., 466., 678.));
        assert_eq!(layout.turned(90).turned(90), upside_down);
    }

    // The buttons of an emulator on its side were drawn away from its body.
    #[test]
    fn a_profiles_buttons_stay_on_its_body_as_an_emulator_turns() {
        let phone = (&ANDROID_PHONE_SHAPE, 1080., 2400.);
        let tablet = (&IOS_TABLET_SHAPE, 1600., 2560.);
        for (profile, short, long) in [phone, tablet] {
            for (width, height) in [(short, long), (long, short)] {
                let layout = FrameLayout::profile(profile, width, height);
                let screen = (layout.screen.width, layout.screen.height);
                assert_eq!(screen, (width, height));
                let body = layout.body;
                for button in layout.buttons.iter().flatten() {
                    // It lies over one edge, within that edge's length.
                    let over = |edge: f32, from: f32, to: f32| from < edge && edge < to;
                    let (right, bottom) = (button.right(), button.bottom());
                    let side = over(body.x, button.x, right) || over(body.right(), button.x, right);
                    let side = side && button.y > body.y && bottom < body.bottom();
                    let top = over(body.y, button.y, bottom);
                    let top = top && button.x > body.x && right < body.right();
                    assert!(side || top, "{button:?} is off {body:?}");
                }
            }
        }
        // On its side, the right side is on top.
        let turned = FrameLayout::profile(&ANDROID_PHONE_SHAPE, 2400., 1080.);
        assert!(turned.buttons.iter().flatten().all(|button| button.y == 0.));
    }

    #[test]
    fn touches_land_on_the_screen_only() {
        let bezel = Insets {
            left: 14.,
            top: 28.,
            right: 14.,
            bottom: 28.,
        };
        let layout = FrameLayout::framed(bezel, 100., 200., &[]);
        assert_eq!((layout.width, layout.height), (128., 256.));
        assert_eq!(layout.touch(0.5, 0.5), Some((0.5, 0.5)));
        // The screen's top left corner.
        assert_eq!(layout.touch(14. / 128., 28. / 256.), Some((0., 0.)));
        // The bezel takes no touch.
        assert_eq!(layout.touch(0.05, 0.5), None);
        assert_eq!(layout.touch(0.5, 0.01), None);
        // A drag that left the screen still says where it went.
        let (x, _) = layout.screen_point(0., 0.5);
        assert!(x < 0.);
        // Turned, the screen moves inside the frame.
        let turned = layout.turned(90);
        assert_eq!(turned.touch(28. / 256., 14. / 128.), Some((0., 0.)));
        // With no frame, the whole picture is the screen.
        assert_eq!(FrameLayout::bare(100., 200.).touch(0., 1.), Some((0., 1.)));
    }
}
