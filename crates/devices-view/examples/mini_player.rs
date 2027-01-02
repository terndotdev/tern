//! The floating player over a stand-in conversation, without a server:
//! `cargo run -p tern-devices-view --example mini_player`. A fake thread
//! floats the running iPhone of a fake server, whose screen stays dark with
//! no stream. Drag the card by the remote beside it, resize it from its edges,
//! and open it in a window of its own. Nothing here reaches a server.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::*;
use gpui_kit::*;
use tern_devices::DeviceKey;
use tern_devices::apart::{CardAct, Screens};
use tern_devices::mini_player::{Player, Source};
use tern_devices_view::device_panel::{DevicePanel, PanelDevice};
use tern_devices_view::mini_player::{Ask, CardShown, MiniPlayer, Opening, PlayerDrag, Screen};
use tern_protocol::device::{DeviceKeyboard, HostKind};
use tern_ui::Sends;
use tern_ui::resize::on_release;
use tern_ui::text;

/// The fake thread the iPhone floats on.
const THREAD: &str = "example";

/// A window that holds the player as the workspace does.
struct Example {
    screens: Screens<&'static str, ()>,
    player: MiniPlayer<&'static str>,
    device: Option<(DeviceKey, Entity<DevicePanel>)>,
    /// Where the stand-in composer was last laid out.
    composer: Rc<Cell<Bounds<Pixels>>>,
}

impl Example {
    fn card(&self) -> Option<&Player> {
        self.screens.cards.get(&THREAD)
    }

    fn screen_of(&self, source: &Source) -> Option<Screen> {
        let (device, panel) = self.device.as_ref()?;
        (*source == Source::Device(device.clone())).then(|| Screen::Device(panel.clone()))
    }

    fn asks(window: &Window, cx: &Context<Self>) -> Sends<Ask<&'static str>> {
        Sends::new(
            cx.weak_entity(),
            window.window_handle(),
            |ask| ask,
            Self::take,
        )
    }

    fn take(&mut self, ask: Ask<&'static str>, window: &mut Window, cx: &mut Context<Self>) {
        match ask {
            Ask::Drag(press) => self.player.press(press),
            // There is no panel here, so going back to it puts the card away.
            Ask::OfCard {
                act: CardAct::ToPanel | CardAct::Close,
                ..
            } => {
                self.screens.close_window();
                self.screens.cards.close(&THREAD);
            }
            // Nor is there a tab for the tools.
            Ask::OfCard {
                act: CardAct::ToggleTools,
                ..
            } => {}
            Ask::OfCard { source, .. } if self.screens.in_window(&source) => {
                self.screens.close_window();
            }
            Ask::OfCard { source, .. } => self.screens.open_window(source),
            Ask::WindowClosed(id) => {
                self.player.window_closed(id);
                if self.screens.window().is_some_and(|open| open.id == id) {
                    self.screens.close_window();
                }
            }
        }
        self.keep_window(window, cx);
        cx.notify();
    }

    /// Has the window of the screen be as [`Self::screens`] says.
    fn keep_window(&mut self, window: &Window, cx: &mut Context<Self>) {
        let wanted = self.screens.window().cloned();
        let source = wanted.as_ref().map(|wanted| &wanted.source);
        let screen = source.and_then(|source| self.screen_of(source));
        let opens = self
            .player
            .keep_window(wanted.as_ref(), screen.as_ref(), cx);
        if let Some((device, panel)) = &self.device {
            let in_window = self.screens.in_window(&Source::Device(device.clone()));
            Screen::Device(panel.clone()).set_in_window(in_window, cx);
        }
        if let (true, Some(wanted), Some(screen)) = (opens, wanted, screen) {
            let opening = Opening {
                id: wanted.id,
                screen,
                place_again: |place, _| place,
                #[cfg(target_os = "linux")]
                app_id: "io.github.terndotdev.tern",
            };
            if !(self.player).open_window(opening, Self::asks(window, cx), cx) {
                self.screens.close_window();
            }
        }
    }

    fn end_drag(&mut self, cx: &mut Context<Self>) {
        let card = self.screens.cards.get(&THREAD);
        let screen = card.and_then(|card| self.screen_of(&card.source));
        if let Some((thread, left)) = self.player.end_drag(card, screen.as_ref(), cx) {
            self.screens.cards.place(&thread, left);
        }
        cx.notify();
    }
}

impl Render for Example {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.player.display = window.display(cx).map(|display| display.id());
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
        let shown = self.card().and_then(|card| {
            Some(CardShown {
                thread: THREAD,
                player: card.clone(),
                screen: self.screen_of(&card.source)?,
                in_window: self.screens.in_window(&card.source),
                tools_open: false,
            })
        });
        let (asks, has_card) = (Self::asks(window, cx), shown.is_some());
        let redraws = cx.entity_id();
        let main = (self.player).draw(conversation, shown, has_card, &asks, redraws, cx);
        div()
            .size_full()
            .flex()
            .bg(cx.theme().background)
            .child(on_release(
                cx.listener(|this, _: &PlayerDrag, _, cx| this.end_drag(cx)),
            ))
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<PlayerDrag>, _, cx| {
                    if this.player.drag(event.event.position) {
                        cx.notify();
                    }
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
                    let composer: Rc<Cell<Bounds<Pixels>>> = Rc::default();
                    Example {
                        screens: tern_devices::testing::screens(THREAD),
                        player: MiniPlayer::new(composer.clone()),
                        device,
                        composer,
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
