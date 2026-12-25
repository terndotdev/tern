//! A project row is both the drag source and two drop targets. Each half
//! paints its own insertion line, so the cue and the drop use the same
//! hit test even when rows have different heights or the list scrolls.

use super::*;
use crate::prefs;
use tern_sidebar::{ShellSidebar as _, View, groups};

struct Dragged<S> {
    server: S,
    group: String,
    id: ThreadId,
}

struct Preview {
    title: SharedString,
    offset: Point<Pixels>,
    _escape: Subscription,
}

impl Render for Preview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .relative()
            .left(self.offset.x + px(12.))
            .top(self.offset.y + px(12.))
            .max_w(px(220.))
            .px_2()
            .py_1()
            .rounded(px(look::RADIUS_MD))
            .bg(cx.theme().popover)
            .border_1()
            .border_color(cx.theme().border)
            .shadow_md()
            .text_sm()
            .text_color(cx.theme().popover_foreground)
            .truncate()
            .child(self.title.clone())
    }
}

pub(super) fn draggable<H: Host>(
    card: Stateful<Div>,
    server: &H::Server,
    project: &ProjectShell,
    thread: &ThreadShell,
    cx: &mut Context<H>,
) -> Stateful<Div> {
    let settings = &prefs::get(cx).sidebar;
    let group = groups::group_key(project, settings);
    let source = Dragged {
        server: server.clone(),
        group: group.clone(),
        id: thread.id.clone(),
    };
    let title = SharedString::from(thread.title.clone());
    let targets = [false, true].map(|after| {
        let (server, group, id) = (server.clone(), group.clone(), thread.id.clone());
        div()
            .absolute()
            // Include the card's 1px selection border. Otherwise a drop
            // exactly between two cards would miss both targets.
            .left(px(-1.))
            .right(px(-1.))
            .map(|half| {
                if after {
                    half.top(relative(0.5)).bottom(px(-1.))
                } else {
                    half.top(px(-1.)).bottom(relative(0.5))
                }
            })
            .can_drop(move |value, _, _| {
                value
                    .downcast_ref::<Dragged<H::Server>>()
                    .is_some_and(|drag| {
                        drag.server == server && drag.group == group && drag.id != id
                    })
            })
            .drag_over::<Dragged<H::Server>>(move |style, _, _, cx| {
                let style = style.border_color(cx.theme().primary);
                if after {
                    style.border_b_2()
                } else {
                    style.border_t_2()
                }
            })
            .on_drop(cx.listener({
                let target = thread.id.clone();
                move |host, drag: &Dragged<H::Server>, _, cx| {
                    let Some(shell) = host.shell_of(&drag.server) else {
                        return;
                    };
                    let prefs = prefs::get(cx);
                    let mut settings = prefs.sidebar.clone();
                    let origin = H::origin(&drag.server);
                    // Recheck the live group. A refresh during a drag may have
                    // moved either thread to another group or a shelf.
                    let listing = shell.sidebar(&View {
                        origin,
                        settings: &settings,
                        query: "",
                        shelves: Shelves::default(),
                        collapsed: &Default::default(),
                        now: jiff::Timestamp::now(),
                    });
                    if settings.move_thread(origin, &listing, &drag.group, &drag.id, &target, after)
                    {
                        (prefs.save_sidebar)(settings, cx);
                    }
                }
            }))
    });
    card.debug_selector(|| format!("sidebar-thread-{}", thread.id))
        .relative()
        // The selection ring would paint over half of the insertion line.
        .drag_over::<Dragged<H::Server>>(|style, _, _, _| style.border_color(transparent_black()))
        .on_drag(source, move |_, offset, window, cx| {
            let source_window = window.window_handle();
            let escape = cx.intercept_keystrokes(move |event, window, cx| {
                if window.window_handle() == source_window
                    && event.keystroke.key == "escape"
                    && cx.stop_active_drag(window)
                {
                    cx.stop_propagation();
                }
            });
            cx.new(|_| Preview {
                title: title.clone(),
                offset,
                _escape: escape,
            })
        })
        .children(targets)
}
