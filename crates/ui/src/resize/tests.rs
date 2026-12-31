//! Dragging an edge moves only what it borders: the text behind its overlap
//! is not selected, and a double-click on it resets.

use gpui_kit::base::TextSelection;
use gpui_kit::component::input::{Editor, EditorState, Position};
use gpui_kit::component::text::{TextView, TextViewState};
use gpui_kit::component::{Root, h_flex, v_flex};
use gpui_kit::{
    AppContext as _, ClickEvent, Context, DragMoveEvent, Entity, InteractiveElement as _,
    IntoElement, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, ParentElement as _, Pixels,
    Render, StatefulInteractiveElement as _, Styled as _, TestAppContext, VisualTestContext,
    Window, div, point, px,
};

use super::{DragUntilRelease as _, column_edge, on_release, row_edge};

#[derive(Clone)]
struct SidebarResize;
#[derive(Clone)]
struct PanelResize;
#[derive(Clone)]
struct TerminalResize;
#[derive(Clone)]
struct FilesPaneResize;

struct ResizeHarness {
    editor: Entity<EditorState>,
    sidebar_width: Pixels,
    sidebar_dragging: bool,
    sidebar_drops: usize,
    sidebar_resets: usize,
    conversation: Entity<TextViewState>,
    terminal_height: Pixels,
    terminal_dragging: bool,
    terminal_drops: usize,
    panel_width: Pixels,
    panel_dragging: bool,
    panel_drops: usize,
    panel_resets: usize,
    tree_width: Pixels,
    tree_dragging: bool,
    tree_drops: usize,
    tree_resets: usize,
}

impl ResizeHarness {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let editor = cx.new(|cx| {
            EditorState::new(window, cx).default_value(
                "fn first_line_of_code() { let alpha = 1; }\n\
                 fn second_line_of_code() { let beta = 2; }\n\
                 fn third_line_of_code() { let gamma = 3; }\n",
            )
        });
        let conversation = cx.new(|cx| {
            TextViewState::markdown("Conversation text beside the sidebar and panel.", cx)
        });
        Self {
            editor,
            sidebar_width: px(160.),
            sidebar_dragging: false,
            sidebar_drops: 0,
            sidebar_resets: 0,
            conversation,
            terminal_height: px(120.),
            terminal_dragging: false,
            terminal_drops: 0,
            panel_width: px(400.),
            panel_dragging: false,
            panel_drops: 0,
            panel_resets: 0,
            tree_width: px(140.),
            tree_dragging: false,
            tree_drops: 0,
            tree_resets: 0,
        }
    }
}

impl Render for ResizeHarness {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let sidebar_pane = div().w(self.sidebar_width).flex_none().h_full();
        let main_pane = v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(TextView::new(&self.conversation).selectable(true)),
            )
            .child(
                v_flex()
                    .relative()
                    .flex_none()
                    .h(self.terminal_height)
                    .child(div().size_full())
                    .child(
                        row_edge("terminal-edge", self.terminal_dragging, cx)
                            .drag_until_release(TerminalResize),
                    ),
            );
        let tree_pane = div()
            .relative()
            .flex_none()
            .w(self.tree_width)
            .h_full()
            .child(div().size_full())
            .child(
                column_edge("files-pane-edge", self.tree_dragging, cx)
                    .left(px(-3.))
                    .drag_until_release(FilesPaneResize)
                    .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                        if event.click_count() == 2 {
                            this.tree_width = px(140.);
                            this.tree_resets += 1;
                            cx.notify();
                        }
                    })),
            );
        let panel = v_flex()
            .relative()
            .w(self.panel_width)
            .flex_none()
            .h_full()
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div().flex_1().min_w_0().h_full().child(
                            Editor::new(&self.editor)
                                .readonly(true)
                                .bordered(false)
                                .h_full(),
                        ),
                    )
                    .child(tree_pane),
            )
            .child(
                column_edge("panel-edge", self.panel_dragging, cx)
                    .left(px(-3.))
                    .drag_until_release(PanelResize)
                    .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                        if event.click_count() == 2 {
                            this.panel_width = px(400.);
                            this.panel_resets += 1;
                            cx.notify();
                        }
                    })),
            );
        let sidebar_edge = column_edge("sidebar-edge", self.sidebar_dragging, cx)
            .left(self.sidebar_width - px(3.))
            .drag_until_release(SidebarResize)
            .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                if event.click_count() == 2 {
                    this.sidebar_width = px(160.);
                    this.sidebar_resets += 1;
                    cx.notify();
                }
            }));
        h_flex()
            .relative()
            .size_full()
            .child(on_release(cx.listener(|this, _: &SidebarResize, _, cx| {
                this.sidebar_dragging = false;
                this.sidebar_drops += 1;
                cx.notify();
            })))
            .child(on_release(cx.listener(
                |this, _: &TerminalResize, _, cx| {
                    this.terminal_dragging = false;
                    this.terminal_drops += 1;
                    cx.notify();
                },
            )))
            .child(on_release(cx.listener(|this, _: &PanelResize, _, cx| {
                this.panel_dragging = false;
                this.panel_drops += 1;
                cx.notify();
            })))
            .child(on_release(cx.listener(
                |this, _: &FilesPaneResize, _, cx| {
                    this.tree_dragging = false;
                    this.tree_drops += 1;
                    cx.notify();
                },
            )))
            .child(sidebar_pane)
            .child(main_pane)
            .child(panel)
            .child(sidebar_edge)
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<SidebarResize>, _, cx| {
                    this.sidebar_dragging = true;
                    this.sidebar_width = event.event.position.x.clamp(px(100.), px(260.));
                    cx.notify();
                }),
            )
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<TerminalResize>, window, cx| {
                    this.terminal_dragging = true;
                    let bottom = window.bounds().size.height;
                    this.terminal_height =
                        (bottom - event.event.position.y).clamp(px(60.), px(300.));
                    cx.notify();
                }),
            )
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<PanelResize>, window, cx| {
                    this.panel_dragging = true;
                    let right = window.bounds().size.width;
                    this.panel_width = (right - event.event.position.x).clamp(px(200.), px(550.));
                    cx.notify();
                }),
            )
            .on_drag_move(cx.listener(
                |this, event: &DragMoveEvent<FilesPaneResize>, window, cx| {
                    this.tree_dragging = true;
                    let right = window.bounds().size.width;
                    this.tree_width = (right - event.event.position.x).clamp(px(80.), px(260.));
                    cx.notify();
                },
            ))
    }
}

