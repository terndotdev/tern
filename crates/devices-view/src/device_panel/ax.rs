//! The switch belongs to the panel, so closing the tools leaves the
//! overlay on. Only the device and connection on screen may draw frames.

use gpui_kit::{Context, Task};
use tern_backend::Session;
use tern_devices::hub::AxElement;
use tern_devices::server::{AxFeed, AxUpdate, follow_ax};
use tokio::sync::mpsc;

use super::DevicePanel;

#[derive(Default)]
pub(super) struct Overlay {
    feed: Option<Feed>,
    frames: Frames,
}

struct Feed {
    session: Session,
    refresh: mpsc::Sender<()>,
    _task: Task<()>,
}

#[derive(Default)]
enum Frames {
    #[default]
    Waiting,
    Current(Vec<AxElement>),
    MissedOnce(Vec<AxElement>),
    Unavailable,
}

impl Overlay {
    pub(super) fn refresh(&self) {
        if let Some(feed) = &self.feed {
            // A full channel already has a refresh pending. A closed feed
            // belongs to a connection that can no longer draw the screen.
            let _ = feed.refresh.try_send(());
        }
    }

    pub(super) fn elements(&self) -> &[AxElement] {
        match &self.frames {
            Frames::Current(elements) | Frames::MissedOnce(elements) => elements,
            Frames::Waiting | Frames::Unavailable => &[],
        }
    }

    pub(super) fn failed(&self) -> bool {
        matches!(self.frames, Frames::Unavailable)
    }

    fn update(&mut self, update: AxUpdate) {
        // Only a successful read buys one missed poll. A screen with no
        // elements is also a successful read, and clears any old frames.
        self.frames = match update {
            AxUpdate::Frames(elements) => Frames::Current(elements),
            AxUpdate::Failed => match std::mem::take(&mut self.frames) {
                Frames::Current(elements) => Frames::MissedOnce(elements),
                _ => Frames::Unavailable,
            },
        };
    }
}

impl DevicePanel {
    pub(super) fn set_ax_overlay(&mut self, on: bool, cx: &mut Context<Self>) {
        self.ax_overlay = on.then(Overlay::default);
        self.follow_ax(self.drawn && !self.waiting, cx);
        cx.notify();
    }

    pub(super) fn follow_ax(&mut self, wanted: bool, cx: &mut Context<Self>) {
        let Some(overlay) = &mut self.ax_overlay else {
            return;
        };
        if !wanted {
            *overlay = Overlay::default();
            return;
        }
        let Some(backend) = &self.backend else { return };
        let Some(session) = backend.session() else {
            overlay.feed = None;
            overlay.frames = Frames::Unavailable;
            cx.notify();
            return;
        };
        if overlay
            .feed
            .as_ref()
            .is_some_and(|feed| feed.session.same_connection(&session))
        {
            return;
        }

        // The task owns the only receiver. Replacing it cancels the old
        // subscription even if a reply is still on its way.
        let feed = follow_ax(
            backend,
            session.clone(),
            &self.device,
            &self.host_id,
            self.platform,
        );
        overlay.listen(session, feed, cx);
    }
}

impl Overlay {
    pub(super) fn listen(
        &mut self,
        session: Session,
        mut feed: AxFeed,
        cx: &mut Context<DevicePanel>,
    ) {
        let connection = session.clone();
        let task = cx.spawn(async move |this, cx| {
            while let Some(update) = feed.updates.recv().await {
                if !connection.is_connected() {
                    break;
                }
                if this
                    .update(cx, |this, cx| {
                        if let Some(overlay) = &mut this.ax_overlay {
                            overlay.update(update);
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    return;
                }
            }
            let _ = this.update(cx, |this, cx| {
                if let Some(overlay) = &mut this.ax_overlay {
                    overlay.frames = Frames::Unavailable;
                    cx.notify();
                }
            });
        });
        self.frames = Frames::Waiting;
        self.feed = Some(Feed {
            session,
            refresh: feed.refresh,
            _task: task,
        });
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device_panel::PanelDevice;
    use crate::prefs::Prefs;
    use gpui_kit::TestAppContext;
    use tern_backend::Backend;
    use tern_protocol::device::{DeviceKeyboard, DevicePlatform};

    fn frames() -> AxUpdate {
        AxUpdate::Frames(vec![AxElement {
            id: "1".into(),
            label: "Settings".into(),
            x: 0.1,
            y: 0.2,
            width: 0.3,
            height: 0.1,
        }])
    }

    #[test]
    fn the_first_or_repeated_failure_shows_until_the_next_tree_even_an_empty_one() {
        // The switch used to stay on without any explanation when reads failed.
        let mut overlay = Overlay::default();
        assert!(!overlay.failed());
        overlay.update(AxUpdate::Failed);
        assert!(overlay.failed());
        overlay.update(frames());
        assert!(!overlay.failed());
        overlay.update(AxUpdate::Failed);
        assert!(!overlay.failed());
        assert_eq!(overlay.elements()[0].label, "Settings");
        overlay.update(AxUpdate::Failed);
        assert!(overlay.failed());
        assert!(overlay.elements().is_empty());
        overlay.update(AxUpdate::Frames(Vec::new()));
        assert!(!overlay.failed());
        assert!(overlay.elements().is_empty());
    }

    #[gpui_kit::test]
    fn a_hidden_restarting_or_switched_off_panel_drops_pending_frames(cx: &mut TestAppContext) {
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
        let (backend, live) = Backend::record_live();
        live.connect();
        let (panel, cx) = cx.add_window_view(|_, cx| {
            DevicePanel::new(
                PanelDevice {
                    name: "Test".into(),
                    id: "emulator".into(),
                    platform: DevicePlatform::Android,
                    host_id: "local".into(),
                    host_kind: None,
                    host_diagnostics: None,
                },
                None,
                cx,
            )
        });
        enum Stop {
            Hide,
            Restart,
            SwitchOff,
        }
        for stop in [Stop::Hide, Stop::Restart, Stop::SwitchOff] {
            let (send, updates) = mpsc::channel(1);
            let (refresh, mut requested) = mpsc::channel(1);
            let feed = AxFeed { updates, refresh };
            panel.update(cx, |panel, cx| {
                panel.set_waiting(false, cx);
                panel.set_drawn(true, cx);
                panel.set_ax_overlay(true, cx);
                panel
                    .ax_overlay
                    .as_mut()
                    .unwrap()
                    .listen(backend.session().unwrap(), feed, cx);
            });
            send.try_send(frames()).unwrap();
            cx.run_until_parked();
            panel.update(cx, |panel, cx| {
                assert_eq!(panel.ax_overlay.as_ref().unwrap().elements().len(), 1);
                send.try_send(AxUpdate::Failed).unwrap();
                match stop {
                    Stop::Hide => panel.set_drawn(false, cx),
                    Stop::Restart => panel.set_waiting(true, cx),
                    Stop::SwitchOff => panel.set_ax_overlay(false, cx),
                }
            });
            cx.run_until_parked();
            assert!(send.is_closed());
            assert!(requested.is_closed());
            assert!(requested.try_recv().is_err());
            panel.read_with(cx, |panel, _| {
                assert_eq!(panel.ax_overlay.is_none(), matches!(stop, Stop::SwitchOff));
                if let Some(overlay) = &panel.ax_overlay {
                    assert!(overlay.elements().is_empty());
                    assert!(!overlay.failed());
                }
            });
        }
    }
}
