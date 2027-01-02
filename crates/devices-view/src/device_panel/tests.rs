use std::sync::Arc;

use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, RenderImage,
    Styled as _, TestAppContext, VisualTestContext, Window, div, px, size,
};
use tern_devices::server::DeviceCallError;
use tern_protocol::device::{DeviceKeyboard, DevicePlatform};

use super::{DevicePanel, NoteCame, PanelDevice};
use crate::prefs::Prefs;

/// A window with the tab of a device, until it is closed.
struct Tab {
    open: Option<Entity<DevicePanel>>,
}

impl Render for Tab {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().children(self.open.clone())
    }
}

/// A window `width` by 600 with the tab of an Android device without a frame,
/// so only its round corners are drawn over it, with nothing of Xcode's.
fn tab(width: f32, cx: &mut TestAppContext) -> (Entity<Tab>, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(Prefs {
            device_frame: false,
            simulator_keyboard: DeviceKeyboard::Hardware,
            xcode_path: None,
            save_device_frame: |_, _| {},
            save_simulator_keyboard: |_, _| {},
            save_xcode_path: |_, _| {},
        });
    });
    let (tab, cx) = cx.add_window_view(|_, cx| {
        let device = PanelDevice {
            name: "Pixel".into(),
            id: "pixel".into(),
            platform: DevicePlatform::Android,
            host_id: "local".into(),
            host_kind: None,
            host_diagnostics: None,
        };
        Tab {
            open: Some(cx.new(|cx| DevicePanel::new(device, None, cx))),
        }
    });
    resize(width, cx);
    (tab, cx)
}

fn resize(width: f32, cx: &mut VisualTestContext) {
    cx.simulate_resize(size(px(width), px(600.)));
    cx.run_until_parked();
    // What the frame let go of goes with the next update.
    cx.update(|_, _| {});
}

/// The pictures of the frame the tab keeps, the latest last.
fn overlays(tab: &Entity<Tab>, cx: &mut VisualTestContext) -> Vec<Arc<RenderImage>> {
    tab.read_with(cx, |tab, cx| {
        let overlays = tab.open.iter().flat_map(|panel| &panel.read(cx).overlays);
        overlays.map(|(_, image)| image.clone()).collect()
    })
}

/// Which of `images` the window holds in the GPU's memory.
fn held(images: &[Arc<RenderImage>], cx: &mut VisualTestContext) -> Vec<bool> {
    let holds = |image: &Arc<RenderImage>, window: &Window| window.has_image_atlas_entry(image);
    cx.update(|window, _| images.iter().map(|image| holds(image, window)).collect())
}

#[gpui_kit::test]
fn the_gpu_holds_only_the_frame_drawn_at_the_size_it_shows(cx: &mut TestAppContext) {
    let (tab, cx) = tab(500., cx);
    for width in [400., 300., 260., 220.] {
        resize(width, cx);
        let overlays = overlays(&tab, cx);
        let latest = overlays.len() - 1;
        assert!(latest > 0);
        let drawn: Vec<_> = (0..=latest).map(|at| at == latest).collect();
        assert_eq!(held(&overlays, cx), drawn);
    }
}

#[gpui_kit::test]
fn a_closed_tab_lets_go_of_its_frame(cx: &mut TestAppContext) {
    let (tab, cx) = tab(500., cx);
    let kept = overlays(&tab, cx);
    assert!(held(&kept, cx).contains(&true));
    tab.update(cx, |tab, cx| {
        tab.open = None;
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|_, _| {});
    assert!(!held(&kept, cx).contains(&true));
    let left: Vec<_> = kept.iter().map(Arc::downgrade).collect();
    drop(kept);
    assert!(left.iter().all(|image| image.upgrade().is_none()));
}

#[gpui_kit::test]
fn a_note_is_taken_as_it_came_and_not_one_from_before(cx: &mut TestAppContext) {
    let (tab, cx) = tab(900., cx);
    let panel = tab.read_with(cx, |tab, _| tab.open.clone().unwrap());
    let failed = |why: &str| DeviceCallError::Other(why.into());
    panel.update(cx, |panel, cx| {
        // The tab shows it over the screen, and the user leaves it there.
        panel.set_error(&failed("the device stays on"), cx);
        let _ = panel.finish_action(Err(failed("the setting stays")), cx);
        // The tools say that themselves, to who sees them.
        assert!(panel.take_note(NoteCame::SettingFailed, true, cx).is_none());
        let (setting, is_failure) = panel.take_note(NoteCame::SettingFailed, false, cx).unwrap();
        assert!(
            setting.contains("the setting stays") && is_failure,
            "{setting}"
        );
        let (before, _) = panel.take_note(NoteCame::Note, false, cx).unwrap();
        assert!(before.contains("the device stays on"), "{before}");
        // Each is said once.
        for came in [NoteCame::SettingFailed, NoteCame::Note] {
            assert!(panel.take_note(came, false, cx).is_none(), "{came:?}");
        }
    });
}
