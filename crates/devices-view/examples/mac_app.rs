//! The Mac app tab alone, mirroring this Mac's windows:
//! `cargo run -p tern-devices-view --example mac_app -- [folder] [--denied]`.
//! A folder with an Xcode project offers to build its Mac app. `--denied`
//! shows the tab as it is before macOS allows Screen Recording.

#[cfg(target_os = "macos")]
fn main() {
    use gpui_kit::component::Theme;
    use gpui_kit::*;
    use tern_devices::mac_app::permissions::Permissions;
    use tern_devices_view::mac_app_panel::MacAppPanel;
    use tern_ui::text;

    let mut folder = None;
    let mut denied = false;
    for argument in std::env::args().skip(1) {
        match argument.as_str() {
            "--denied" => denied = true,
            _ => folder = Some(std::path::PathBuf::from(argument)),
        }
    }
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            cx.set_global(tern_devices_view::prefs::Prefs {
                device_frame: true,
                simulator_keyboard: tern_protocol::device::DeviceKeyboard::Hardware,
                xcode_path: None,
                save_device_frame: |_, _| {},
                save_simulator_keyboard: |_, _| {},
                save_xcode_path: |_, _| {},
            });
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(560.), px(720.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                cx.new(|cx| {
                    let mut panel = match denied {
                        true => MacAppPanel::with_permissions(
                            || Permissions {
                                screen_recording: false,
                                accessibility: false,
                            },
                            cx,
                        ),
                        false => MacAppPanel::new(cx),
                    };
                    panel.set_folder(folder, cx);
                    panel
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

#[cfg(not(target_os = "macos"))]
fn main() {}
