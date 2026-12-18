//! The floating player over a stand-in conversation, without a server:
//! `cargo run -p tern-devices-view --example mini_player`. A fake thread
//! floats the running iPhone of a fake server, whose screen stays dark with
//! no stream, and a stand-in for the work board floats beside it. Drag a
//! card by its pill, resize it from its edges, and open it in a window of
//! its own. Nothing here reaches a server.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::*;
use gpui_kit::*;
use tern_devices::mini_player::Source;
use tern_devices_view::device_panel::{DevicePanel, PanelDevice};
use tern_devices_view::mini_player::{Floating, Host, PlayerDrag};
use tern_protocol::device::HostKind;
use tern_ui::text;

/// The fake thread the iPhone floats on.
const THREAD: &str = "example";

/// A window that holds the player as the workspace does.
struct Example {
    floating: Floating<&'static str, (), Board>,
    device: Option<(String, Entity<DevicePanel>)>,
    board: Option<Entity<Board>>,
    /// Where the stand-in composer was last laid out.
    composer: Rc<Cell<Bounds<Pixels>>>,
}

/// A stand-in for the wide work board, which is another feature's.
struct Board;

impl Render for Board {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .size_full()
            .p_3()
            .gap_2()
            .bg(theme.background)
            .text_sm()
            .child(div().font_semibold().child("Stand-in board"))
            .children(
                ["Port the player", "Write its example", "Check the layers"].map(|row| {
                    div()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .bg(theme.muted)
                        .text_color(theme.muted_foreground)
                        .child(row)
                }),
            )
    }
}

impl Host for Example {
    type Thread = &'static str;
    type Server = ();
    type Board = Board;

    #[cfg(target_os = "linux")]
    const LINUX_APP_ID: &'static str = "io.github.terndotdev.tern";

    fn floating(&self) -> &Floating<&'static str, (), Board> {
        &self.floating
    }

    fn floating_mut(&mut self) -> &mut Floating<&'static str, (), Board> {
        &mut self.floating
    }

    fn thread_key(&self) -> Option<&'static str> {
        Some(THREAD)
    }

    fn device(&self) -> Option<(&str, &Entity<DevicePanel>)> {
        self.device
            .as_ref()
            .map(|(device, panel)| (device.as_str(), panel))
    }

    #[cfg(target_os = "macos")]
    fn mac_app(&self) -> Option<&Entity<tern_devices_view::mac_app_panel::MacAppPanel>> {
        None
    }

    fn board(&self) -> Option<&Entity<Board>> {
        self.board.as_ref()
    }

    fn panel_source(&self) -> Option<Source> {
        None
    }

    fn composer(&self, _: &App) -> Rc<Cell<Bounds<Pixels>>> {
        self.composer.clone()
    }

    fn board_title(_: &App) -> SharedString {
        "Stand-in board".into()
    }

    fn board_close(_: &App) -> &'static str {
        "Close Board"
    }

    /// There is no panel here, so going back to it puts the card away.
    fn player_to_panel(&mut self, source: &Source, cx: &mut Context<Self>) {
        self.close_player(source, cx);
    }

    fn close_player(&mut self, source: &Source, cx: &mut Context<Self>) {
        if self.in_window(source) {
            self.close_window(cx);
        }
        match source {
            Source::WorkBoard => {
                self.floating.board.close(&());
            }
            _ => {
                self.floating.players.close(&THREAD);
            }
        }
        cx.notify();
    }

    fn toggle_window(&mut self, source: Source, cx: &mut Context<Self>) {
        if self.in_window(&source) {
            self.close_window(cx);
        } else {
            self.open_window(source, cx);
        }
    }

    fn window_closed(&mut self, closed: AnyWindowHandle, cx: &mut Context<Self>) {
        if self.floating.forget_window(closed) {
            self.sync_window_label(cx);
            cx.notify();
        }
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
            .child("The cards keep clear of the composer below.")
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
            .on_drop(cx.listener(|this, _: &PlayerDrag, _, cx| this.end_player_drag(cx)))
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
                xcode_path: None,
                save_device_frame: |_, _| {},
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
                    let (players, board) = tern_devices::testing::players(THREAD);
                    let mut floating = Floating::default();
                    floating.players = players;
                    floating.board = board;
                    let device = state
                        .devices
                        .iter()
                        .find(|device| device.id == tern_devices::testing::FLOATING_DEVICE)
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
                            (device.id.clone(), panel)
                        });
                    Example {
                        floating,
                        device,
                        board: Some(cx.new(|_| Board)),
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
