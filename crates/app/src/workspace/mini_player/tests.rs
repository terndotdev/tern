use gpui_kit::{AnyWindowHandle, TestAppContext, VisualTestContext};
use tern_devices_view::mini_player::{Host as _, RELEASE_DELAY};
use tern_protocol::ids::ThreadId;
use tern_work_board::spot::Spot;

use crate::workspace::Workspace;
use crate::workspace::test_support::{self, open_window};

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

/// The separate window the workspace holds now.
fn separate(this: &Workspace) -> Option<AnyWindowHandle> {
    this.floating.window()
}

/// Whether `window` is still open.
fn is_open(window: AnyWindowHandle, cx: &mut VisualTestContext) -> bool {
    cx.update(|_, cx| cx.windows().contains(&window))
}

/// Lets the windows tern let go of be removed.
fn settle(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(RELEASE_DELAY);
    cx.run_until_parked();
}

/// Opens the work board on thread `a` and moves it to a window of its own,
/// returning that window.
fn board_in_window(
    workspace: &gpui_kit::Entity<Workspace>,
    cx: &mut VisualTestContext,
) -> AnyWindowHandle {
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.select(Some(ThreadId("a".into())), cx);
            this.open_work_board(window, cx);
            this.move_work_board(Some(Spot::Window), cx);
            assert_eq!(this.work_board_spot(), Some(Spot::Window));
            separate(this).unwrap()
        })
    })
}

#[test]
fn docking_the_board_back_lets_go_of_its_window_after_the_click() {
    run("dock_back_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn dock_back_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let first = board_in_window(&workspace, cx);
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            this.move_work_board(Some(Spot::Panel), cx);
            // The board is in the panel at once, and only there.
            assert_eq!(this.work_board_spot(), Some(Spot::Panel));
            assert!(separate(this).is_none());
        })
    });
    // The window it left goes after the click that docked it.
    assert!(is_open(first, cx));
    settle(cx);
    assert!(!is_open(first, cx));
    cx.update(|_, cx| {
        assert_eq!(workspace.read(cx).work_board_spot(), Some(Spot::Panel));
    });
}

#[test]
fn quick_moves_keep_the_window_opened_since() {
    run("quick_moves_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn quick_moves_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let first = board_in_window(&workspace, cx);
    // Back to the panel and out again before the first window goes.
    let second = cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            this.move_work_board(Some(Spot::Panel), cx);
            this.move_work_board(Some(Spot::Window), cx);
            assert_eq!(this.work_board_spot(), Some(Spot::Window));
            separate(this).unwrap()
        })
    });
    assert_ne!(first, second);
    settle(cx);
    assert!(!is_open(first, cx));
    assert!(is_open(second, cx));
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            assert_eq!(separate(this), Some(second));
            assert_eq!(this.work_board_spot(), Some(Spot::Window));
            // Window, card, then panel, with nothing left behind.
            this.move_work_board(Some(Spot::Floating), cx);
            assert_eq!(this.work_board_spot(), Some(Spot::Floating));
            this.move_work_board(Some(Spot::Panel), cx);
            assert_eq!(this.work_board_spot(), Some(Spot::Panel));
        })
    });
    settle(cx);
    assert!(!is_open(second, cx));
    cx.update(|_, cx| {
        let this = workspace.read(cx);
        assert!(separate(this).is_none());
        assert_eq!(this.work_board_spot(), Some(Spot::Panel));
        assert!(this.floating.board.get(&()).is_none());
    });
}

#[test]
fn closing_a_window_let_go_of_keeps_the_new_one() {
    run("close_released_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn close_released_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let first = board_in_window(&workspace, cx);
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            this.move_work_board(Some(Spot::Panel), cx);
            this.move_work_board(Some(Spot::Window), cx);
            let second = separate(this).unwrap();
            // The user closes the first window before tern removes it.
            this.window_closed(first, cx);
            assert_eq!(separate(this), Some(second));
            assert_eq!(this.work_board_spot(), Some(Spot::Window));
            // Closing the board's own window closes the board.
            this.window_closed(second, cx);
            assert!(separate(this).is_none());
            assert_eq!(this.work_board_spot(), None);
            assert!(this.work_board.is_none());
        })
    });
}
