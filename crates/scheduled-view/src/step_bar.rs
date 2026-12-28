//! The bar over the conversation of a thread that a workflow run's step works
//! in: which run and step it is, how the run stands, and the way back to the
//! run and to the threads of its other steps.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_protocol::ids::ThreadId;
use tern_protocol::shell::{ThreadShell, WorkflowOrigin};
use tern_protocol::workflow::WorkflowThread;
use tern_scheduled::workflows::sidebar;
use tern_scheduled::workflows::state::Workflows;
use tern_ui::look::{Lucide, hover_fill};
use tern_ui::one_line::one_line;

use crate::thread_panel::WorkflowsHost;
use crate::workflows::text::t;
use crate::workflows::{Host, ShownServer, marks, menus, names, workflow_title};

/// How tall the bar is.
pub const HEIGHT: f32 = 36.;

/// How high an item of a menu is, all of which takes the right button.
const ITEM: Rems = rems(1.625);

/// The bar over `thread`, which works for `origin`, among the `threads` and
/// `workflows` of its server. The menus of its threads go by the `app`.
pub fn step_bar<H: WorkflowsHost>(
    app: &Rc<dyn Host>,
    workflows: &Workflows,
    origin: &WorkflowOrigin,
    thread: &ThreadId,
    threads: &[ThreadShell],
    cx: &mut Context<H>,
) -> AnyElement {
    let text = t(cx);
    let run = sidebar::run(workflows, &origin.run_id, threads);
    let names = names(&origin.workflow, cx);
    // Of a run that ended long ago only the workflow's name is known.
    let title = run.as_ref().map_or_else(
        || workflow_title(workflows, &origin.workflow, cx),
        |run| names.title(run.listed.run),
    );
    let title = title.to_owned();
    let step = names.step(&origin.step).into_owned();
    let state = run.map(|run| run.state());
    let theme = cx.theme();
    let (muted, ring, fill) = (theme.muted_foreground, theme.ring, hover_fill(cx));
    let to = origin.clone();
    let back = h_flex()
        .id("step-bar-run")
        .debug_selector(|| "step-bar-run".into())
        .role(Role::Button)
        .aria_label((text.back_to_run)(&title))
        .tab_index(0)
        .min_w_0()
        .h_6()
        .px_1p5()
        .gap_1p5()
        .rounded(theme.radius)
        .border_1()
        .border_color(transparent_black())
        .cursor_pointer()
        .hover(move |style| style.bg(fill))
        .focus_visible(move |style| style.border_color(ring))
        .child(Icon::new(IconName::ArrowLeft).size_3p5().flex_none())
        .child(
            Icon::new(Lucide::Workflow)
                .size_3p5()
                .flex_none()
                .text_color(muted),
        )
        .child(one_line("step-bar-title", title).font_medium())
        .on_click(
            cx.listener(move |host, _, window, cx| host.show_workflow_step(to.clone(), window, cx)),
        );
    let state = state.map(|state| {
        h_flex()
            .flex_none()
            .gap_1p5()
            .child(marks::run_icon(state, cx))
            .child(
                div()
                    .text_color(marks::run_color(state, cx))
                    .child((text.state)(state)),
            )
    });
    let menu = steps_menu(app, workflows, origin, thread, threads, cx);
    h_flex()
        .debug_selector(|| "step-bar".into())
        .flex_none()
        .w_full()
        .h(px(HEIGHT))
        .px_2()
        .gap_1p5()
        .border_b_1()
        .border_color(cx.theme().border)
        .text_xs()
        .child(back)
        .child(
            Icon::new(IconName::ChevronRight)
                .size_3()
                .flex_none()
                .text_color(muted),
        )
        // The run's title gives way before the step's name does.
        .child(
            one_line("step-bar-step", step)
                .flex_shrink_0()
                .max_w(relative(0.4)),
        )
        .child(div().flex_1())
        .children(state)
        .children(menu)
        .into_any_element()
}

/// The menu of the threads the run's steps work in, where there is another. The
/// right button puts the menu of one of them in the place of theirs: a menu over
/// this one would go with it as soon as it is clicked.
fn steps_menu<H: WorkflowsHost>(
    app: &Rc<dyn Host>,
    workflows: &Workflows,
    origin: &WorkflowOrigin,
    thread: &ThreadId,
    threads: &[ThreadShell],
    cx: &mut Context<H>,
) -> Option<AnyElement> {
    let of_run = sidebar::threads_of(workflows, &origin.run_id, threads);
    if !of_run.iter().any(|row| row.thread.id != *thread) {
        return None;
    }
    let text = t(cx);
    let names = names(&origin.workflow, cx);
    let steps: Vec<_> = of_run
        .iter()
        .map(|row| {
            let name = names.step(row.step).into_owned();
            let word = (text.step_state)(row.state);
            let state = (word, marks::step_color(row.state, cx));
            (row.thread.id.clone(), name, state, menus::presses(row, cx))
        })
        .collect();
    let server = ShownServer::of(app, workflows);
    let (current, app) = (thread.clone(), app.clone());
    Some(
        Button::new("step-bar-steps")
            .debug_selector(|| "step-bar-steps".into())
            .ghost()
            .xsmall()
            .label(text.step_threads)
            .dropdown_caret(true)
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                let shown = cx.weak_entity();
                steps.iter().fold(menu, |menu, (id, name, state, presses)| {
                    let turn = {
                        let (shown, app) = (shown.clone(), app.clone());
                        let (name, presses) = (name.clone(), presses.clone());
                        let server = server.clone();
                        let thread = WorkflowThread {
                            thread_id: id.clone(),
                            environment_id: None,
                        };
                        Rc::new(move |window: &mut Window, cx: &mut App| {
                            if !server.is_shown(cx) {
                                return;
                            }
                            // It is there to be pressed.
                            let _ = shown.update(cx, |menu, cx| {
                                menu.rebuild(window, cx, |menu, window, cx| {
                                    let menu = menu.label(name.clone());
                                    menus::of_thread(
                                        menu, &app, &thread, &name, &presses, window, cx,
                                    )
                                })
                            });
                        })
                    };
                    let (name, (word, color)) = (name.clone(), *state);
                    let selector = format!("step-bar-thread-{id}");
                    let row = move |_: &mut Window, _: &mut App| {
                        let (turn, selector) = (turn.clone(), selector.clone());
                        h_flex()
                            .debug_selector(move || selector)
                            .w_full()
                            .h(ITEM)
                            .gap_4()
                            .justify_between()
                            .child(name.clone())
                            .child(div().text_xs().text_color(color).child(word))
                            .on_mouse_down(MouseButton::Right, move |_, window, cx| {
                                turn(window, cx)
                            })
                    };
                    menu.item(
                        PopupMenuItem::element(row)
                            .checked(*id == current)
                            .on_click(menus::only_on(&server, menus::press(&presses[0]))),
                    )
                })
            })
            .into_any_element(),
    )
}
