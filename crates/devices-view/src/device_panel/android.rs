//! The Android input target is the connection that produced the picture.
//! The desktop input method commits text; non-printing keys go to the hub.
use std::ops::Range;

use gpui_kit::*;
use tern_backend::Session;
use tern_devices::android::{Problem, Update, input};
use tokio::sync::mpsc;

use super::DevicePanel;

pub(super) struct Android {
    pub(super) focus: FocusHandle,
    marked: usize,
    stream: Option<(Session, Task<()>)>,
    input: Option<mpsc::Sender<Vec<u8>>>,
}

impl Android {
    pub(super) fn new(cx: &mut App) -> Self {
        Self {
            focus: cx.focus_handle(),
            marked: 0,
            stream: None,
            input: None,
        }
    }

    pub(super) fn live(&self) -> bool {
        self.input.as_ref().is_some_and(|input| !input.is_closed())
    }
}

impl DevicePanel {
    /// Lets go of the stream, which stops the decoder and its attempts to
    /// reconnect. The last picture stays.
    pub(super) fn rest_android(&mut self) {
        self.android.stream = None;
        self.android.input = None;
        self.touching = false;
        self.android.marked = 0;
    }

    /// Start once per backend connection. The task owns the receiver, so
    /// closing the panel also stops the decoder and reconnect attempts.
    pub(super) fn follow_android(&mut self, cx: &mut Context<Self>) {
        let Some(backend) = self.backend.as_ref() else {
            return;
        };
        let Some(session) = backend.session() else {
            self.android.stream = None;
            self.android_offline(Problem::Disconnected, cx);
            return;
        };
        if self
            .android
            .stream
            .as_ref()
            .is_some_and(|(old, _)| old.same_connection(&session))
        {
            return;
        }
        let mut messages = tern_devices::server::android(
            backend,
            session.clone(),
            self.device.clone(),
            self.host_id.clone(),
        );
        self.android.input = None;
        self.touching = false;
        self.android.marked = 0;
        let task = cx.spawn(async move |this, cx| {
            while let Some(update) = messages.recv().await {
                if this
                    .update(cx, |this, cx| this.android_update(update, cx))
                    .is_err()
                {
                    return;
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.android_offline(Problem::Disconnected, cx)
            });
        });
        self.android.stream = Some((session, task));
    }

    fn android_update(&mut self, update: Update, cx: &mut Context<Self>) {
        match update {
            Update::Frame(frame, input) if !input.is_closed() => {
                self.android.input = Some(input);
                self.set_frame(frame, cx);
            }
            Update::Frame(..) => self.android_offline(Problem::Disconnected, cx),
            Update::Offline(problem) => self.android_offline(problem, cx),
        }
    }

    pub(super) fn android_offline(&mut self, problem: Problem, cx: &mut Context<Self>) {
        self.android.input = None;
        self.touching = false;
        self.android.marked = 0;
        let rail = &crate::text::t(cx).rail;
        self.status = Some(
            match problem {
                Problem::Disconnected => rail.android_disconnected,
                Problem::Missing => rail.android_missing_decoder,
                Problem::Decoder => rail.android_decode_failed,
            }
            .into(),
        );
        cx.notify();
    }

    pub(super) fn android_send(&mut self, message: Vec<u8>, cx: &mut Context<Self>) {
        if let Some(input) = &self.android.input
            && let Err(error) = input.try_send(message)
        {
            self.android_offline(Problem::Disconnected, cx);
            // Never drop only the release of a drag on a stalled writer.
            if matches!(error, mpsc::error::TrySendError::Full(_)) {
                self.android.stream = None;
                self.follow_android(cx);
            }
        }
    }

    pub(super) fn keyboard(&self, frame: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        let entity = cx.entity();
        let focus = self.android.focus.clone();
        frame
            .track_focus(&self.android.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                let key = &event.keystroke;
                if !this.android.live()
                    || this.android.marked != 0
                    || key.modifiers.platform
                    || key.modifiers.control
                    || key.modifiers.alt
                {
                    return;
                }
                if let Some(message) = input::key(&key.key) {
                    this.android_send(message, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                canvas(
                    |_, _, _| {},
                    move |area, _, window, cx| {
                        window.handle_input(
                            &focus,
                            ElementInputHandler::new(area, entity.clone()),
                            cx,
                        );
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
    }
}

impl EntityInputHandler for DevicePanel {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = self.android.marked;
        self.android.live().then_some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        (self.android.marked > 0).then_some(0..self.android.marked)
    }
    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.android.marked = 0;
    }
    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.android.marked = 0;
        for message in input::text(text) {
            if !self.android.live() {
                break;
            }
            self.android_send(message, cx);
        }
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
        self.android.marked = text.encode_utf16().count();
    }
    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(Bounds::new(bounds.origin, size(px(1.), px(16.))))
    }
    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

// Not on macOS: a picture is the system's pixel buffer there, which these do not make.
#[cfg(all(test, not(target_os = "macos")))]
mod tests;
