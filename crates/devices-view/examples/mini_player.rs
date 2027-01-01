//! The floating player over a stand-in conversation, without a server:
//! `cargo run -p tern-devices-view --example mini_player`. A fake thread
//! floats the running iPhone of a fake server, whose screen stays dark with
//! no stream. Drag the card by its pill, resize it from its edges, and open
//! it in a window of its own. Nothing here reaches a server.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::*;
use gpui_kit::*;
use tern_devices::DeviceKey;
use tern_devices::apart::{Screens, WindowId};
use tern_devices::mini_player::{Left, Player, Source};
use tern_devices_view::device_panel::{DevicePanel, PanelDevice};
use tern_devices_view::mini_player::{Floating, Host, PlayerDrag, WindowPlace};
use tern_protocol::device::{DeviceKeyboard, HostKind};
use tern_ui::resize::on_release;
use tern_ui::text;

/// The fake thread the iPhone floats on.
const THREAD: &str = "example";

/// A window that holds the player as the workspace does.
struct Example {
    screens: Screens<&'static str, ()>,
    floating: Floating<&'static str>,
    device: Option<(DeviceKey, Entity<DevicePanel>)>,
    /// Where the stand-in composer was last laid out.
    composer: Rc<Cell<Bounds<Pixels>>>,
}

impl Host for Example {
    type Thread = &'static str;

    #[cfg(target_os = "linux")]
    const LINUX_APP_ID: &'static str = "io.github.terndotdev.tern";

    fn floating(&self) -> &Floating<&'static str> {
        &self.floating
    }

    fn floating_mut(&mut self) -> &mut Floating<&'static str> {
        &mut self.floating
    }

    fn thread_key(&self) -> Option<&'static str> {
        Some(THREAD)
    }

    fn card(&self) -> Option<&Player> {
        self.screens.cards.get(&THREAD)
    }

    fn in_window(&self, source: &Source) -> bool {
        self.screens.in_window(source)
    }

    fn devices(&self) -> Vec<(DeviceKey, Entity<DevicePanel>)> {
        self.device.iter().cloned().collect()
    }

    #[cfg(target_os = "macos")]
    fn mac_app(&self) -> Option<&Entity<tern_devices_view::mac_app_panel::MacAppPanel>> {
        None
    }

    fn panel_source(&self) -> Option<Source> {
        None
    }

    fn composer(&self, _: &App) -> Rc<Cell<Bounds<Pixels>>> {
        self.composer.clone()
    }

    fn place_again(place: WindowPlace, _: &App) -> WindowPlace {
        place
    }

    /// There is no panel here, so going back to it puts the card away.
    fn player_to_panel(&mut self, source: &Source, cx: &mut Context<Self>) {
        self.close_player(source, cx);
    }

    fn close_player(&mut self, source: &Source, cx: &mut Context<Self>) {
        if self.in_window(source) {
            self.screens.close_window();
        }
        self.screens.cards.close(&THREAD);
        self.follow_screens(cx);
    }

    fn toggle_window(&mut self, source: Source, cx: &mut Context<Self>) {
        if self.in_window(&source) {
            self.screens.close_window();
        } else {
            self.screens.open_window(source);
        }
        self.follow_screens(cx);
    }

    fn window_closed(&mut self, closed: WindowId, cx: &mut Context<Self>) {
        if self.screens.window().is_some_and(|open| open.id == closed) {
            self.screens.close_window();
            self.follow_screens(cx);
        }
    }

    fn player_dragged(&mut self, thread: &'static str, left: Left, _: &mut Context<Self>) {
        self.screens.cards.place(&thread, left);
    }
}

impl Example {
    /// Has the window and what is drawn be as [`Self::screens`] says.
    fn follow_screens(&mut self, cx: &mut Context<Self>) {
        let window = self.screens.window().cloned();
        self.keep_window(window.as_ref(), cx);
        self.sync_window_label(cx);
        cx.notify();
    }
}

impl Render for Example {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.floating.display = window.display(cx).map(|display| display.id());
        let theme = cx.theme();
        let composer = self.composer.clone();
        let conversation = v_flex()
            .size_full()
            .p_6()
            .gap_3()
            .text_sm()
            .text_color(theme.muted_foreground)
            .child("A stand-in conversation the player floats over.")
            .child("The card keeps clear of the composer below.")
            .child(div().flex_1())
            .child(
                div()
                    .h(px(96.))
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.muted)
                    .child(
                        canvas(move |bounds, _, _| composer.set(bounds), |_, _, _, _| {})
                            .size_full(),
                    ),
            )
            .into_any_element();
        let main = self.with_player(conversation, cx);
        div()
            .size_full()
            .flex()
            .bg(cx.theme().background)
            .child(on_release(cx.listener(|this, _: &PlayerDrag, _, cx| {
                this.end_player_drag(cx)
            })))
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<PlayerDrag>, _, cx| {
                    this.drag_player(event.event.position, cx)
                }),
            )
            .child(main)
    }
}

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
                    size(px(960.), px(720.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                cx.new(|cx| {
                    let device = state
                        .devices
                        .iter()
                        .find(|device| {
                            DeviceKey::of(device) == tern_devices::testing::floating_device()
                        })
                        .map(|device| {
                            let shown = PanelDevice {
                                name: device.name.clone(),
                                id: device.id.clone(),
                                platform: device.platform,
                                host_id: device.host_id.clone(),
                                host_kind: Some(HostKind::Local),
                                host_diagnostics: None,
                            };
                            let panel = cx.new(|cx| DevicePanel::new(shown, None, cx));
                            (DeviceKey::of(device), panel)
                        });
                    Example {
                        screens: tern_devices::testing::screens(THREAD),
                        floating: Floating::default(),
                        device,
                        composer: Rc::default(),
                    }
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
