use gpui_kit::{AppContext as _, Entity, TestAppContext};
use tern_devices::device::ScreenConfig;
use tern_devices::mini_player::{CORNER_RADIUS, Card, Size};
use tern_protocol::device::{DeviceKeyboard, DevicePlatform};

use super::Frame;
use crate::device_panel::{DevicePanel, PanelDevice};
use crate::prefs::Prefs;

/// The panel of a device named `name`, as it opens: nothing of the device was
/// read or received.
fn open(platform: DevicePlatform, name: &str, cx: &mut TestAppContext) -> Entity<DevicePanel> {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(Prefs {
            device_frame: true,
            simulator_keyboard: DeviceKeyboard::Hardware,
            // Nothing is there, so no test depends on the Xcode of this Mac.
            xcode_path: Some("/nowhere/Xcode.app".into()),
            save_device_frame: |_, _| {},
            save_simulator_keyboard: |_, _| {},
            save_xcode_path: |_, _| {},
        });
        cx.new(|cx| {
            let device = PanelDevice {
                name: name.into(),
                id: name.into(),
                platform,
                host_id: "local".into(),
                host_kind: None,
                host_diagnostics: None,
            };
            DevicePanel::new(device, None, cx)
        })
    })
}

/// Has the device say that its frames are `width` by `height`.
fn report(panel: &Entity<DevicePanel>, width: f32, height: f32, cx: &mut TestAppContext) {
    let screen = ScreenConfig {
        width,
        height,
        ..ScreenConfig::default()
    };
    panel.update(cx, |panel, cx| panel.set_screen(screen, cx));
}

fn card(panel: &Entity<DevicePanel>, width: f32, cx: &mut TestAppContext) -> [f32; 4] {
    let radii = panel.read_with(cx, |panel, _| panel.card_radii(width));
    radii.map(|radius| (radius * 10.).round() / 10.)
}

#[gpui_kit::test]
fn an_android_card_is_round_by_its_shorter_side(cx: &mut TestAppContext) {
    let panel = open(DevicePlatform::Android, "Pixel", cx);
    // Also before its first frame.
    assert_eq!(card(&panel, 300., cx), [42.; 4]);
    report(&panel, 1080., 2400., cx);
    assert_eq!(card(&panel, 300., cx), [42.; 4]);
    // The smallest card, and one in an area smaller than that.
    assert_eq!(card(&panel, 240., cx), [33.6; 4]);
    assert_eq!(card(&panel, 60., cx), [CORNER_RADIUS; 4]);
    // Turned, its height is the shorter side: 200 and 150.
    report(&panel, 2400., 1200., cx);
    assert_eq!(card(&panel, 400., cx), [28.; 4]);
    assert_eq!(card(&panel, 300., cx), [21.; 4]);
}

/// Where the device is on a card 400 wide, whose height goes by the shape it
/// is drawn in.
fn on_card(panel: &Entity<DevicePanel>, cx: &mut TestAppContext) -> (Size, Card) {
    panel.read_with(cx, |panel, cx| {
        let size = Size {
            width: 400.,
            height: 400. / panel.screen_aspect(cx),
        };
        (size, panel.card(size, cx))
    })
}

#[gpui_kit::test]
fn a_card_has_the_frame_while_the_setting_is_on(cx: &mut TestAppContext) {
    let panel = open(DevicePlatform::Android, "Pixel", cx);
    for (width, height) in [(1080., 2400.), (2400., 1080.)] {
        cx.update(|cx| cx.global_mut::<Prefs>().device_frame = true);
        report(&panel, width, height, cx);
        let (size, card) = on_card(&panel, cx);
        assert!(card.framed);
        let (body, screen) = (card.body, card.screen);
        assert!((screen.width / screen.height - width / height).abs() < 0.001);
        assert!(body.x < screen.x && screen.right() < body.right());
        assert!(body.y < screen.y && screen.bottom() < body.bottom());
        // Its buttons are on the right, and on top once it is on its side.
        if width < height {
            assert!(body.right() < size.width && body.y == 0.);
        } else {
            assert!(body.y > 0. && (body.right() - size.width).abs() < 0.001);
        }

        cx.update(|cx| cx.global_mut::<Prefs>().device_frame = false);
        let (size, card) = on_card(&panel, cx);
        assert!(!card.framed);
        assert!((size.width / size.height - width / height).abs() < 0.001);
        assert_eq!(
            (card.screen.width, card.screen.height),
            (size.width, size.height)
        );
    }
}

