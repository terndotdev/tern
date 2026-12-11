//! Where the wide work board shows beside the sidebar's section: a tab of
//! the right panel, a card floating over the conversation, or a window of
//! its own. It shows in one place at a time, so moving it there takes it
//! from where it was, as upstream's preview pops out of its panel.

/// A place the wide board shows in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Spot {
    /// A tab of the right panel.
    Panel,
    /// A card over the conversation, kept across threads.
    Floating,
    /// A window of its own, above other apps' windows.
    Window,
}

impl Spot {
    /// Where the board shows, from what the app holds open for it: its
    /// window, else its card, else its tab. `None` when none is open.
    pub fn of(panel: bool, floating: bool, window: bool) -> Option<Self> {
        if window {
            Some(Self::Window)
        } else if floating {
            Some(Self::Floating)
        } else if panel {
            Some(Self::Panel)
        } else {
            None
        }
    }
}

/// What a move of the board closes: every place but `to`. Moving it away,
/// `to` being `None`, closes all three.
pub fn closes(to: Option<Spot>) -> impl Iterator<Item = Spot> {
    [Spot::Panel, Spot::Floating, Spot::Window]
        .into_iter()
        .filter(move |spot| Some(*spot) != to)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_wins_then_the_card_then_the_tab() {
        assert_eq!(Spot::of(true, true, true), Some(Spot::Window));
        assert_eq!(Spot::of(true, true, false), Some(Spot::Floating));
        assert_eq!(Spot::of(true, false, false), Some(Spot::Panel));
        assert_eq!(Spot::of(false, false, false), None);
    }

    #[test]
    fn a_move_closes_every_other_place() {
        let closed = |to| closes(to).collect::<Vec<_>>();
        assert_eq!(closed(Some(Spot::Floating)), [Spot::Panel, Spot::Window]);
        assert_eq!(closed(Some(Spot::Window)), [Spot::Panel, Spot::Floating]);
        // Docking back to the panel closes the card and the window.
        assert_eq!(closed(Some(Spot::Panel)), [Spot::Floating, Spot::Window]);
        assert_eq!(closed(None), [Spot::Panel, Spot::Floating, Spot::Window]);
    }
}
