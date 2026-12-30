//! The device tab's list on a fake server's devices, without a server:
//! `cargo run -p tern-devices-view --example device_list`. Nothing it shows
//! is a real device, and its buttons reach no server.

use std::rc::Rc;

use gpui_kit::component::Theme;
use gpui_kit::*;
use tern_devices_view::device_list::DeviceList;
use tern_protocol::device::DeviceKeyboard;
use tern_protocol::ids::ThreadId;
use tern_ui::text;

fn main() {
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            cx.set_global(tern_devices_view::prefs::Prefs {
                device_frame: true,
                simulator_keyboard: DeviceKeyboard::Hardware,
                xcode_path: None,
                save_device_frame: |_, _| {},
                save_simulator_keyboard: |_, _| {},
                save_xcode_path: |_, _| {},
            });
            let state = tern_devices::testing::device_state();
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(420.), px(720.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                cx.new(|cx| {
                    let mut list = DeviceList::new(Rc::new(|_, _| {}));
                    let thread = Some(ThreadId("example".into()));
                    list.set(None, Some(&state), thread, cx);
                    list
                })
            })
            .unwrap_or_else(|error| {
                eprintln!(
                    "Could not open the example window. Check your display and try again. {error}"
                );
                std::process::exit(1);
            });
            cx.activate(true);
        });
}