#[gpui_kit::test]
fn an_emulator_has_terns_frame_from_the_start(cx: &mut TestAppContext) {
    let panel = open(DevicePlatform::Android, "Pixel", cx);
    panel.read_with(cx, |panel, _| {
        assert!(matches!(panel.look(true).frame, Frame::Profile));
        assert!(matches!(panel.look(false).frame, Frame::None));
    });
}

// Not on Linux, Windows: only macOS has the Xcode that a simulator's look is read from.
#[cfg(target_os = "macos")]
mod xcode {
    use std::sync::Arc;

    use tern_devices::device::ScreenShape;
    use tern_devices::device_frame::{Chrome, ChromeArt, Insets};

    use super::*;
    use crate::device_art::{DeviceArt, LoadedChrome, cache};
    use crate::device_panel::look::Look;

    /// An iPhone's own screen, with corners of 60 points.
    fn phone() -> ScreenShape {
        ScreenShape {
            width: 1200.,
            height: 2600.,
            radii: [180.; 4],
            scale: 3.,
            chrome: None,
            mask: None,
            built_in: true,
        }
    }

    fn read(panel: &Entity<DevicePanel>, shapes: Vec<ScreenShape>, cx: &mut TestAppContext) {
        show(panel, DeviceArt::of_shapes(shapes), cx);
    }

    fn show(panel: &Entity<DevicePanel>, art: DeviceArt, cx: &mut TestAppContext) {
        panel.update(cx, |panel, _| {
            panel._reading = None;
            panel.art = Some(Arc::new(art));
        });
    }

    // Opening a simulator showed tern's own frame for a moment, and then
    // Xcode's in its place.
    #[gpui_kit::test]
    fn terns_frame_waits_until_xcode_is_known_to_have_none(cx: &mut TestAppContext) {
        let panel = open(DevicePlatform::Ios, "iPhone", cx);
        panel.read_with(cx, |panel, _| {
            assert!(matches!(panel.look(true).frame, Frame::None));
            assert!(!panel.xcode_frame_missing());
        });
        read(&panel, Vec::new(), cx);
        panel.read_with(cx, |panel, _| {
            assert!(matches!(panel.look(true).frame, Frame::Profile));
            assert!(panel.xcode_frame_missing());
        });
    }

    /// Xcode's frame `bezel` around the screen, with corners of `radius`.
    fn chrome(bezel: Insets, radius: f32) -> Arc<LoadedChrome> {
        Arc::new(LoadedChrome {
            chrome: Chrome {
                identifier: "frame".into(),
                art: ChromeArt::Composite("Body".into()),
                bezel,
                corner_radius: radius,
                buttons: Vec::new(),
            },
            resources: "/nowhere".into(),
            buttons: Vec::new(),
        })
    }

