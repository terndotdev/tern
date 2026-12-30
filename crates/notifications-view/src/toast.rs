//! In-app alerts of threads and workflow runs, drawn above the focused window's
//! content and dialogs.
//! GPUI Kit owns the stack layout, interaction, and timeout accounting.

use std::time::Duration;

use gpui_kit::base::{
    Root, RootPlugin, StyledExt as _, Toast, ToastManager, ToastMotion, ToastOptions,
};
use gpui_kit::base::{ToastStack, ToastStackState, ToastTransitionStatus};
use gpui_kit::component::{
    ActiveTheme, Icon, IconName, Sizable as _, button::Button, h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    Anchor, AnyWindowHandle, App, Context, FocusHandle, Global, SharedString, WeakEntity, Window,
    deferred, div, px,
};
use tern_notifications::present::{DismissToasts, Focus, show_toast, toast_timeout};
use tern_notifications::{About, Alert, AlertKind};
use tern_ui::look::{self, Lucide};

use clearance::Kept;

use crate::{mutes, notify, prefs, text};

mod clearance;

pub use clearance::keep_clear;

struct Routing {
    main: Option<AnyWindowHandle>,
    open: fn(&str, &mut App),
}

impl Global for Routing {}

/// Installs the toast layer in every tern window before the first one opens.
/// `open` opens what an alert is about, by the key [`show`] named it.
pub fn install(open: fn(&str, &mut App), cx: &mut App) {
    Root::register_plugin(cx, |_, cx| ThreadToasts {
        stack: ToastStackState::default(),
        focus: cx.focus_handle().tab_stop(true),
        toasts: ToastManager::new(ToastMotion::sonner()),
        ticking: false,
        clear: Vec::new(),
    });
    cx.set_global(Routing { main: None, open });
}

/// Fallback for a native panel that belongs to tern but has no GPUI window.
pub fn set_main_window(window: AnyWindowHandle, cx: &mut App) {
    cx.global_mut::<Routing>().main = Some(window);
}

/// A toast shows in the window in front, unless that is one of `passing`, such
/// as a sign-in's, which closes by itself and would take it along.
pub fn show(
    alerts: &[Alert],
    scoped_key: impl Fn(&About) -> String,
    focus: impl Fn(&About) -> Focus,
    viewing_page: bool,
    passing: &[AnyWindowHandle],
    cx: &mut App,
) {
    if alerts.is_empty() || !prefs::get(cx).in_app {
        return;
    }
    let Some(routing) = cx.try_global::<Routing>() else {
        return;
    };
    let active = cx
        .active_window()
        .filter(|window| !passing.contains(window));
    let Some(target) = active.or(routing.main) else {
        return;
    };
    let alerts = alerts
        .iter()
        .filter_map(|alert| {
            let key = scoped_key(&alert.about);
            show_toast(
                true,
                mutes::is_muted(&key, cx),
                focus(&alert.about),
                viewing_page,
            )
            .then(|| (SharedString::from(key), alert.clone()))
        })
        .collect::<Vec<_>>();
    if alerts.is_empty() {
        return;
    }

    // The backend can deliver during a window update. Let the window and
    // root return to the app before looking up their toast layer.
    cx.defer(move |cx| {
        if !prefs::get(cx).in_app {
            return;
        }
        for (key, alert) in alerts {
            if mutes::is_muted(&key, cx) {
                continue;
            }
            // A later event can arrive in a different window. In this
            // window the manager replaces the existing card by its key.
            for other in cx.windows().into_iter().filter(|&window| window != target) {
                with_toasts(other, cx, |view, window, cx| {
                    view.dismiss(&key, window, cx);
                });
            }
            with_toasts(target, cx, |view, window, cx| {
                view.push(key, alert, window, cx);
            });
        }
    });
}

/// Clears alerts across windows, including ones behind the active window.
pub fn forget(dismiss: DismissToasts, cx: &mut App) {
    if !cx.has_global::<Routing>() {
        return;
    }
    cx.defer(move |cx| {
        for target in cx.windows() {
            with_toasts(target, cx, |view, window, cx| {
                let keys = view
                    .toasts
                    .iter()
                    .filter(|(key, _, _)| dismiss.matches(key))
                    .map(|(key, _, _)| key.clone())
                    .collect::<Vec<_>>();
                for key in keys {
                    view.dismiss(&key, window, cx);
                }
            });
        }
    });
}

fn with_toasts(
    target: AnyWindowHandle,
    cx: &mut App,
    edit: impl FnOnce(&mut ThreadToasts, &mut Window, &mut Context<ThreadToasts>),
) {
    let _ = target.update(cx, |root, window, cx| {
        if let Ok(root) = root.downcast::<Root>()
            && let Some(toasts) = root.read(cx).plugin::<ThreadToasts>()
        {
            toasts.update(cx, |view, cx| edit(view, window, cx));
        }
    });
}

struct ThreadToasts {
    stack: ToastStackState,
    focus: FocusHandle,
    toasts: ToastManager<SharedString, Alert>,
    ticking: bool,
    /// What the window shows that the toasts stay off, such as an open find
    /// bar.
    clear: Vec<WeakEntity<Kept>>,
}

