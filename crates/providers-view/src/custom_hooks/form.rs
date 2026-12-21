//! The dialog that adds or edits a hook.

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_protocol::hooks::{CustomHook, HookEvent, HookProblem};
use tern_providers::custom_hooks::{Choice, Draft, Problem};

use super::Host;
use super::text::{Text, text};

pub(super) struct HookForm {
    /// What the form saves through.
    app: Rc<dyn Host>,
    /// The id of the hook being edited, `None` for a new one.
    editing: Option<String>,
    /// The hooks as saved, so a new one gets an id of its own.
    saved: BTreeMap<String, CustomHook>,
    /// The agents it can run in.
    choices: Vec<Choice>,
    event: HookEvent,
    /// The drivers chosen.
    agents: Vec<String>,
    matcher: Entity<InputState>,
    command: Entity<TextareaState>,
    timeout: Entity<InputState>,
    error: Option<SharedString>,
    /// Whether the error is about the agents chosen, which ticking one puts away.
    error_on_agents: bool,
    saving: bool,
    _typing: Vec<Subscription>,
}

impl HookForm {
    pub(super) fn new(
        app: Rc<dyn Host>,
        editing: Option<String>,
        saved: BTreeMap<String, CustomHook>,
        choices: Vec<Choice>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let t = text(cx);
        let draft = editing
            .as_ref()
            .and_then(|id| Some(Draft::from_saved(saved.get(id)?, &choices)))
            .unwrap_or_else(|| Draft::new(&choices));
        let matcher = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t.matcher_placeholder)
                .default_value(draft.matcher.clone())
        });
        let command = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(3)
                .placeholder(t.command_placeholder)
                .default_value(draft.command.clone())
        });
        let timeout = cx.new(|cx| InputState::new(window, cx).default_value(draft.timeout.clone()));
        // A field typed into puts away the last complaint.
        let mut typing = Vec::new();
        for field in [&matcher, &timeout] {
            typing.push(
                cx.subscribe(field, |form: &mut Self, _, event: &InputEvent, cx| {
                    if let InputEvent::Change = event {
                        form.forget_error(cx);
                    }
                }),
            );
        }
        typing.push(
            cx.subscribe(&command, |form: &mut Self, _, event: &InputEvent, cx| {
                if let InputEvent::Change = event {
                    form.forget_error(cx);
                }
            }),
        );
        Self {
            app,
            editing,
            saved,
            choices,
            event: draft.event,
            agents: draft.agents,
            matcher,
            command,
            timeout,
            error: None,
            error_on_agents: false,
            saving: false,
            _typing: typing,
        }
    }

    fn forget_error(&mut self, cx: &mut Context<Self>) {
        if self.error.take().is_some() {
            cx.notify();
        }
    }

    /// The form as a draft, from what its fields hold now.
    fn draft(&self, cx: &App) -> Draft {
        Draft {
            event: self.event,
            matcher: self.matcher.read(cx).value().to_string(),
            command: self.command.read(cx).value().to_string(),
            timeout: self.timeout.read(cx).value().to_string(),
            agents: self.agents.clone(),
        }
    }

    fn choose_event(&mut self, event: HookEvent, cx: &mut Context<Self>) {
        if self.event != event {
            self.event = event;
            self.error = None;
            cx.notify();
        }
    }

    fn toggle_agent(&mut self, driver: &str, on: bool, cx: &mut Context<Self>) {
        self.agents.retain(|chosen| chosen != driver);
        if on {
            self.agents.push(driver.to_owned());
        }
        // Only an error about the agents goes: it is one line, whose room the form
        // keeps, so the dialog's height stays as ticking goes on. Any other error
        // still holds.
        if self.error_on_agents {
            self.error = None;
        }
        cx.notify();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        self.error_on_agents = false;
        let t = text(cx);
        // Unique per save: a new hook's id is made from it.
        let stamp = u64::try_from(jiff::Timestamp::now().as_millisecond()).unwrap_or_default();
        let patch =
            match self
                .draft(cx)
                .patch(self.editing.as_deref(), &self.saved, &self.choices, stamp)
            {
                Ok(patch) => patch,
                Err(problem) => {
                    self.error_on_agents = matches!(
                        problem,
                        Problem::NoAgent
                            | Problem::Hook(
                                HookProblem::AgentUnknown(_) | HookProblem::AgentLacksEvent(_)
                            )
                    );
                    self.error = Some(complaint(&problem, t).into());
                    cx.notify();
                    return;
                }
            };
        let Some(answer) = self.app.send(patch, cx) else {
            self.error = Some(t.connect.into());
            cx.notify();
            return;
        };
        self.saving = true;
        self.error = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = crate::custom_skills::outcome(answer.await);
            let _ = this.update_in(cx, |this, window, cx| {
                this.saving = false;
                match result {
                    Ok(()) => window.close_dialog(cx),
                    Err(error) => this.error = Some((text(cx).save_failed)(&error).into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn render_event(&self, cx: &Context<Self>) -> AnyElement {
        let t = text(cx);
        let form = cx.weak_entity();
        let chosen = self.event;
        Button::new("hook-event")
            .outline()
            .small()
            .label(t.event_name(chosen))
            .dropdown_caret(true)
            .dropdown_menu_with_anchor(Anchor::TopLeft, move |menu, _, cx| {
                let t = text(cx);
                HookEvent::ALL.into_iter().fold(menu, |menu, event| {
                    let form = form.clone();
                    menu.item(
                        PopupMenuItem::new(t.event_name(event))
                            .checked(event == chosen)
                            .on_click(move |_, _, cx| {
                                let _ = form.update(cx, |form, cx| form.choose_event(event, cx));
                            }),
                    )
                })
            })
            .into_any_element()
    }

    /// The tool names of every agent that has the event, one line each, so the
    /// form keeps its height while agents are ticked; an agent not chosen dims.
    fn render_tools(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let t = text(cx);
        let theme = cx.theme();
        self.choices
            .iter()
            .filter(|choice| choice.agent.supports(self.event))
            .map(|choice| {
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .font_family(theme.mono_font_family.clone())
                    .when(!self.agents.contains(&choice.driver), |line| {
                        line.opacity(0.5)
                    })
                    .child((t.tools_of)(&choice.name, &choice.agent.tools.join(", ")))
                    .into_any_element()
            })
            .collect()
    }

    fn render_agents(&self, cx: &Context<Self>) -> AnyElement {
        let t = text(cx);
        let theme = cx.theme();
        v_flex()
            .gap_1p5()
            .children(self.choices.iter().map(|choice| {
                let has = choice.agent.supports(self.event);
                let driver = choice.driver.clone();
                let checkbox =
                    Checkbox::new(SharedString::from(format!("hook-agent-{}", choice.driver)))
                        .label(choice.name.clone())
                        .checked(has && self.agents.contains(&choice.driver))
                        .disabled(!has)
                        .on_click(cx.listener(move |form, checked: &bool, _, cx| {
                            form.toggle_agent(&driver, *checked, cx);
                        }));
                // The kit's disabled checkbox alone reads close to an enabled one, so
                // the whole row dims as a setting that is off does (`look::choices_enabled`).
                h_flex()
                    .gap_2()
                    .when(!has, |row| row.opacity(0.5))
                    .child(checkbox)
                    .children((!has).then(|| {
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(t.no_event)
                    }))
                    .into_any_element()
            }))
            .into_any_element()
    }
}

/// What the form says about `problem`.
fn complaint(problem: &Problem, t: &Text) -> String {
    match problem {
        Problem::TimeoutNotNumber => t.timeout_not_number.to_owned(),
        Problem::NoAgent => t.no_agent.to_owned(),
        Problem::Hook(problem) => match problem {
            HookProblem::CommandEmpty => t.command_empty.to_owned(),
            HookProblem::CommandTooLong => t.command_too_long.to_owned(),
            HookProblem::TimeoutOutOfRange => t.timeout_out_of_range.to_owned(),
            HookProblem::MatcherNotForEvent => t.matcher_not_for_event.to_owned(),
            HookProblem::MatcherTooLong => t.matcher_too_long.to_owned(),
            HookProblem::MatcherInvalid => t.matcher_invalid.to_owned(),
            // The form offers only the server's agents, so these name one it lost meanwhile.
            HookProblem::AgentUnknown(agent) | HookProblem::AgentLacksEvent(agent) => {
                (t.agent_lacks_event)(agent)
            }
        },
    }
}

impl Render for HookForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = text(cx);
        let section = |label: &'static str, help: Option<&'static str>, control: AnyElement| {
            let theme = cx.theme();
            v_flex()
                .gap_1p5()
                .child(div().text_xs().font_medium().child(label))
                .child(control)
                .children(help.map(|help| {
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(help)
                }))
        };
        let event = section(
            t.event,
            None,
            h_flex().child(self.render_event(cx)).into_any_element(),
        );
        let tools = self.event.takes_matcher().then(|| {
            section(
                t.matcher,
                Some(t.matcher_help),
                v_flex()
                    .gap_1()
                    .child(Input::new(&self.matcher))
                    .into_any_element(),
            )
            .children(self.render_tools(cx))
        });
        let command = section(
            t.command,
            Some(t.command_help),
            Textarea::new(&self.command).into_any_element(),
        );
        let timeout = section(
            t.timeout,
            Some(t.timeout_help),
            div()
                .w(px(120.))
                .child(Input::new(&self.timeout))
                .into_any_element(),
        );
        let agents = section(t.agents, Some(t.agents_pick_help), self.render_agents(cx));
        let theme = cx.theme();
        // The error keeps a line's room while there is none (a no-break space), so
        // ticking an agent, which puts an error about the agents away, does not
        // change the dialog's height.
        let error = div()
            .text_xs()
            .text_color(theme.danger)
            .child(self.error.clone().unwrap_or_else(|| "\u{a0}".into()));
        // The dialog stays within the window; its fields scroll. The error
        // stays below them, so it shows however far the fields are scrolled.
        let height = window.viewport_size().height * 0.7;
        v_flex()
            .gap_3()
            .child(
                v_flex()
                    .id("hook-form")
                    .max_h(height)
                    .overflow_y_scroll()
                    // Room for a focused field's ring, which the scroll clips, with the
                    // fields still lined up with the dialog's title.
                    .m(px(-4.))
                    .p_1()
                    .gap_3()
                    .child(event)
                    .children(tools)
                    .child(command)
                    .child(timeout)
                    .child(agents),
            )
            .child(error)
    }
}

/// Opens `form` as a centered dialog.
pub(super) fn open(form: Entity<HookForm>, window: &mut Window, cx: &mut App) {
    let focus = std::cell::Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        if focus.replace(false) {
            form.read(cx).command.focus_handle(cx).focus(window, cx);
        }
        let t = text(cx);
        let state = form.read(cx);
        let (title, confirm) = if state.editing.is_some() {
            (t.edit_title, t.save)
        } else {
            (t.new_title, t.create)
        };
        let saving = state.saving;
        let save = form.clone();
        tern_ui::surfaces::dialog(dialog, cx)
            .title(title)
            .child(form.clone())
            .footer(
                DialogFooter::new()
                    .child(tern_ui::surfaces::dialog_cancel(t.cancel))
                    .child(
                        Button::new("hook-save")
                            .primary()
                            .label(confirm)
                            .loading(saving)
                            .disabled(saving)
                            .on_click(move |_, window, cx| {
                                save.update(cx, |form, cx| form.save(window, cx))
                            }),
                    ),
            )
    });
}
