use gpui_kit::{AppContext as _, Entity, TestAppContext};
use tern_devices::device::ScreenConfig;
use tern_devices::mini_player::CORNER_RADIUS;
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

#[gpui_kit::test]
fn an_emulator_has_terns_frame_from_the_start(cx: &mut TestAppContext) {
    let panel = open(DevicePlatform::Android, "Pixel", cx);
    panel.read_with(cx, |panel, _| {
        assert!(matches!(panel.look(true).frame, Frame::Profile));
        assert!(matches!(panel.look(false).frame, Frame::None));
    });
}

#[cfg(target_os = "macos")]
mod xcode {
    use std::sync::Arc;

    use tern_devices::device::ScreenShape;

    use super::*;
    use crate::device_art::{DeviceArt, cache};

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
        let art = Arc::new(DeviceArt::of_shapes(shapes));
        panel.update(cx, |panel, _| {
            panel._reading = None;
            panel.art = Some(art);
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
