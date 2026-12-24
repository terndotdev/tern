//! The dropdowns that pick a project and a model, which the task form and the
//! workflow launcher share.

use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::*;
use serde_json::Value;
use tern_protocol::ids::ProjectId;
use tern_protocol::shell::ModelSelection;
use tern_providers_interface::ModelChoice;

use crate::host::TaskProject;

/// The projects, with `none` as the label until one is chosen.
pub(crate) fn project(
    id: &'static str,
    projects: &[TaskProject],
    current: Option<&ProjectId>,
    none: &'static str,
    pick: impl Fn(ProjectId, &mut App) + Clone + 'static,
) -> AnyElement {
    let label = projects
        .iter()
        .find(|project| Some(&project.id) == current)
        .map_or_else(|| none.to_owned(), |project| project.title.clone());
    let (projects, current) = (projects.to_vec(), current.cloned());
    Button::new(id)
        .debug_selector(|| id.into())
        .outline()
        .small()
        .label(label)
        .dropdown_caret(true)
        .dropdown_menu_with_anchor(Anchor::TopLeft, move |menu, _, _| {
            projects.iter().fold(menu, |menu, project| {
                let (pick, id) = (pick.clone(), project.id.clone());
                menu.item(
                    PopupMenuItem::new(project.title.clone())
                        .checked(current.as_ref() == Some(&project.id))
                        .on_click(move |_, _, cx| pick(id.clone(), cx)),
                )
            })
        })
        .into_any_element()
}

/// The models under their providers, with `none` as the label until one is
/// chosen.
pub(crate) fn model(
    id: impl Into<SharedString>,
    models: &[ModelChoice],
    current: Option<&ModelSelection>,
    none: &'static str,
    pick: impl Fn(&ModelChoice, &mut App) + Clone + 'static,
) -> AnyElement {
    let label = current.map_or_else(|| none.to_owned(), |current| model_name(models, current));
    let (models, current) = (models.to_vec(), current.cloned());
    let id = id.into();
    Button::new(id.clone())
        .debug_selector(move || id.to_string())
        .outline()
        .small()
        .label(label)
        .dropdown_caret(true)
        .disabled(models.is_empty())
        .dropdown_menu_with_anchor(Anchor::TopLeft, move |menu, _, _| {
            let mut provider = None;
            models.iter().fold(menu, |menu, choice| {
                let menu = if provider.as_ref() != Some(&choice.provider) {
                    provider = Some(choice.provider.clone());
                    menu.label(choice.provider.clone())
                } else {
                    menu
                };
                let (pick, picked) = (pick.clone(), choice.clone());
                menu.item(
                    PopupMenuItem::new(choice.name.clone())
                        .checked(current.as_ref().is_some_and(|model| choice.is(model)))
                        .on_click(move |_, _, cx| pick(&picked, cx)),
                )
            })
        })
        .into_any_element()
}

/// The provider and model of `selection`, as [`model_name`]. `None` when it
/// names neither.
pub(crate) fn agent_name(models: &[ModelChoice], selection: &ModelSelection) -> Option<String> {
    let name = model_name(models, selection);
    let choice = models.iter().find(|choice| choice.is(selection));
    let provider = choice.map(|choice| choice.provider.as_str());
    match provider {
        // "Claude Opus 5.5" names Claude already.
        Some(provider) if !name.starts_with(provider) => Some(format!("{provider} {name}")),
        _ => Some(name).filter(|name| !name.is_empty()),
    }
}

/// What the model `selection` names is called. One whose provider cannot run
/// now goes by its slug.
pub(crate) fn model_name(models: &[ModelChoice], selection: &ModelSelection) -> String {
    match models.iter().find(|choice| choice.is(selection)) {
        Some(choice) => choice.name.clone(),
        None => selection
            .0
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
    }
}