    // The conversation shows past the body's corners on the card, so nothing of
    // the screen may reach there, nor may a gap show inside the frame.
    #[gpui_kit::test]
    fn the_bezel_hides_the_whole_curve_of_a_screen_on_the_card(cx: &mut TestAppContext) {
        let even = |bezel| Insets {
            left: bezel,
            top: bezel,
            right: bezel,
            bottom: bezel,
        };
        // As an iPhone 17's, and as the cover screen's of one that folds, whose
        // left side is nearly square.
        let folds = Insets {
            left: 26.,
            top: 14.,
            right: 22.,
            bottom: 14.,
        };
        let phones = [
            (even(18.), 80., [186.; 4]),
            (folds, 80., [24., 177., 177., 24.]),
        ];
        for (bezel, outer, radii) in phones {
            let panel = open(DevicePlatform::Ios, "iPhone", cx);
            let shape = ScreenShape {
                radii,
                chrome: Some("frame".into()),
                ..phone()
            };
            let mut art = DeviceArt::of_shapes(vec![shape]);
            art.chromes = vec![chrome(bezel, outer)];
            show(&panel, art, cx);
            for degrees in [0, 90, -90, 180] {
                panel.read_with(cx, |panel, _| {
                    let look = Look {
                        degrees,
                        ..panel.look(true)
                    };
                    let (own, cut) = (look.corners(2.), look.corners_under_frame(2.));
                    let shown = look.layout.turned(degrees);
                    let least = (shown.screen.x - shown.body.x).min(shown.screen.y - shown.body.y);
                    for (own, cut) in own.into_iter().zip(cut) {
                        // Rounder than this, a gap would show.
                        assert!(cut <= own, "{cut} {own}");
                        // The middles of both curves, from the body's corner.
                        let depth = 1. - std::f32::consts::FRAC_1_SQRT_2;
                        let (body, screen) = (2. * outer * depth, 2. * least + cut * depth);
                        assert!(own < 20. || screen > body, "{screen} {body}");
                    }
                });
            }
        }
    }

    // It would be drawn over the conversation.
    #[gpui_kit::test]
    fn no_color_lies_around_a_device_on_the_card(cx: &mut TestAppContext) {
        let panel = open(DevicePlatform::Ios, "iPhone", cx);
        read(&panel, vec![phone()], cx);
        panel.read_with(cx, |panel, _| {
            assert!(panel.look(false).overlay(None, 100, 200).is_none());
            let page = Some(tern_ui::theme::device_face());
            assert!(panel.look(false).overlay(page, 100, 200).is_some());
        });
    }

    #[gpui_kit::test]
    fn the_corners_are_a_phones_until_the_devices_own_are_read(cx: &mut TestAppContext) {
        let panel = open(DevicePlatform::Ios, "iPhone", cx);
        assert_eq!(card(&panel, 400., cx), [56.; 4]);
        // The hub has not said how big the screen is yet.
        read(&panel, vec![phone()], cx);
        assert_eq!(card(&panel, 400., cx), [60.; 4]);
        report(&panel, 1200., 2600., cx);
        assert_eq!(card(&panel, 200., cx), [30.; 4]);
    }

    #[gpui_kit::test]
    fn a_simulator_that_opens_again_has_its_corners_at_once(cx: &mut TestAppContext) {
        let phones = || Arc::new(DeviceArt::of_shapes(vec![phone()]));
        cx.update(|cx| {
            cache::keep("seen", Some("/nowhere/Xcode.app"), phones(), cx);
            cache::keep("elsewhere", Some("/other/Xcode.app"), phones(), cx);
        });
        let panel = open(DevicePlatform::Ios, "seen", cx);
        assert_eq!(card(&panel, 400., cx), [60.; 4]);
        // What is current is not read again, which would find no Xcode here.
        cx.run_until_parked();
        assert_eq!(card(&panel, 400., cx), [60.; 4]);
        // Another Xcode can draw the same simulator otherwise.
        let panel = open(DevicePlatform::Ios, "elsewhere", cx);
        assert_eq!(card(&panel, 400., cx), [56.; 4]);
    }

    #[gpui_kit::test]
    fn a_device_that_folds_has_no_frame_until_its_screen_is_known(cx: &mut TestAppContext) {
        let inner = ScreenShape {
            width: 2000.,
            height: 2800.,
            ..phone()
        };
        let panel = open(DevicePlatform::Ios, "iPhone", cx);
        read(&panel, vec![phone(), inner], cx);
        panel.read_with(cx, |panel, _| {
            assert!(matches!(panel.look(true).frame, Frame::None));
            assert!(!panel.xcode_frame_missing());
        });
        report(&panel, 2000., 2800., cx);
        // Neither screen names a frame of Xcode's.
        panel.read_with(cx, |panel, _| {
            assert!(matches!(panel.look(true).frame, Frame::Profile));
        });
    }
}
