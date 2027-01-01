//! The controls of the composer: the mode and the model that it sends with, and why its
//! provider cannot run. They come with what they ask, so a menu that is still open changes
//! what it was drawn for.

use std::rc::Rc;

use gpui_kit::{
    AnyElement, App, Context, Entity, FocusHandle, IntoElement as _, Subscription, Window,
};
use tern_providers::controls::{Refresh, Runtime};
use tern_providers_interface::provider_status::Notice;
use tern_providers_view::model_picker::ModelPicker;
use tern_providers_view::modes::{self, Shortcut};
use tern_providers_view::provider_notice;
use tern_ui::Sends;

use super::ThreadView;

/// What the controls show and ask.
pub struct Controls {
    /// The permission mode. It is off while that is not known.
    pub runtime: Option<Runtime>,
    pub set_mode: Sends<&'static str>,
    /// Where a shortcut opens the menu of the modes too.
    pub mode_menu: Option<ModeMenu>,
    /// The model control, which was given what it shows before.
    pub model: Entity<ModelPicker>,
    /// Why the provider cannot run, with what has it checked again.
    pub notice: Option<(Notice, Refresh, Sends<()>)>,
}

/// What a shortcut that opens the menu of the modes needs.
pub struct ModeMenu {
    pub focus: FocusHandle,
    /// Hears that the menu opened or closed.
    pub open_changed: Rc<OpenChanged>,
}

type OpenChanged = dyn Fn(&bool, &mut Window, &mut App);

/// The controls that a composer has, each missing where there is none.
#[derive(Default)]
pub(super) struct Drawn {
    pub(super) mode: Option<AnyElement>,
    pub(super) model: Option<AnyElement>,
    pub(super) notice: Option<AnyElement>,
}

/// What the view holds of them.
#[derive(Default)]
pub(super) struct Given(Option<(Controls, Subscription)>);

impl Given {
    pub(super) fn draw(&self, cx: &App) -> Drawn {
        let Some((controls, _)) = &self.0 else {
            return Drawn::default();
        };
        let shortcut = controls.mode_menu.as_ref().map(|menu| {
            let open_changed = menu.open_changed.clone();
            Shortcut {
                focus: menu.focus.clone(),
                open_changed: Box::new(move |open, window, cx| open_changed(open, window, cx)),
            }
        });
        let set_mode = controls.set_mode.clone();
        let mode = modes::composer_control(
            controls.runtime.clone(),
            shortcut,
            move |mode, cx| set_mode.send(mode, cx),
            cx,
        );
        let model = controls.model.read(cx);
        Drawn {
            mode: Some(mode.into_any_element()),
            model: model.render_control(controls.model.clone(), cx),
            notice: controls.notice.clone().map(|(notice, refresh, check)| {
                provider_notice::render(notice, refresh, move |cx| check.send((), cx), cx)
            }),
        }
    }
}

impl ThreadView {
    /// Gives the composer its controls, or has it go without.
    pub fn show_controls(&mut self, controls: Option<Controls>, cx: &mut Context<Self>) {
        self.controls = Given(controls.map(|controls| {
            // The view draws the picker's control, so it is drawn again with the picker.
            let changes = cx.observe(&controls.model, |_, _, cx| cx.notify());
            (controls, changes)
        }));
        cx.notify();
    }
}
