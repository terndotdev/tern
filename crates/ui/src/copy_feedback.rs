//! Clipboard confirmation for buttons and menu items.

use std::time::Duration;

use gpui_kit::component::button::Button;
use gpui_kit::component::notification::{Notification, NotificationDelivery};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::look::{self, Lucide};

#[cfg(target_os = "linux")]
mod linux;

const SHOWN_FOR: Duration = Duration::from_millis(1_750);

fn copied(cx: &App) -> &'static str {
    crate::text::pick(cx, "Copied", "복사했어요")
}

#[derive(Default)]
struct Confirmation {
    copied: bool,
    reset: Option<Task<()>>,
}

impl Confirmation {
    fn show(&mut self, cx: &mut Context<Self>) {
        self.copied = true;
        // Replacing the task cancels the previous reset on repeated clicks.
        let timer = cx.background_executor().timer(SHOWN_FOR);
        self.reset = Some(cx.spawn(async move |state, cx| {
            timer.await;
            let _ = state.update(cx, |state, cx| {
                state.copied = false;
                cx.notify();
            });
        }));
        cx.notify();
    }
}

type CopyAction = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// A copy button that briefly replaces its icon with a check after use.
#[derive(IntoElement)]
pub struct CopyButton {
    id: ElementId,
    label: SharedString,
    labeled: bool,
    outline: bool,
    copy: CopyAction,
}

impl CopyButton {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        text: impl Into<SharedString>,
    ) -> Self {
        let text = text.into();
        Self::with_action(id, label, move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
        })
    }

    /// Use a caller's synchronous clipboard action when copying also has a side effect.
    pub fn with_action(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        copy: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            labeled: false,
            outline: false,
            copy: Box::new(copy),
        }
    }

    pub fn labeled(mut self) -> Self {
        self.labeled = true;
        self
    }

    pub fn outline(mut self) -> Self {
        self.outline = true;
        self
    }
}

impl RenderOnce for CopyButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(self.id.clone(), cx, |_, _| Confirmation::default());
        let confirmed = state.read(cx).copied;
        let icon = if confirmed {
            Icon::new(Lucide::Check).text_color(cx.theme().success)
        } else {
            Icon::new(Lucide::Copy)
        };
        let tooltip = if confirmed {
            copied(cx).into()
        } else {
            self.label.clone()
        };
        let button = if self.outline {
            Button::new(self.id)
                .outline()
                .small()
                .icon(icon)
                .tooltip(tooltip)
        } else {
            look::icon_button(self.id, icon, tooltip)
        };
        button
            .when(self.labeled, |button| button.label(self.label))
            .on_click(move |event, window, cx| {
                #[cfg(target_os = "linux")]
                linux::cancel_pending(cx);
                (self.copy)(event, window, cx);
                state.update(cx, Confirmation::show);
            })
    }
}

/// Confirms a copy after its menu has closed.
pub fn copy_from_menu(item: ClipboardItem, window: &mut Window, cx: &mut App) {
    #[cfg(target_os = "linux")]
    {
        linux::cancel_pending(cx);
        if cx.graphical_environment().is_some()
            && matches!(item.entries(), [ClipboardEntry::Image(_)])
        {
            linux::copy(item, window, cx);
            return;
        }
    }
    cx.write_to_clipboard(item);
    feedback(true, window, cx);
}

fn feedback(success: bool, window: &mut Window, cx: &mut App) {
    struct Copied;

    let note = if success {
        Notification::success(copied(cx))
    } else {
        Notification::error(crate::text::pick(
            cx,
            "Couldn’t copy the image. Try saving it to a file.",
            "이미지를 복사하지 못했어요. 파일로 저장해 보세요.",
        ))
    }
    .id::<Copied>()
    .delivery(NotificationDelivery::InApp);
    window.push_notification(note, cx);
}

#[cfg(test)]
mod tests;