fn setup(
    cx: &mut TestAppContext,
) -> (
    Entity<ResizeHarness>,
    Entity<EditorState>,
    &mut VisualTestContext,
) {
    cx.update(gpui_kit::component::init);
    let mut harness = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| ResizeHarness::new(window, cx));
        harness = Some(view.clone());
        Root::new(view, window, cx)
    });
    let harness = harness.unwrap();
    let editor = harness.read_with(cx, |view, _| view.editor.clone());
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    (harness, editor, cx)
}

fn double_click(cx: &mut VisualTestContext, position: gpui_kit::Point<Pixels>) {
    for click_count in [1, 2] {
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position,
            modifiers: Modifiers::default(),
            click_count,
            first_mouse: false,
        });
        cx.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position,
            modifiers: Modifiers::default(),
            click_count,
        });
    }
}

#[gpui_kit::test]
fn dragging_resize_edges_does_not_select_text_in_focused_editor(cx: &mut TestAppContext) {
    let (harness, editor, cx) = setup(cx);

    // Focus the editor with a blinking caret and no selection.
    cx.update(|window, cx| {
        editor.update(cx, |state, cx| {
            state.set_cursor_position(Position::new(1, 5), window, cx);
            state.focus(window, cx);
        });
        let _ = window.draw(cx);
    });
    let initial_range = cx.read(|cx| editor.read(cx).selected_range());
    assert!(initial_range.is_empty());

    let (window_size, editor_bounds) =
        cx.update(|window, cx| (window.bounds().size, editor.read(cx).input_bounds()));
    let y = editor_bounds.top() + px(24.);

    // Drag panel-edge starting 1px inside the editor's left overlap (panel left + 1px).
    let panel_left = window_size.width - px(400.);
    let start = point(panel_left + px(1.), y);
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(
        point(panel_left + px(40.), y),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    cx.simulate_mouse_move(
        point(panel_left + px(80.), y),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    cx.simulate_mouse_up(
        point(panel_left + px(80.), y),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    assert_eq!(
        cx.read(|cx| editor.read(cx).selected_range()),
        initial_range,
        "panel resize drag must not change editor selection or cursor"
    );
    harness.read_with(cx, |view, _| {
        assert!(!view.panel_dragging);
        assert_eq!(view.panel_drops, 1);
        assert!(view.panel_width < px(400.));
    });

    // Double-click panel-edge on the overlap to reset width without selecting a word.
    let panel_width = harness.read_with(cx, |view, _| view.panel_width);
    let reset_pos = point(window_size.width - panel_width + px(1.), y);
    double_click(cx, reset_pos);
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert_eq!(
        cx.read(|cx| editor.read(cx).selected_range()),
        initial_range,
        "double-clicking panel-edge must not select text in editor"
    );
    harness.read_with(cx, |view, _| {
        assert_eq!(view.panel_resets, 1);
        assert_eq!(view.panel_width, px(400.));
    });

    // Drag files-pane-edge starting 1px inside the editor's right overlap (tree left - 1px).
    let tree_left = window_size.width - px(140.);
    let start = point(tree_left - px(1.), y);
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(
        point(tree_left - px(40.), y),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    cx.simulate_mouse_move(
        point(tree_left - px(80.), y),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    cx.simulate_mouse_up(
        point(tree_left - px(80.), y),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    assert_eq!(
        cx.read(|cx| editor.read(cx).selected_range()),
        initial_range,
        "files pane resize drag must not change editor selection or cursor"
    );
    harness.read_with(cx, |view, _| {
        assert!(!view.tree_dragging);
        assert_eq!(view.tree_drops, 1);
        assert!(view.tree_width > px(140.));
    });

    // Double-click files-pane-edge on the overlap to reset width without selecting a word.
    let tree_width = harness.read_with(cx, |view, _| view.tree_width);
    double_click(cx, point(window_size.width - tree_width - px(1.), y));
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert_eq!(
        cx.read(|cx| editor.read(cx).selected_range()),
        initial_range,
        "double-clicking files-pane-edge must not select text in editor"
    );
    harness.read_with(cx, |view, _| {
        assert_eq!(view.tree_resets, 1);
        assert_eq!(view.tree_width, px(140.));
    });

    // Drag sidebar-edge starting 1px inside the conversation overlap (sidebar right + 1px).
    let sidebar_start = point(px(161.), px(12.));
    cx.simulate_mouse_down(sidebar_start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(
        point(px(190.), px(12.)),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    cx.simulate_mouse_move(
        point(px(210.), px(12.)),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    cx.simulate_mouse_up(
        point(px(210.), px(12.)),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.update(|window, cx| {
        let _ = window.draw(cx);
        assert!(
            !TextSelection::has_selection(window, cx),
            "sidebar resize drag must not start window text selection"
        );
    });
    assert_eq!(
        cx.read(|cx| editor.read(cx).selected_range()),
        initial_range,
        "sidebar resize drag must not change editor selection"
    );
    harness.read_with(cx, |view, _| {
        assert!(!view.sidebar_dragging);
        assert_eq!(view.sidebar_drops, 1);
        assert!(view.sidebar_width > px(160.));
    });

    // Double-click sidebar-edge on the conversation overlap to reset without selecting text.
    let sidebar_width = harness.read_with(cx, |view, _| view.sidebar_width);
    double_click(cx, point(sidebar_width + px(1.), px(12.)));
    cx.update(|window, cx| {
        let _ = window.draw(cx);
        assert!(
            !TextSelection::has_selection(window, cx),
            "double-clicking sidebar-edge must not start window text selection"
        );
    });
    harness.read_with(cx, |view, _| {
        assert_eq!(view.sidebar_resets, 1);
        assert_eq!(view.sidebar_width, px(160.));
    });

    // Drag terminal-edge starting 1px above the drawer border.
    let terminal_top = window_size.height - px(120.);
    let term_start = point(px(260.), terminal_top - px(1.));
    cx.simulate_mouse_down(term_start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(
        point(px(260.), terminal_top - px(25.)),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    cx.simulate_mouse_move(
        point(px(260.), terminal_top - px(50.)),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    cx.simulate_mouse_up(
        point(px(260.), terminal_top - px(50.)),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.update(|window, cx| {
        let _ = window.draw(cx);
        assert!(
            !TextSelection::has_selection(window, cx),
            "terminal resize drag must not start window text selection"
        );
    });
    assert_eq!(
        cx.read(|cx| editor.read(cx).selected_range()),
        initial_range,
        "terminal resize drag must not change editor selection"
    );
    harness.read_with(cx, |view, _| {
        assert!(!view.terminal_dragging);
        assert_eq!(view.terminal_drops, 1);
        assert!(view.terminal_height > px(120.));
    });

    // Normal click-drag inside the editor must still select text.
    let inner_start = point(editor_bounds.left() + px(60.), y);
    let inner_end = point(editor_bounds.left() + px(150.), y);
    cx.simulate_mouse_down(inner_start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(inner_end, Some(MouseButton::Left), Modifiers::default());
    cx.simulate_mouse_up(inner_end, MouseButton::Left, Modifiers::default());

    let selected = cx.read(|cx| editor.read(cx).selected_range());
    assert!(
        !selected.is_empty(),
        "normal click-drag inside the editor must still select text"
    );
}

#[gpui_kit::test]
fn a_canceled_drag_does_not_end_as_the_next_one_is_let_go(cx: &mut TestAppContext) {
    let (harness, _, cx) = setup(cx);
    let left = Some(MouseButton::Left);
    let drag = |cx: &mut VisualTestContext, from: Pixels, to: Pixels| {
        let y = px(12.);
        cx.simulate_mouse_down(point(from, y), MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(point((from + to) / 2., y), left, Modifiers::default());
        cx.simulate_mouse_move(point(to, y), left, Modifiers::default());
    };
    let let_go = |cx: &mut VisualTestContext, x: Pixels| {
        cx.simulate_mouse_up(point(x, px(12.)), MouseButton::Left, Modifiers::default());
    };
    let drops = |cx: &mut VisualTestContext| {
        harness.read_with(cx, |view, _| (view.sidebar_drops, view.panel_drops))
    };

    drag(cx, px(160.), px(200.));
    assert!(cx.update(|window, cx| cx.stop_active_drag(window)));
    let_go(cx, px(200.));
    assert_eq!(drops(cx), (0, 0));

    let edge = cx.update(|window, _| window.bounds().size.width) - px(400.);
    drag(cx, edge, edge + px(40.));
    // Outside the window, where nothing is under the pointer.
    let_go(cx, px(-40.));
    assert_eq!(drops(cx), (0, 1));
}