impl RootPlugin for ThreadToasts {}

impl ThreadToasts {
    fn push(
        &mut self,
        key: SharedString,
        alert: Alert,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let timeout = toast_timeout(alert.kind);
        self.toasts.push(
            key,
            alert,
            ToastOptions { timeout },
            cx.background_executor().now(),
        );
        self.tick(window, cx);
        cx.notify();
    }

    fn dismiss(&mut self, key: &SharedString, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.toasts.dismiss(key, cx.background_executor().now()) {
            return false;
        }
        self.tick(window, cx);
        cx.notify();
        true
    }

    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ticking {
            return;
        }
        self.ticking = true;
        cx.spawn_in(window, async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(50))
                    .await;
                let ticking = view.update_in(cx, |view, window, cx| {
                    let paused = !window.is_window_active() || view.stack.is_expanded();
                    let changes = view.toasts.advance(cx.background_executor().now(), paused);
                    if changes.changed {
                        if view.toasts.is_empty() {
                            view.stack = ToastStackState::default();
                        }
                        cx.notify();
                    }
                    view.ticking = view.toasts.iter().any(|(_, alert, status)| {
                        status != ToastTransitionStatus::Present
                            || toast_timeout(alert.kind).is_some()
                    });
                    view.ticking
                });
                if !matches!(ticking, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    fn card(
        key: &SharedString,
        alert: &Alert,
        status: ToastTransitionStatus,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let t = text::t(cx);
        let theme = cx.theme();
        let icon = match alert.kind {
            AlertKind::Completed => Icon::new(IconName::CircleCheck).text_color(theme.success),
            AlertKind::Approval => Icon::new(Lucide::Shield).text_color(theme.warning),
            AlertKind::Input => Icon::new(Lucide::MessageCircleQuestionMark).text_color(theme.info),
            AlertKind::Limited => Icon::new(Lucide::CircleAlert).text_color(theme.warning),
            AlertKind::Failed => Icon::new(Lucide::CircleAlert).text_color(theme.danger),
            AlertKind::WorkflowQuestion => {
                Icon::new(Lucide::MessageCircleQuestionMark).text_color(theme.info)
            }
            AlertKind::WorkflowPaused => Icon::new(Lucide::CircleAlert).text_color(theme.warning),
        };
        let open_key = key.clone();
        let close_key = key.clone();
        let open = cx.global::<Routing>().open;

        Toast::new("thread-alert")
            .debug_selector(|| format!("toast-{key}"))
            .transition_status(status)
            .occlude()
            .relative()
            .w_full()
            .px_3()
            .py_2()
            .bg(theme.tokens.popover)
            .text_color(theme.foreground)
            .border_1()
            .border_color(theme.border)
            .rounded(px(look::RADIUS_XL))
            .shadow_md()
            .when(status == ToastTransitionStatus::Ending, |card| {
                card.invisible()
            })
            .child(
                h_flex()
                    .items_start()
                    .gap_2()
                    .child(div().mt_0p5().flex_none().child(icon.size_4()))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_sm()
                                    .font_semibold()
                                    .truncate()
                                    .child(notify::title(alert.kind, t)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .truncate()
                                    .child(SharedString::from(alert.body.clone())),
                            )
                            .child(
                                Button::new("open")
                                    .outline()
                                    .xsmall()
                                    .self_start()
                                    .mt_1()
                                    .label(notify::open_label(&alert.about, t))
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        if view.dismiss(&open_key, window, cx) {
                                            let key = open_key.clone();
                                            cx.defer(move |cx| open(&key, cx));
                                        }
                                    })),
                            ),
                    )
                    .child(
                        look::row_icon_button("dismiss", Lucide::X, t.dismiss_toast)
                            .accessibility_label(t.dismiss_toast)
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.dismiss(&close_key, window, cx);
                            })),
                    ),
            )
    }
}

impl Render for ThreadToasts {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let layer = div().absolute().inset_0();
        if self.toasts.is_empty() {
            return layer;
        }

        let kept = self
            .clear
            .iter()
            .filter_map(|kept| Some(kept.upgrade()?.read(cx).0))
            .collect::<Vec<_>>();
        let place = clearance::place(
            window.viewport_size(),
            px(102.).max(window.rem_size() * 6.5),
            &kept,
        );
        let stack = self.toasts.visible(place.limit).fold(
            ToastStack::new("thread-alerts", self.stack.clone()),
            |stack, (key, alert, status)| {
                stack.item(key.clone(), Self::card(key, alert, status, cx))
            },
        );
        layer
            .child(tern_ui::hover_card::window_exit_listener(cx.listener(
                |this, _, _, cx| {
                    if this.stack.is_expanded() {
                        this.stack = ToastStackState::default();
                        cx.notify();
                    }
                },
            )))
            .child(
                deferred(
                    stack
                        .focus_handle(self.focus.clone())
                        .placement(Anchor::TopRight)
                        .absolute()
                        .top(place.top)
                        .right(clearance::INSET)
                        .w(place.width),
                )
                // Above window dialogs as well as page overlays.
                .with_priority(100),
            )
    }
}
