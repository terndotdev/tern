//! What other features use of the sidebar: the actions that open the first
//! nine threads it lists, whose shortcuts the command palette shows beside
//! those threads. The app binds them and the workspace handles them.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use gpui_kit::Action;

gpui_kit::actions!(
    tern,
    [
        /// Opens the thread listed first in the sidebar.
        JumpToThread1,
        /// Opens the thread listed second in the sidebar.
        JumpToThread2,
        /// Opens the thread listed third in the sidebar.
        JumpToThread3,
        /// Opens the thread listed fourth in the sidebar.
        JumpToThread4,
        /// Opens the thread listed fifth in the sidebar.
        JumpToThread5,
        /// Opens the thread listed sixth in the sidebar.
        JumpToThread6,
        /// Opens the thread listed seventh in the sidebar.
        JumpToThread7,
        /// Opens the thread listed eighth in the sidebar.
        JumpToThread8,
        /// Opens the thread listed ninth in the sidebar.
        JumpToThread9,
    ]
);

/// The shortcuts that open the first nine threads of the sidebar.
pub fn jump_action(index: usize) -> Option<Box<dyn Action>> {
    Some(match index {
        0 => Box::new(JumpToThread1),
        1 => Box::new(JumpToThread2),
        2 => Box::new(JumpToThread3),
        3 => Box::new(JumpToThread4),
        4 => Box::new(JumpToThread5),
        5 => Box::new(JumpToThread6),
        6 => Box::new(JumpToThread7),
        7 => Box::new(JumpToThread8),
        8 => Box::new(JumpToThread9),
        _ => return None,
    })
}
