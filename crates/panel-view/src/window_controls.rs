//! The room that the window's own buttons, which minimize, maximize and close
//! it, take at the right end of the top bar. gpui-kit's `TitleBar` draws them
//! inside its trailing region, so what the bar holds over the panel has that
//! much less than the panel's width.

use gpui_kit::component::TITLE_BAR_HEIGHT;
use gpui_kit::{
    App, Decorations, MAX_BUTTONS_PER_SIDE, Pixels, Window, WindowButton, WindowControls,
};

/// How wide gpui-kit draws each of them, whatever height the bar is given.
const BUTTON: Pixels = TITLE_BAR_HEIGHT;

type Buttons = [Option<WindowButton>; MAX_BUTTONS_PER_SIDE];

/// What Windows has at the right, and Linux where the desktop says nothing.
const ALL: Buttons = [
    Some(WindowButton::Minimize),
    Some(WindowButton::Maximize),
    Some(WindowButton::Close),
];

/// Whose buttons the window has, and where.
#[derive(Clone, Copy)]
enum System {
    /// The traffic lights, at the left.
    MacOs,
    Windows,
    /// The buttons that the desktop's settings put at the `right`. They are
    /// in the bar only while tern `draws` the window's frame. Otherwise the
    /// window manager has them in a title bar of its own.
    Linux {
        right: Buttons,
        draws: bool,
    },
}

impl System {
    /// How wide the buttons at the right are, of those the window `supports`.
    fn width_at_right(self, supports: WindowControls) -> Pixels {
        let buttons = match self {
            Self::MacOs | Self::Linux { draws: false, .. } => return Pixels::ZERO,
            Self::Windows => ALL,
            Self::Linux { right, draws: true } => right,
        };
        let drawn = buttons.into_iter().flatten().filter(|button| match button {
            WindowButton::Minimize => supports.minimize,
            WindowButton::Maximize => supports.maximize,
            WindowButton::Close => true,
        });
        BUTTON * drawn.count() as f32
    }
}

/// How wide the window's buttons at the right end of the top bar are now.
pub(crate) fn width_at_right(window: &Window, cx: &App) -> Pixels {
    let system = if cfg!(target_os = "macos") {
        System::MacOs
    } else if cfg!(target_os = "linux") {
        System::Linux {
            right: cx.button_layout().map_or(ALL, |layout| layout.right),
            draws: matches!(window.window_decorations(), Decorations::Client { .. }),
        }
    } else {
        System::Windows
    };
    system.width_at_right(window.window_controls())
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::TitleBar;
    use gpui_kit::{
        Context, InteractiveElement as _, IntoElement, Render, Styled as _, TestAppContext, div, px,
    };

    use super::*;

    const LINUX: System = System::Linux {
        right: ALL,
        draws: true,
    };

    #[test]
    fn windows_and_linux_take_room_at_the_right_and_macos_takes_none() {
        let supports = WindowControls::default();
        assert_eq!(System::MacOs.width_at_right(supports), px(0.));
        assert_eq!(System::Windows.width_at_right(supports), px(102.));
        assert_eq!(LINUX.width_at_right(supports), px(102.));
    }

    #[test]
    fn linux_counts_only_the_buttons_that_the_bar_draws_at_the_right() {
        let supports = WindowControls::default();
        // GNOME's own setting has the close button alone.
        let close_only = System::Linux {
            right: [Some(WindowButton::Close), None, None],
            draws: true,
        };
        assert_eq!(close_only.width_at_right(supports), px(34.));
        let all_at_left = System::Linux {
            right: [None; MAX_BUTTONS_PER_SIDE],
            draws: true,
        };
        assert_eq!(all_at_left.width_at_right(supports), px(0.));
        let window_manager_draws = System::Linux {
            right: ALL,
            draws: false,
        };
        assert_eq!(window_manager_draws.width_at_right(supports), px(0.));
        // A tiling compositor may only close windows.
        let tiling = WindowControls {
            minimize: false,
            maximize: false,
            ..supports
        };
        assert_eq!(LINUX.width_at_right(tiling), px(34.));
    }

    struct Bar;

    impl Render for Bar {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let content = div().size_full().debug_selector(|| "content".into());
            TitleBar::new().trailing(px(360.), content)
        }
    }

    /// gpui-kit does not say how wide its buttons are, so this tells when a
    /// newer one draws them another way.
    #[gpui_kit::test]
    fn the_title_bar_leaves_the_panels_part_the_rest_of_its_width(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (_, cx) = cx.add_window_view(|_, _| Bar);
        let handle = cx.windows()[0];
        let client = Decorations::Client {
            tiling: Default::default(),
        };
        // They differ on Linux alone.
        for decorations in [Decorations::Server, client] {
            cx.simulate_window_decorations_change(handle, decorations);
            let taken = cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                width_at_right(window, cx)
            });
            let content = cx.debug_bounds("content").unwrap();
            assert_eq!(content.size.width, px(360.) - taken);
        }
    }
}
